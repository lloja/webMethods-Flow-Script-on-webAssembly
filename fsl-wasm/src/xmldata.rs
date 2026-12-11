//! `pub.xmldata`: the services that work on XMLData documents given as plain Documents.
//!
//! Checked on a real Integration Server 11.1 (2026-12-09, `/invoke/pub.xmldata/<name>`):
//! - The tag setter is `setNamespaceTag` (the catalog had a typo) and the particle input of the tag
//!   services is `particleId` (lower case `d`; with another spelling it defaults to 1).
//! - Every service fails with `[ISS.0086.9373]` when the document is missing. A value that is not a
//!   Document is a `ClassCastException`.
//! - A key of `*attributes` is `ncName` or `ncName#namespace`. A key of `*instance` or
//!   `*namespace` is `{particleId}ncName` or `{particleId}ncName#namespace`, and its value is a
//!   Document of tags or, with an `index`, an array of such Documents (padded with null).
//! - `xmlDataToXMLString` does not escape text unless `encode` is `true`, does not check names,
//!   and writes a namespace as the prefix `nsK` declared on the element. The `*attributes`,
//!   `*instance` and `*namespace` keys at the start of an element Document are not content; any
//!   other key that starts with `*` is written inline, without an element.
//!
//! Not checked on the server: the order of the checks when several inputs are wrong (the order here
//! is the one seen), the text of an attribute whose value is a Document (written as it is read), and
//! `setNamespaceTag` behaviour beyond what it shares with `setInstanceTag`.
//!
//! Not supported (they need XML nodes or document types): `queryXMLNode`, `getGroupObjects`,
//! `getGroupValues`, `domNodeToXMLData`.

use serde_json::{json, Map, Value};

use crate::error::FlowError;
use crate::services::{check_generated_size, s, set, Res};
use crate::value::to_text;

/// Deepest nesting of Documents `xmlDataToXMLString` writes.
const MAX_DEPTH: usize = 128;
/// Largest `index` the tag setters pad an array up to.
const MAX_INDEX: usize = 100_000;

const NO_DOC: &str = "[ISS.0086.9373] The document specified as input for the xmlDataDocument parameter does not exist or is not of type XMLData.";
const NO_NC_NAME: &str = "java.lang.NullPointerException: Cannot invoke \"java.lang.String.startsWith(java.lang.String)\" because \"this.ncName\" is null";
const NULL_KEY: &str =
    "com.wm.util.BasisRuntimeException: [BAC.0001.0060] RuntimeException: cannot insert null key";

/// Dispatches a `pub.xmldata:*` service call.
pub fn call(name: &str, p: &mut Value) -> Res {
    match name {
        "pub.xmldata:getAttributes" => get_attributes(p),
        "pub.xmldata:setAttribute" => set_attribute(p),
        "pub.xmldata:getInstanceTag" => get_tag(p, "*instance"),
        "pub.xmldata:setInstanceTag" => set_tag(p, "*instance"),
        "pub.xmldata:setNamespaceTag" => set_tag(p, "*namespace"),
        "pub.xmldata:getNamespaceTags" => get_namespace_tags(p),
        "pub.xmldata:xmlDataToXMLString" => xml_data_to_xml_string(p),
        other => Err(FlowError::service(format!(
            "{other} is not supported: it needs XML nodes or document types"
        ))),
    }
}

// ----- helpers ---------------------------------------------------------------------------

/// The Java class name the server reports for a value.
fn java_class(v: &Value) -> &'static str {
    match v {
        Value::String(_) | Value::Null => "java.lang.String",
        Value::Bool(_) => "java.lang.Boolean",
        Value::Number(n) if n.is_i64() || n.is_u64() => "java.lang.Long",
        Value::Number(_) => "java.lang.Double",
        Value::Object(_) => "com.wm.data.IData",
        Value::Array(a) if a.iter().all(|x| x.is_string() || x.is_null()) => "[Ljava.lang.String;",
        Value::Array(a) if a.iter().all(Value::is_object) => "[Lcom.wm.data.IData;",
        Value::Array(_) => "[Ljava.lang.Object;",
    }
}

fn class_cast(v: &Value) -> FlowError {
    FlowError::service(format!(
        "java.lang.ClassCastException: {} incompatible with com.wm.data.IData",
        java_class(v)
    ))
}

fn opt_text(p: &Value, name: &str) -> Option<String> {
    p.get(name).filter(|v| !v.is_null()).map(to_text)
}

/// A Document input, read only.
fn doc<'a>(p: &'a Value, name: &str) -> Result<&'a Map<String, Value>, FlowError> {
    match p.get(name) {
        None | Some(Value::Null) => Err(FlowError::service(NO_DOC)),
        Some(Value::Object(m)) => Ok(m),
        Some(other) => Err(class_cast(other)),
    }
}

/// A Document input, changed in place.
fn doc_mut<'a>(p: &'a mut Value, name: &str) -> Result<&'a mut Map<String, Value>, FlowError> {
    match p.get_mut(name) {
        None | Some(Value::Null) => Err(FlowError::service(NO_DOC)),
        Some(Value::Object(m)) => Ok(m),
        Some(other) => Err(class_cast(other)),
    }
}

/// `Integer.parseInt` of a number input.
fn parse_int(text: &str) -> Result<i32, FlowError> {
    text.parse::<i32>().map_err(|_| {
        FlowError::service(format!(
            "java.lang.NumberFormatException: For input string: \"{text}\""
        ))
    })
}

/// `particleId`: 1 when it is missing.
fn particle_id(p: &Value) -> Result<i32, FlowError> {
    opt_text(p, "particleId").map_or(Ok(1), |t| parse_int(&t))
}

/// `index`: `None` when it is missing or negative.
fn index_of(p: &Value) -> Result<Option<usize>, FlowError> {
    match opt_text(p, "index") {
        None => Ok(None),
        Some(t) => Ok(usize::try_from(parse_int(&t)?).ok()),
    }
}

/// The key of a field in `*instance` and `*namespace`.
fn tag_key(p: &Value) -> Result<(String, Option<usize>), FlowError> {
    let particle = particle_id(p)?;
    let index = index_of(p)?;
    let name = opt_text(p, "ncName").ok_or_else(|| FlowError::service(NO_NC_NAME))?;
    let key = match opt_text(p, "namespace").filter(|n| !n.is_empty()) {
        Some(ns) => format!("{{{particle}}}{name}#{ns}"),
        None => format!("{{{particle}}}{name}"),
    };
    Ok((key, index))
}

/// The Document of tags a key and an index point to.
fn tags_at<'a>(
    parent: &'a Map<String, Value>,
    section: &str,
    key: &str,
    index: Option<usize>,
) -> Result<Option<&'a Map<String, Value>>, FlowError> {
    let section = match parent.get(section) {
        None | Some(Value::Null) => return Ok(None),
        Some(Value::Object(m)) => m,
        Some(other) => return Err(class_cast(other)),
    };
    Ok(match (section.get(key), index) {
        (Some(Value::Object(m)), None) => Some(m),
        (Some(Value::Array(a)), Some(i)) => a.get(i).and_then(Value::as_object),
        _ => None,
    })
}

// ----- attributes ------------------------------------------------------------------------

fn get_attributes(p: &mut Value) -> Res {
    let nc = opt_text(p, "ncName");
    let ns = opt_text(p, "namespace");
    let results: Vec<Value> = doc(p, "xmlDataAttributes")?
        .iter()
        .filter_map(|(key, value)| {
            let (name, space) = key.split_once('#').unwrap_or((key, ""));
            let wanted =
                nc.as_deref().is_none_or(|n| n == name) && ns.as_deref().is_none_or(|n| n == space);
            wanted.then(|| json!({"ncName": name, "namespace": space, "value": value}))
        })
        .collect();
    set(p, "results", Value::Array(results))
}

fn set_attribute(p: &mut Value) -> Res {
    let nc = opt_text(p, "ncName");
    let ns = s(p, "namespace");
    let value = p.get("value").cloned().unwrap_or(Value::Null);
    let attributes = doc_mut(p, "xmlDataAttributes")?;
    let name = nc.ok_or_else(|| FlowError::service(NULL_KEY))?;
    let key = if ns.is_empty() {
        name
    } else {
        format!("{name}#{ns}")
    };
    attributes.insert(key, value);
    Ok(())
}

// ----- instance and namespace tags -------------------------------------------------------

fn get_tag(p: &mut Value, section: &str) -> Res {
    doc(p, "xmlDataParent")?;
    let (key, index) = tag_key(p)?;
    let tag = opt_text(p, "tagName");
    let value = tags_at(doc(p, "xmlDataParent")?, section, &key, index)?
        .zip(tag)
        .and_then(|(tags, name)| tags.get(&name))
        .cloned()
        .unwrap_or(Value::Null);
    set(p, "tagValue", value)
}

fn get_namespace_tags(p: &mut Value) -> Res {
    doc(p, "xmlDataParent")?;
    let (key, index) = tag_key(p)?;
    let results = tags_at(doc(p, "xmlDataParent")?, "*namespace", &key, index)?.map(|tags| {
        Value::Array(
            tags.iter()
                .map(|(name, value)| json!({"tagName": name, "tagValue": value}))
                .collect(),
        )
    });
    set(p, "results", results.unwrap_or(Value::Null))
}

/// Sets `tagName` to `tagValue` in the Document at the key (or, with an `index`, in the array
/// there). Without a `tagValue` nothing changes. What was at the key and is not a Document (or an
/// array when there is an `index`) is replaced.
fn set_tag(p: &mut Value, section: &str) -> Res {
    doc(p, "xmlDataParent")?;
    let (key, index) = tag_key(p)?;
    let Some(tag_value) = p.get("tagValue").filter(|v| !v.is_null()).cloned() else {
        return Ok(());
    };
    let tag_name = opt_text(p, "tagName").ok_or_else(|| FlowError::service(NULL_KEY))?;
    if index.is_some_and(|i| i > MAX_INDEX) {
        return Err(FlowError::service(format!(
            "index is larger than the limit of {MAX_INDEX}"
        )));
    }

    let slot = doc_mut(p, "xmlDataParent")?
        .entry(section)
        .or_insert_with(|| Value::Object(Map::new()));
    if slot.is_null() {
        *slot = Value::Object(Map::new());
    }
    let tags = match slot {
        Value::Object(m) => m,
        other => return Err(class_cast(other)),
    };

    match index {
        None => {
            let mut at = match tags.get(&key) {
                Some(Value::Object(m)) => m.clone(),
                _ => Map::new(),
            };
            at.insert(tag_name, tag_value);
            tags.insert(key, Value::Object(at));
        }
        Some(i) => {
            let mut items = match tags.get(&key) {
                Some(Value::Array(a)) => a.clone(),
                _ => Vec::new(),
            };
            if items.len() <= i {
                items.resize(i + 1, Value::Null);
            }
            let mut at = match &items[i] {
                Value::Object(m) => m.clone(),
                Value::Null => Map::new(),
                other => return Err(class_cast(other)),
            };
            at.insert(tag_name, tag_value);
            items[i] = Value::Object(at);
            tags.insert(key, Value::Array(items));
        }
    }
    Ok(())
}

// ----- xmlDataToXMLString ----------------------------------------------------------------

fn xml_data_to_xml_string(p: &mut Value) -> Res {
    let encode = s(p, "encode").eq_ignore_ascii_case("true");
    let mut writer = Writer {
        out: String::new(),
        bindings: Vec::new(),
        undo: Vec::new(),
        encode,
    };
    writer.children(doc(p, "xmlDataDocument")?, 0)?;
    set(p, "xmlString", Value::String(writer.out))
}

/// Splits `name#namespace`; an empty namespace is none.
fn split_key(key: &str) -> (&str, Option<&str>) {
    match key.split_once('#') {
        Some((name, ns)) if !ns.is_empty() => (name, Some(ns)),
        Some((name, _)) => (name, None),
        None => (key, None),
    }
}

struct Writer {
    out: String,
    /// `bindings[k]` holds the namespaces `nsK` is bound to, the nearest last.
    bindings: Vec<Vec<String>>,
    /// The `k` of every binding, in the order they were made.
    undo: Vec<usize>,
    encode: bool,
}

impl Writer {
    fn escape(&self, text: &str) -> String {
        if !self.encode {
            return text.to_string();
        }
        let mut escaped = String::with_capacity(text.len());
        for c in text.chars() {
            match c {
                '&' => escaped.push_str("&amp;"),
                '<' => escaped.push_str("&lt;"),
                '>' => escaped.push_str("&gt;"),
                '"' => escaped.push_str("&quot;"),
                '\'' => escaped.push_str("&#39;"),
                _ => escaped.push(c),
            }
        }
        escaped
    }

    fn text(&mut self, text: &str) {
        let escaped = self.escape(text);
        self.out.push_str(&escaped);
    }

    fn unexpected(&mut self, v: &Value) {
        self.out.push_str("!!Something totally unexpected: ");
        self.out.push_str(java_class(v));
    }

    /// The lowest `k` whose prefix `nsK` is bound to `uri` here.
    fn find(&self, uri: &str) -> Option<usize> {
        self.bindings
            .iter()
            .position(|stack| stack.last().is_some_and(|u| u == uri))
    }

    /// Binds `nsK` to `uri` and returns the declaration to write.
    fn bind(&mut self, k: usize, uri: &str) -> String {
        if self.bindings.len() <= k {
            self.bindings.resize(k + 1, Vec::new());
        }
        self.bindings[k].push(uri.to_string());
        self.undo.push(k);
        format!(" xmlns:ns{k}=\"{}\"", self.escape(uri))
    }

    /// The content of an element Document: its keys, past the leading `*attributes`,
    /// `*instance` and `*namespace`.
    fn children(&mut self, doc: &Map<String, Value>, depth: usize) -> Res {
        if depth > MAX_DEPTH {
            return Err(FlowError::service(format!(
                "xmlDataDocument is nested more than {MAX_DEPTH} levels"
            )));
        }
        let mut leading = true;
        for (key, value) in doc {
            if leading && matches!(key.as_str(), "*attributes" | "*instance" | "*namespace") {
                continue;
            }
            leading = false;
            if key.starts_with('*') {
                self.inline(value, depth)?;
            } else if let Value::Array(items) = value {
                for item in items {
                    self.element(key, item, depth)?;
                }
            } else {
                self.element(key, value, depth)?;
            }
        }
        Ok(())
    }

    /// A value of a `*` key, written without an element.
    fn inline(&mut self, value: &Value, depth: usize) -> Res {
        match value {
            Value::Null => {}
            Value::String(t) => self.text(t),
            Value::Object(m) => self.children(m, depth + 1)?,
            Value::Array(items) => {
                for item in items {
                    match item {
                        Value::Null => {}
                        Value::String(t) => self.text(t),
                        Value::Object(m) => self.children(m, depth + 1)?,
                        other => self.unexpected(other),
                    }
                }
            }
            other => self.unexpected(other),
        }
        Ok(())
    }

    fn element(&mut self, key: &str, value: &Value, depth: usize) -> Res {
        check_generated_size(self.out.len())?;
        let (local, ns) = split_key(key);
        let mark = self.undo.len();
        let mut declarations = String::new();
        let mut declared = 0;

        let mut prefix = String::new();
        if let Some(uri) = ns {
            let k = match self.find(uri) {
                Some(k) => k,
                None => {
                    declared += 1;
                    declarations.push_str(&self.bind(declared - 1, uri));
                    declared - 1
                }
            };
            prefix = format!("ns{k}:");
        }

        let attributes = match value {
            Value::Object(m) => match m.get("*attributes") {
                None | Some(Value::Null) => None,
                Some(Value::Object(a)) => Some(a),
                Some(other) => return Err(class_cast(other)),
            },
            _ => None,
        };
        let mut attribute_text = String::new();
        if let Some(attributes) = attributes {
            // each attribute whose namespace is not bound yet declares its own prefix
            let unbound: Vec<&str> = attributes
                .keys()
                .filter_map(|k| split_key(k).1)
                .filter(|uri| self.find(uri).is_none())
                .collect();
            for uri in unbound {
                declared += 1;
                declarations.push_str(&self.bind(declared - 1, uri));
            }
            for (name, v) in attributes {
                let (local, ns) = split_key(name);
                let attr_prefix = ns
                    .and_then(|uri| self.find(uri))
                    .map_or(String::new(), |k| format!("ns{k}:"));
                let text = match v {
                    Value::String(t) => t.clone(),
                    Value::Null => "null".to_string(),
                    other => to_text(other),
                };
                attribute_text
                    .push_str(&format!(" {attr_prefix}{local}=\"{}\"", self.escape(&text)));
            }
        }

        self.out
            .push_str(&format!("<{prefix}{local}{declarations}{attribute_text}>"));
        match value {
            Value::Null => {}
            Value::String(t) => self.text(t),
            Value::Object(m) => self.children(m, depth + 1)?,
            other => self.unexpected(other),
        }
        self.out.push_str(&format!("</{prefix}{local}>"));

        while self.undo.len() > mark {
            if let Some(k) = self.undo.pop() {
                self.bindings[k].pop();
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(name: &str, input: Value) -> Result<Value, FlowError> {
        let mut p = input;
        call(&format!("pub.xmldata:{name}"), &mut p)?;
        Ok(p)
    }

    fn xml(document: Value) -> String {
        run("xmlDataToXMLString", json!({ "xmlDataDocument": document })).unwrap()["xmlString"]
            .as_str()
            .unwrap()
            .to_string()
    }

    fn xml_encoded(document: Value, encode: &str) -> String {
        run(
            "xmlDataToXMLString",
            json!({ "xmlDataDocument": document, "encode": encode }),
        )
        .unwrap()["xmlString"]
            .as_str()
            .unwrap()
            .to_string()
    }

    // ----- attributes --------------------------------------------------------------------

    #[test]
    fn set_and_get_attributes() {
        let p = run(
            "setAttribute",
            json!({"xmlDataAttributes": {"k": "1"}, "ncName": "a", "namespace": "urn:x", "value": "v"}),
        )
        .unwrap();
        assert_eq!(p["xmlDataAttributes"], json!({"k": "1", "a#urn:x": "v"}));

        // replaced in place, a missing value is null
        let p = run(
            "setAttribute",
            json!({"xmlDataAttributes": {"k": "1", "m": "2"}, "ncName": "k", "value": "9"}),
        )
        .unwrap();
        assert_eq!(p["xmlDataAttributes"], json!({"k": "9", "m": "2"}));
        let p = run(
            "setAttribute",
            json!({"xmlDataAttributes": {}, "ncName": "n"}),
        )
        .unwrap();
        assert_eq!(p["xmlDataAttributes"], json!({"n": null}));

        let attrs = json!({"k": "1", "k#urn:x": "2", "m#urn:x": "3"});
        let get = |nc: Option<&str>, ns: Option<&str>| {
            let mut input = json!({"xmlDataAttributes": attrs});
            if let Some(n) = nc {
                input["ncName"] = json!(n);
            }
            if let Some(n) = ns {
                input["namespace"] = json!(n);
            }
            run("getAttributes", input).unwrap()["results"].clone()
        };
        assert_eq!(get(None, None).as_array().unwrap().len(), 3);
        assert_eq!(get(Some("k"), None).as_array().unwrap().len(), 2);
        assert_eq!(get(None, Some("urn:x")).as_array().unwrap().len(), 2);
        assert_eq!(
            get(Some("k"), Some("")),
            json!([{"ncName": "k", "namespace": "", "value": "1"}])
        );
        assert_eq!(
            get(Some("k"), Some("urn:x")),
            json!([{"ncName": "k", "namespace": "urn:x", "value": "2"}])
        );
        assert_eq!(get(Some("zz"), None), json!([]));
    }

    #[test]
    fn attribute_errors() {
        let no_doc =
            "[ISS.0086.9373] The document specified as input for the xmlDataDocument parameter";
        for (name, input) in [
            ("getAttributes", json!({})),
            ("setAttribute", json!({"ncName": "a"})),
            ("getInstanceTag", json!({"ncName": "a"})),
            ("setInstanceTag", json!({"ncName": "a"})),
            ("getNamespaceTags", json!({"ncName": "a"})),
            ("xmlDataToXMLString", json!({})),
        ] {
            let err = run(name, input).unwrap_err().to_string();
            assert!(err.contains(no_doc), "{name}: {err}");
        }
        let err = run("setAttribute", json!({"xmlDataAttributes": {}}))
            .unwrap_err()
            .to_string();
        assert!(err.contains("[BAC.0001.0060]"), "{err}");
        let err = run("xmlDataToXMLString", json!({"xmlDataDocument": "text"}))
            .unwrap_err()
            .to_string();
        assert!(
            err.contains("java.lang.String incompatible with com.wm.data.IData"),
            "{err}"
        );
    }

    // ----- tags --------------------------------------------------------------------------

    fn set_tag_on(parent: Value, extra: Value) -> Value {
        let mut input =
            json!({"xmlDataParent": parent, "ncName": "a", "tagName": "t", "tagValue": "v"});
        for (k, v) in extra.as_object().unwrap() {
            input[k] = v.clone();
        }
        run("setInstanceTag", input).unwrap()["xmlDataParent"].clone()
    }

    #[test]
    fn set_tag_without_index() {
        assert_eq!(
            set_tag_on(json!({}), json!({})),
            json!({"*instance": {"{1}a": {"t": "v"}}})
        );
        assert_eq!(
            set_tag_on(json!({}), json!({"namespace": "urn:n", "particleId": "3"})),
            json!({"*instance": {"{3}a#urn:n": {"t": "v"}}})
        );
        // merged into the Document at the key; an array there is replaced
        assert_eq!(
            set_tag_on(
                json!({"*instance": {"{1}a": {"u": "w"}}}),
                json!({"index": "-1"})
            ),
            json!({"*instance": {"{1}a": {"u": "w", "t": "v"}}})
        );
        assert_eq!(
            set_tag_on(json!({"*instance": {"{1}a": [{"x": "y"}]}}), json!({})),
            json!({"*instance": {"{1}a": {"t": "v"}}})
        );
        assert_eq!(
            set_tag_on(json!({"*instance": {"{1}a": "str"}}), json!({})),
            json!({"*instance": {"{1}a": {"t": "v"}}})
        );
        // the name of the other service
        let p = run(
            "setNamespaceTag",
            json!({"xmlDataParent": {}, "ncName": "a", "tagName": "p", "tagValue": "urn:q"}),
        )
        .unwrap();
        assert_eq!(
            p["xmlDataParent"],
            json!({"*namespace": {"{1}a": {"p": "urn:q"}}})
        );
    }

    #[test]
    fn set_tag_with_index() {
        assert_eq!(
            set_tag_on(json!({}), json!({"index": "2"})),
            json!({"*instance": {"{1}a": [null, null, {"t": "v"}]}})
        );
        // an existing Document is replaced by the array
        assert_eq!(
            set_tag_on(
                json!({"*instance": {"{1}a": {"u": "w"}}}),
                json!({"index": "1"})
            ),
            json!({"*instance": {"{1}a": [null, {"t": "v"}]}})
        );
        assert_eq!(
            set_tag_on(
                json!({"*instance": {"{1}a": [{"u": "w"}, null]}}),
                json!({"index": "0"})
            ),
            json!({"*instance": {"{1}a": [{"u": "w", "t": "v"}, null]}})
        );
        let err = run(
            "setInstanceTag",
            json!({"xmlDataParent": {"*instance": {"{1}a": [{}, "s"]}}, "ncName": "a",
                   "tagName": "t", "tagValue": "v", "index": "1"}),
        )
        .unwrap_err()
        .to_string();
        assert!(err.contains("ClassCastException"), "{err}");
        let err = run(
            "setInstanceTag",
            json!({"xmlDataParent": {}, "ncName": "a", "tagName": "t", "tagValue": "v",
                   "index": "999999"}),
        )
        .unwrap_err()
        .to_string();
        assert!(err.contains("limit"), "{err}");
    }

    #[test]
    fn set_tag_checks() {
        // no tagValue: nothing changes, no *instance is created
        let p = run(
            "setInstanceTag",
            json!({"xmlDataParent": {}, "ncName": "a", "tagName": "t"}),
        )
        .unwrap();
        assert_eq!(p["xmlDataParent"], json!({}));
        let err = run(
            "setInstanceTag",
            json!({"xmlDataParent": {}, "ncName": "a", "tagValue": "v"}),
        )
        .unwrap_err()
        .to_string();
        assert!(err.contains("cannot insert null key"), "{err}");
        let err = run(
            "setInstanceTag",
            json!({"xmlDataParent": {}, "tagName": "t", "tagValue": "v"}),
        )
        .unwrap_err()
        .to_string();
        assert!(err.contains("this.ncName\" is null"), "{err}");
        // the parse errors come before the missing ncName
        for (field, value) in [("particleId", ""), ("particleId", "z"), ("index", "x")] {
            let mut input = json!({"xmlDataParent": {}, "tagValue": "v"});
            input[field] = json!(value);
            let err = run("setInstanceTag", input).unwrap_err().to_string();
            assert!(
                err.contains(&format!(
                    "NumberFormatException: For input string: \"{value}\""
                )),
                "{err}"
            );
        }
        let err = run(
            "setInstanceTag",
            json!({"xmlDataParent": {"*instance": "s"}, "ncName": "a", "tagName": "t", "tagValue": "v"}),
        )
        .unwrap_err()
        .to_string();
        assert!(err.contains("ClassCastException"), "{err}");
    }

    #[test]
    fn get_tags() {
        let parent = json!({"*instance": {"{1}a": {"t": "v"}, "{1}b#urn:n": [{"t": "w"}, null], "{1}c": "str"},
                            "*namespace": {"{2}a": {"p": "u", "q": null}, "{1}e": {}, "{1}f": "str"}});
        let tag = |nc: &str, ns: &str, pid: &str, index: &str| {
            let mut input = json!({"xmlDataParent": parent, "ncName": nc, "tagName": "t"});
            if !ns.is_empty() {
                input["namespace"] = json!(ns);
            }
            if !pid.is_empty() {
                input["particleId"] = json!(pid);
            }
            if !index.is_empty() {
                input["index"] = json!(index);
            }
            run("getInstanceTag", input).unwrap()["tagValue"].clone()
        };
        assert_eq!(tag("a", "", "", ""), json!("v"));
        assert_eq!(tag("a", "", "1", "-1"), json!("v"));
        assert_eq!(tag("a", "", "2", ""), Value::Null);
        assert_eq!(tag("a", "", "", "0"), Value::Null);
        assert_eq!(tag("b", "urn:n", "", ""), Value::Null);
        assert_eq!(tag("b", "urn:n", "", "0"), json!("w"));
        assert_eq!(tag("b", "urn:n", "", "1"), Value::Null);
        assert_eq!(tag("b", "urn:n", "", "9"), Value::Null);
        assert_eq!(tag("c", "", "", ""), Value::Null);
        assert_eq!(tag("zz", "", "", ""), Value::Null);

        let ns = |nc: &str, pid: &str| {
            run(
                "getNamespaceTags",
                json!({"xmlDataParent": parent, "ncName": nc, "particleId": pid}),
            )
            .unwrap()["results"]
                .clone()
        };
        assert_eq!(
            ns("a", "2"),
            json!([{"tagName": "p", "tagValue": "u"}, {"tagName": "q", "tagValue": null}])
        );
        assert_eq!(ns("e", "1"), json!([]));
        assert_eq!(ns("f", "1"), Value::Null);
        assert_eq!(ns("a", "1"), Value::Null);

        // no *instance at all
        let p = run(
            "getInstanceTag",
            json!({"xmlDataParent": {}, "ncName": "a", "tagName": "t"}),
        )
        .unwrap();
        assert!(p["tagValue"].is_null());
        // a Document of tags at an array key needs an index
        let p = run(
            "getNamespaceTags",
            json!({"xmlDataParent": {"*namespace": {"{1}a": [{"p": "u"}]}}, "ncName": "a", "index": "0"}),
        )
        .unwrap();
        assert_eq!(p["results"], json!([{"tagName": "p", "tagValue": "u"}]));
    }

    // ----- xmlDataToXMLString ------------------------------------------------------------

    #[test]
    fn plain_values() {
        assert_eq!(xml(json!({})), "");
        assert_eq!(xml(json!({"a": "x", "b": "y"})), "<a>x</a><b>y</b>");
        assert_eq!(xml(json!({"a": null})), "<a></a>");
        assert_eq!(xml(json!({"a": ""})), "<a></a>");
        assert_eq!(xml(json!({"a": {}})), "<a></a>");
        assert_eq!(
            xml(json!({"a": ["1", null, "2"]})),
            "<a>1</a><a></a><a>2</a>"
        );
        assert_eq!(xml(json!({"a": []})), "");
        assert_eq!(
            xml(json!({"a": [{"c": "1"}, {"c": "2"}]})),
            "<a><c>1</c></a><a><c>2</c></a>"
        );
        assert_eq!(
            xml(json!({"a": 5})),
            "<a>!!Something totally unexpected: java.lang.Long</a>"
        );
        assert_eq!(
            xml(json!({"a": 1.5, "b": true})),
            "<a>!!Something totally unexpected: java.lang.Double</a>\
             <b>!!Something totally unexpected: java.lang.Boolean</b>"
        );
        assert_eq!(
            xml(json!({"a": [["x"], ["y"]]})),
            "<a>!!Something totally unexpected: [Ljava.lang.String;</a>\
             <a>!!Something totally unexpected: [Ljava.lang.String;</a>"
        );
        // names are not checked
        assert_eq!(xml(json!({"a b": "1"})), "<a b>1</a b>");
    }

    #[test]
    fn escaping_only_when_encode_is_true() {
        let d = json!({"a": "x&<>\"'", "b": {"*attributes": {"k": "&\""}}});
        assert_eq!(xml(d.clone()), "<a>x&<>\"'</a><b k=\"&\"\"></b>");
        assert_eq!(
            xml_encoded(d.clone(), "TRUE"),
            "<a>x&amp;&lt;&gt;&quot;&#39;</a><b k=\"&amp;&quot;\"></b>"
        );
        for other in ["yes", "", "false", "ISO-8859-1"] {
            assert_eq!(xml_encoded(d.clone(), other), xml(d.clone()));
        }
    }

    #[test]
    fn star_keys() {
        // inline values
        assert_eq!(xml(json!({"a": {"*body": "text"}})), "<a>text</a>");
        assert_eq!(xml(json!({"*body": "top"})), "top");
        assert_eq!(xml(json!({"a": {"*body": ["1", "2"]}})), "<a>12</a>");
        assert_eq!(xml(json!({"a": {"*x": {"c": "1"}}})), "<a><c>1</c></a>");
        assert_eq!(xml(json!({"*a": null, "b": "1"})), "<b>1</b>");
        // the leading *attributes, *instance and *namespace are not content
        assert_eq!(
            xml(json!({"a": {"*instance": {"k": "v"}, "*namespace": {"k": "v"}, "b": "t"}})),
            "<a><b>t</b></a>"
        );
        assert_eq!(
            xml(json!({"a": {"*namespace": {"k": "v"}, "*attributes": {"x": "1"}, "b": "t"}})),
            "<a x=\"1\"><b>t</b></a>"
        );
        // later ones are written inline
        assert_eq!(
            xml(json!({"a": {"b": "1", "*attributes": {"k": "1"}}})),
            "<a k=\"1\"><b>1</b><k>1</k></a>"
        );
        assert_eq!(
            xml(json!({"a": {"*attributes": {"x": "1"}, "*attributes2": {"y": "2"}, "b": "t"}})),
            "<a x=\"1\"><y>2</y><b>t</b></a>"
        );
        // a top-level *attributes has no element
        assert_eq!(
            xml(json!({"*attributes": {"x": "1"}, "a": "t"})),
            "<a>t</a>"
        );
    }

    #[test]
    fn attribute_values() {
        assert_eq!(
            xml(json!({"a": {"*attributes": {"x": null, "y": 1, "z": 1.5, "t": true}}})),
            "<a x=\"null\" y=\"1\" z=\"1.5\" t=\"true\"></a>"
        );
        assert_eq!(
            xml(json!({"a": {"*attributes": null, "b": "1"}})),
            "<a><b>1</b></a>"
        );
        let err = run(
            "xmlDataToXMLString",
            json!({"xmlDataDocument": {"a": {"*attributes": "s"}}}),
        )
        .unwrap_err()
        .to_string();
        assert!(err.contains("ClassCastException"), "{err}");
    }

    #[test]
    fn namespaces_as_on_the_server() {
        assert_eq!(
            xml(json!({"a#urn:e": {"b": "t"}})),
            "<ns0:a xmlns:ns0=\"urn:e\"><b>t</b></ns0:a>"
        );
        assert_eq!(xml(json!({"a#": "t"})), "<a>t</a>");
        assert_eq!(
            xml(json!({"#urn": "t"})),
            "<ns0: xmlns:ns0=\"urn\">t</ns0:>"
        );
        // a child with the same namespace does not declare it again, a different one does
        assert_eq!(
            xml(json!({"a#urn:e": {"b#urn:e": "1", "c#urn:f": "2", "d": "3"}})),
            "<ns0:a xmlns:ns0=\"urn:e\"><ns0:b>1</ns0:b><ns0:c xmlns:ns0=\"urn:f\">2</ns0:c>\
             <d>3</d></ns0:a>"
        );
        // every namespaced attribute that is not bound yet declares its own prefix
        assert_eq!(
            xml(json!({"a": {"*attributes": {"x#urn:n": "1", "y#urn:n": "2", "z": "3"}}})),
            "<a xmlns:ns0=\"urn:n\" xmlns:ns1=\"urn:n\" ns0:x=\"1\" ns0:y=\"2\" z=\"3\"></a>"
        );
        assert_eq!(
            xml(json!({"a": {"*attributes": {"x#urn:n": "1", "y#urn:n": "1", "z#urn:m": "2"}}})),
            "<a xmlns:ns0=\"urn:n\" xmlns:ns1=\"urn:n\" xmlns:ns2=\"urn:m\" \
             ns0:x=\"1\" ns0:y=\"1\" ns2:z=\"2\"></a>"
        );
        // the element's own prefix is used by an attribute with the same namespace
        assert_eq!(
            xml(json!({"a#urn:e": {"*attributes": {"x#urn:e": "1", "y#urn:f": "2"}, "b": "t"}})),
            "<ns0:a xmlns:ns0=\"urn:e\" xmlns:ns1=\"urn:f\" ns0:x=\"1\" ns1:y=\"2\"><b>t</b></ns0:a>"
        );
        assert_eq!(
            xml(json!({"a#urn:e": {"*attributes": {"x#urn:n": "1"}, "b#urn:n": "t"}})),
            "<ns0:a xmlns:ns0=\"urn:e\" xmlns:ns1=\"urn:n\" ns1:x=\"1\"><ns1:b>t</ns1:b></ns0:a>"
        );
        // prefixes declared by attributes are in scope for the children, and shadowed below
        assert_eq!(
            xml(json!({"a": {"*attributes": {"x#urn:n": "1"}, "b#urn:n": "t", "c#urn:m": "u"}})),
            "<a xmlns:ns0=\"urn:n\" ns0:x=\"1\"><ns0:b>t</ns0:b>\
             <ns0:c xmlns:ns0=\"urn:m\">u</ns0:c></a>"
        );
        assert_eq!(
            xml(json!({"a": {"*attributes": {"x#urn:n": "1"},
                             "b": {"*attributes": {"y#urn:m": "2"}, "c#urn:n": "u", "d#urn:m": "v"}}})),
            "<a xmlns:ns0=\"urn:n\" ns0:x=\"1\"><b xmlns:ns0=\"urn:m\" ns0:y=\"2\">\
             <ns0:c xmlns:ns0=\"urn:n\">u</ns0:c><ns0:d>v</ns0:d></b></a>"
        );
    }

    #[test]
    fn limits() {
        let mut deep = json!("x");
        for _ in 0..(MAX_DEPTH + 10) {
            deep = json!({ "a": deep });
        }
        // serde_json builds this fine; the writer stops at its own limit
        let err = run("xmlDataToXMLString", json!({"xmlDataDocument": deep}))
            .unwrap_err()
            .to_string();
        assert!(err.contains("nested"), "{err}");
    }

    #[test]
    fn unsupported_services_are_refused() {
        for name in ["queryXMLNode", "getGroupObjects", "getGroupValues"] {
            let err = run(name, json!({})).unwrap_err().to_string();
            assert!(err.contains("is not supported"), "{err}");
        }
    }
}
