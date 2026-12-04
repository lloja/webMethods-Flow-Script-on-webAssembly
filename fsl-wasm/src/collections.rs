//! `pub.hashtable:*` and `pub.document:*` services.
//!
//! A hashtable is a JSON object in the pipeline. The pipeline has no object identity, so a
//! service that changes a hashtable returns the changed copy in its `hashtable` output; map it
//! back (`copy hashtable -> myTable`) instead of relying on Java reference semantics.
//!
//! `documentToBytes` / `bytesToDocument` use a private encoding (a fixed header plus the JSON
//! text of the document), not Java serialization. The bytes only round-trip through this runtime.

use std::cmp::Ordering;

use serde_json::{Map, Value};

use crate::datetime;
use crate::error::FlowError;
use crate::pipeline::{get_at, path_from_str};
use crate::services::{list, out, s, set, Res};
use crate::textutil::{bytes_to_value, value_to_bytes};
use crate::value::{parse_num, to_text};

/// First bytes of the output of `pub.document:documentToBytes`.
const DOC_BYTES_MAGIC: &[u8] = b"FSLDOC1\n";

fn table(p: &Value) -> Map<String, Value> {
    match p.get("hashtable") {
        Some(Value::Object(o)) => o.clone(),
        _ => Map::new(),
    }
}

fn docs(p: &Value, name: &str) -> Result<Vec<Value>, FlowError> {
    match p.get(name) {
        None | Some(Value::Null) => Ok(Vec::new()),
        Some(Value::Array(a)) => Ok(a.clone()),
        Some(_) => Err(FlowError::service(format!(
            "{name} must be a document list"
        ))),
    }
}

/// Runs a `pub.hashtable:*` or `pub.document:*` service.
pub fn call(name: &str, p: &mut Value) -> Res {
    match name {
        // ----- pub.hashtable ---------------------------------------------------------------
        "pub.hashtable:createHashtable" => set(p, "hashtable", Value::Object(Map::new())),
        "pub.hashtable:put" => {
            let mut t = table(p);
            t.insert(s(p, "key"), p.get("value").cloned().unwrap_or(Value::Null));
            set(p, "hashtable", Value::Object(t))
        }
        "pub.hashtable:get" => {
            let v = table(p).get(&s(p, "key")).cloned().unwrap_or(Value::Null);
            set(p, "value", v)
        }
        "pub.hashtable:containsKey" => {
            let has = table(p).contains_key(&s(p, "key"));
            out(p, "containsKey", has.to_string())
        }
        "pub.hashtable:remove" => {
            let mut t = table(p);
            let removed = t.shift_remove(&s(p, "key")).unwrap_or(Value::Null);
            set(p, "hashtable", Value::Object(t))?;
            set(p, "value", removed)
        }
        "pub.hashtable:size" => {
            let n = table(p).len();
            out(p, "size", n.to_string())
        }
        "pub.hashtable:listKeys" => {
            let keys = table(p).keys().map(|k| Value::String(k.clone())).collect();
            set(p, "keys", Value::Array(keys))
        }

        // ----- pub.document ----------------------------------------------------------------
        "pub.document:documentToDocumentList" => {
            let (key, val) = (s(p, "name"), s(p, "value"));
            let list: Vec<Value> = match p.get("document") {
                Some(Value::Object(o)) => o
                    .iter()
                    .map(|(k, v)| {
                        let mut entry = Map::new();
                        entry.insert(key.clone(), Value::String(k.clone()));
                        entry.insert(val.clone(), v.clone());
                        Value::Object(entry)
                    })
                    .collect(),
                _ => Vec::new(),
            };
            set(p, "documentList", Value::Array(list))
        }
        "pub.document:documentListToDocument" => {
            let (key, val) = (s(p, "name"), s(p, "value"));
            let items = match p.get("documentList") {
                Some(Value::Array(a)) => a.clone(),
                // A single document instead of a list: the service does nothing.
                _ => return Ok(()),
            };
            let mut doc = Map::new();
            for item in items {
                if let Some(k) = item.get(&key).filter(|k| !k.is_null()) {
                    doc.insert(to_text(k), item.get(&val).cloned().unwrap_or(Value::Null));
                }
            }
            set(p, "document", Value::Object(doc))
        }
        "pub.document:insertDocument" => {
            let mut items = docs(p, "documents")?;
            let doc = p.get("insertDocument").cloned().unwrap_or(Value::Null);
            let at = match s(p, "index").trim() {
                "" => items.len(),
                t => t
                    .parse::<usize>()
                    .ok()
                    .filter(|i| *i <= items.len())
                    .ok_or_else(|| FlowError::service(format!("index '{t}' is out of range")))?,
            };
            items.insert(at, doc);
            set(p, "documents", Value::Array(items))
        }
        "pub.document:deleteDocuments" => {
            let items = docs(p, "documents")?;
            let mut doomed = Vec::new();
            for v in list(p, "indices") {
                let text = to_text(&v);
                let i = text
                    .trim()
                    .parse::<usize>()
                    .ok()
                    .filter(|i| *i < items.len())
                    .ok_or_else(|| FlowError::service(format!("index '{text}' is out of range")))?;
                if !doomed.contains(&i) {
                    doomed.push(i);
                }
            }
            let (mut kept, mut deleted) = (Vec::new(), Vec::new());
            for (i, item) in items.into_iter().enumerate() {
                if doomed.contains(&i) {
                    deleted.push(item);
                } else {
                    kept.push(item);
                }
            }
            set(p, "documents", Value::Array(kept))?;
            set(p, "deletedDocuments", Value::Array(deleted))
        }
        "pub.document:sortDocuments" => {
            let mut items = docs(p, "documents")?;
            let criteria = sort_criteria(p)?;
            let mut failure = None;
            items.sort_by(|a, b| {
                for c in &criteria {
                    match c.compare(a, b) {
                        Ok(Ordering::Equal) => {}
                        Ok(other) => return other,
                        Err(e) => {
                            failure.get_or_insert(e);
                            return Ordering::Equal;
                        }
                    }
                }
                Ordering::Equal
            });
            if let Some(e) = failure {
                return Err(e);
            }
            set(p, "documents", Value::Array(items))
        }
        "pub.document:searchDocuments" => {
            let items = docs(p, "documents")?;
            let criterion = match p.get("searchCriteria") {
                Some(c @ Value::Object(_)) => Criterion::parse(c, "searchCriteria")?,
                _ => {
                    return Err(FlowError::service(
                        "searchCriteria must be a document with a key",
                    ))
                }
            };
            // No `value`: search for documents where the key is null or missing.
            let wanted = match p.get("searchCriteria").and_then(|c| c.get("value")) {
                None | Some(Value::Null) => None,
                Some(v) => Some(criterion.to_key(v)?),
            };
            let (mut found, mut indices) = (Vec::new(), Vec::new());
            for (i, doc) in items.iter().enumerate() {
                if criterion.key_of(doc)? == wanted {
                    found.push(doc.clone());
                    indices.push(Value::String(i.to_string()));
                }
            }
            set(p, "resultdocuments", Value::Array(found))?;
            set(p, "documentListIndices", Value::Array(indices))?;
            set(p, "documents", Value::Array(items))
        }
        "pub.document:groupDocuments" => {
            let items = docs(p, "documents")?;
            let criteria: Vec<Criterion> = list(p, "groupCriteria")
                .iter()
                .map(|c| Criterion::parse(c, "groupCriteria"))
                .collect::<Result<_, _>>()?;
            if criteria.is_empty() {
                return Err(FlowError::service(
                    "groupCriteria needs at least one entry with a key",
                ));
            }
            // Groups come out in order of first appearance; documents keep their input order.
            let mut position = std::collections::HashMap::new();
            let mut groups: Vec<Vec<Value>> = Vec::new();
            for doc in items {
                let mut signature = String::new();
                for c in &criteria {
                    match c.key_of(&doc)? {
                        None => signature.push_str("-;"),
                        Some(k) => signature.push_str(&k.signature()),
                    }
                }
                let at = *position.entry(signature).or_insert_with(|| {
                    groups.push(Vec::new());
                    groups.len() - 1
                });
                groups[at].push(doc);
            }
            let groups = groups
                .into_iter()
                .map(|g| {
                    let mut group = Map::new();
                    group.insert("documents".to_string(), Value::Array(g));
                    Value::Object(group)
                })
                .collect();
            set(p, "documentGroups", Value::Array(groups))
        }
        "pub.document:documentToXMLValues" => {
            let xml = crate::xmlvalues::encode(p.get("document").unwrap_or(&Value::Null))?;
            out(p, "xmlvalues", xml)
        }
        "pub.document:XMLValuesToDocument" => {
            let doc = crate::xmlvalues::decode(&s(p, "xmlvalues"))?;
            set(p, "document", doc)
        }
        "pub.document:documentToBytes" => {
            let doc = p.get("document").cloned().unwrap_or(Value::Null);
            if !doc.is_object() {
                return Err(FlowError::service("document must be a document"));
            }
            let mut bytes = DOC_BYTES_MAGIC.to_vec();
            bytes.extend(serde_json::to_string(&doc).unwrap_or_default().into_bytes());
            set(p, "documentBytes", bytes_to_value(&bytes))
        }
        "pub.document:bytesToDocument" => {
            let bytes = value_to_bytes(p.get("documentBytes").unwrap_or(&Value::Null))?;
            let doc = bytes
                .strip_prefix(DOC_BYTES_MAGIC)
                .and_then(|body| std::str::from_utf8(body).ok())
                .and_then(|text| serde_json::from_str::<Value>(text).ok())
                .filter(Value::is_object)
                .ok_or_else(|| {
                    FlowError::service(
                        "documentBytes was not created by pub.document:documentToBytes",
                    )
                })?;
            set(p, "document", doc)
        }
        other => Err(FlowError::service(format!("{other} has no implementation"))),
    }
}

// ----- sorting -----------------------------------------------------------------------------

enum Mode {
    Text,
    Number,
    Time(String),
}

struct Criterion {
    key: String,
    descending: bool,
    mode: Mode,
}

#[derive(PartialEq)]
enum Key {
    Text(String),
    Number(f64),
    Time(i64),
}

fn sort_criteria(p: &Value) -> Result<Vec<Criterion>, FlowError> {
    list(p, "sortCriteria")
        .iter()
        .map(|c| Criterion::parse(c, "sortCriteria"))
        .collect()
}

impl Key {
    /// Text that is equal for two keys exactly when the keys are equal.
    fn signature(&self) -> String {
        match self {
            Key::Text(t) => format!("s{}:{t};", t.len()),
            // `+ 0.0` turns -0.0 into 0.0, which compare equal.
            Key::Number(n) => format!("n{};", (n + 0.0).to_bits()),
            Key::Time(t) => format!("t{t};"),
        }
    }
}

impl Criterion {
    /// Reads `key`, `compareStringsAs`, `pattern` and `order` from a criteria document.
    fn parse(c: &Value, param: &str) -> Result<Criterion, FlowError> {
        let field = |n: &str| c.get(n).map(to_text).unwrap_or_default();
        let key = field("key");
        if key.trim().is_empty() {
            return Err(FlowError::service(format!(
                "every {param} entry needs a key"
            )));
        }
        let mode = match field("compareStringsAs")
            .trim()
            .to_ascii_lowercase()
            .as_str()
        {
            "" | "string" => Mode::Text,
            "numeric" => Mode::Number,
            "datetime" => Mode::Time(field("pattern")),
            other => {
                return Err(FlowError::service(format!(
                    "compareStringsAs must be string, numeric or datetime, got '{other}'"
                )))
            }
        };
        Ok(Criterion {
            key,
            descending: field("order").trim().eq_ignore_ascii_case("descending"),
            mode,
        })
    }

    fn to_key(&self, v: &Value) -> Result<Key, FlowError> {
        let text = to_text(v);
        Ok(match &self.mode {
            Mode::Text => Key::Text(text),
            Mode::Number => Key::Number(
                parse_num(&text)
                    .ok_or_else(|| FlowError::service(format!("'{text}' is not a number")))?,
            ),
            Mode::Time(pattern) => Key::Time(datetime::parse(&text, pattern, 0)?),
        })
    }

    fn key_of(&self, doc: &Value) -> Result<Option<Key>, FlowError> {
        get_at(doc, &path_from_str(&self.key))
            .filter(|v| !v.is_null())
            .map(|v| self.to_key(v))
            .transpose()
    }

    /// Documents without the key sort first when ascending and last when descending.
    fn compare(&self, a: &Value, b: &Value) -> Result<Ordering, FlowError> {
        Ok(match (self.key_of(a)?, self.key_of(b)?) {
            (None, None) => Ordering::Equal,
            (None, Some(_)) => {
                if self.descending {
                    Ordering::Greater
                } else {
                    Ordering::Less
                }
            }
            (Some(_), None) => {
                if self.descending {
                    Ordering::Less
                } else {
                    Ordering::Greater
                }
            }
            (Some(x), Some(y)) => {
                let ord = match (x, y) {
                    (Key::Text(x), Key::Text(y)) => x.cmp(&y),
                    (Key::Number(x), Key::Number(y)) => {
                        x.partial_cmp(&y).unwrap_or(Ordering::Equal)
                    }
                    (Key::Time(x), Key::Time(y)) => x.cmp(&y),
                    _ => Ordering::Equal,
                };
                if self.descending {
                    ord.reverse()
                } else {
                    ord
                }
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn run(name: &str, mut pipe: Value) -> Result<Value, FlowError> {
        call(name, &mut pipe)?;
        Ok(pipe)
    }

    #[test]
    fn hashtable_round_trip() {
        let p = run("pub.hashtable:createHashtable", json!({})).unwrap();
        let p = run(
            "pub.hashtable:put",
            json!({"hashtable": p["hashtable"], "key": "a", "value": "1"}),
        )
        .unwrap();
        let p = run(
            "pub.hashtable:put",
            json!({"hashtable": p["hashtable"], "key": "b", "value": "2"}),
        )
        .unwrap();
        assert_eq!(run("pub.hashtable:size", p.clone()).unwrap()["size"], "2");
        assert_eq!(
            run("pub.hashtable:listKeys", p.clone()).unwrap()["keys"],
            json!(["a", "b"])
        );
        let mut q = p.clone();
        q["key"] = json!("b");
        assert_eq!(run("pub.hashtable:get", q.clone()).unwrap()["value"], "2");
        assert_eq!(
            run("pub.hashtable:containsKey", q.clone()).unwrap()["containsKey"],
            "true"
        );
        let r = run("pub.hashtable:remove", q).unwrap();
        assert_eq!(r["value"], "2");
        assert_eq!(r["hashtable"], json!({"a": "1"}));
        let mut q = p;
        q["key"] = json!("zzz");
        assert_eq!(
            run("pub.hashtable:containsKey", q).unwrap()["containsKey"],
            "false"
        );
    }

    #[test]
    fn document_and_document_list_convert_both_ways() {
        let p = run(
            "pub.document:documentToDocumentList",
            json!({"document": {"cx_timeout": "1000", "cx_max": "2500"}, "name": "pName", "value": "pValue"}),
        )
        .unwrap();
        assert_eq!(
            p["documentList"],
            json!([{"pName": "cx_timeout", "pValue": "1000"}, {"pName": "cx_max", "pValue": "2500"}])
        );
        let back = run(
            "pub.document:documentListToDocument",
            json!({"documentList": p["documentList"], "name": "pName", "value": "pValue"}),
        )
        .unwrap();
        assert_eq!(
            back["document"],
            json!({"cx_timeout": "1000", "cx_max": "2500"})
        );
    }

    #[test]
    fn insert_and_delete() {
        let p = run(
            "pub.document:insertDocument",
            json!({"documents": [{"n": "a"}, {"n": "c"}], "insertDocument": {"n": "b"}, "index": "1"}),
        )
        .unwrap();
        assert_eq!(p["documents"], json!([{"n": "a"}, {"n": "b"}, {"n": "c"}]));
        let p = run(
            "pub.document:deleteDocuments",
            json!({"documents": p["documents"], "indices": ["0", "2"]}),
        )
        .unwrap();
        assert_eq!(p["documents"], json!([{"n": "b"}]));
        assert_eq!(p["deletedDocuments"], json!([{"n": "a"}, {"n": "c"}]));
        assert!(run(
            "pub.document:deleteDocuments",
            json!({"documents": [{}], "indices": ["5"]})
        )
        .is_err());
    }

    #[test]
    fn search_documents_by_mode() {
        let docs = json!([
            {"n": "a", "age": "30", "d": "2008-01-10"},
            {"n": "b", "age": "30.0", "d": "2008-01-11", "kid": {"n": "x"}},
            {"age": "7"},
            {"n": null}
        ]);
        let search = |criteria: Value| {
            run(
                "pub.document:searchDocuments",
                json!({"documents": docs, "searchCriteria": criteria}),
            )
            .unwrap()
        };
        let r = search(json!({"key": "n", "value": "b"}));
        assert_eq!(r["resultdocuments"], json!([docs[1]]));
        assert_eq!(r["documentListIndices"], json!(["1"]));
        assert_eq!(r["documents"], docs);
        let r = search(json!({"key": "age", "value": "30", "compareStringsAs": "numeric"}));
        assert_eq!(r["documentListIndices"], json!(["0", "1"]));
        let r = search(json!({"key": "age", "value": "30"}));
        assert_eq!(r["documentListIndices"], json!(["0"]));
        let r = search(
            json!({"key": "d", "value": "2008-01-10", "compareStringsAs": "datetime", "pattern": "yyyy-MM-dd"}),
        );
        assert_eq!(r["documentListIndices"], json!(["0"]));
        let r = search(json!({"key": "kid/n", "value": "x"}));
        assert_eq!(r["documentListIndices"], json!(["1"]));
        // no value: documents whose key is null or missing
        let r = search(json!({"key": "n"}));
        assert_eq!(r["documentListIndices"], json!(["2", "3"]));
        let r = search(json!({"key": "n", "value": "zzz"}));
        assert_eq!(r["resultdocuments"], json!([]));
        for bad in [
            json!({"value": "x"}),
            json!({"key": "n", "compareStringsAs": "other"}),
        ] {
            assert!(run(
                "pub.document:searchDocuments",
                json!({"documents": docs, "searchCriteria": bad})
            )
            .is_err());
        }
        assert!(run("pub.document:searchDocuments", json!({"documents": docs})).is_err());
    }

    #[test]
    fn group_documents_by_one_and_several_keys() {
        let docs = json!([
            {"n": "a", "age": "30"},
            {"n": "b", "age": "30"},
            {"n": "a", "age": "30.0"},
            {"age": "30"},
            {"n": "a", "age": "7"},
            {"n": "x", "age": "30"}
        ]);
        let group = |criteria: Value| {
            run(
                "pub.document:groupDocuments",
                json!({"documents": docs, "groupCriteria": criteria}),
            )
            .unwrap()["documentGroups"]
                .clone()
        };
        let g = group(json!([{"key": "n"}]));
        assert_eq!(
            g,
            json!([
                {"documents": [docs[0], docs[2], docs[4]]},
                {"documents": [docs[1]]},
                {"documents": [docs[3]]},
                {"documents": [docs[5]]}
            ])
        );
        let g = group(json!([{"key": "n"}, {"key": "age", "compareStringsAs": "numeric"}]));
        assert_eq!(g.as_array().unwrap().len(), 5);
        assert_eq!(g[0], json!({"documents": [docs[0], docs[2]]}));
        // "a" + "30" differs from "a" + "30.0" in string mode
        let g = group(json!([{"key": "n"}, {"key": "age"}]));
        assert_eq!(g.as_array().unwrap().len(), 6);
        let r = run("pub.document:groupDocuments", json!({"documents": []}));
        assert!(r.is_err());
        let r = run(
            "pub.document:groupDocuments",
            json!({"documents": [], "groupCriteria": [{"key": "n"}]}),
        )
        .unwrap();
        assert_eq!(r["documentGroups"], json!([]));
    }

    #[test]
    fn document_bytes_round_trip() {
        let doc = json!({"a": "1", "list": [1, 2.5, null, true], "d": {"x": [{"y": "é"}]}});
        let p = run("pub.document:documentToBytes", json!({"document": doc})).unwrap();
        assert!(p["documentBytes"].as_array().unwrap().len() > 8);
        let back = run(
            "pub.document:bytesToDocument",
            json!({"documentBytes": p["documentBytes"]}),
        )
        .unwrap();
        assert_eq!(back["document"], doc);
        for bad in [json!(null), json!([1, 2, 3]), json!("not bytes")] {
            assert!(run(
                "pub.document:bytesToDocument",
                json!({"documentBytes": bad})
            )
            .is_err());
        }
        assert!(run("pub.document:documentToBytes", json!({})).is_err());
    }

    #[test]
    fn sorts_by_several_criteria_with_missing_keys() {
        let docs = json!([
            {"name": "b", "age": "30"},
            {"name": "a", "age": "9"},
            {"name": "a", "age": "30"},
            {"age": "1"}
        ]);
        let p = run(
            "pub.document:sortDocuments",
            json!({"documents": docs, "sortCriteria": [
                {"key": "name", "order": "ascending"},
                {"key": "age", "order": "descending", "compareStringsAs": "numeric"}
            ]}),
        )
        .unwrap();
        assert_eq!(
            p["documents"],
            json!([{"age": "1"}, {"name": "a", "age": "30"}, {"name": "a", "age": "9"}, {"name": "b", "age": "30"}])
        );
        let p = run(
            "pub.document:sortDocuments",
            json!({"documents": [{"d": "2024-02-01"}, {"d": "2023-12-31"}],
                   "sortCriteria": [{"key": "d", "compareStringsAs": "datetime", "pattern": "yyyy-MM-dd"}]}),
        )
        .unwrap();
        assert_eq!(
            p["documents"],
            json!([{"d": "2023-12-31"}, {"d": "2024-02-01"}])
        );
    }
}
