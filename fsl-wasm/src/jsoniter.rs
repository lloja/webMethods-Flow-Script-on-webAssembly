//! `pub.json:getArrayIterator`, `getNextBatch` and `closeArrayIterator`.
//!
//! On Integration Server the iterator is a Java object that `getNextBatch` advances in place,
//! so every variable that holds it sees the new position. A JSON value cannot do that, so the
//! pipeline holds a small handle `{"$type": "jsonArrayIterator", "id": n}` and the arrays and the
//! position live in a registry here. The registry is cleared at the start of every run.
//!
//! The behaviour follows the IBM documentation (12.1): the array paths select the arrays to
//! read; a batch never spans two arrays; `hasNext` tells whether any element is left.
//!
//! Checked against a real server (4 Dec 2026): `arrayPath` is `""` for a root array; the
//! unused one of `documents` and `values` is left out; a batch that mixes objects with other
//! values holds both lists, the objects in `documents` and the rest in `values`, each in array
//! order. A path that is missing or is not an array is skipped; when no path is left the
//! `batch` is `{arrayPath: "", documents: null, values: null}` with `hasNext` `"false"` and
//! counters `"0"`. An empty array is not skipped: it gives a batch of its own with
//! `documents` and `values` null, `iteration` counted, and `hasNext` `"true"` while a later
//! array is left (even an empty one). Without `arrayPaths` the root must be an array
//! (`[ISC.0076.9025] JSON input stream does not start with "[" character.`). A repeated path is
//! an error. `batchSize` null, empty, not an integer and not positive each have their own error.
//!
//! A call after the last element (server output, `testJSONServicesTwice`): the same empty
//! `batch`, `hasNext` `"false"`, `numberOfElementsInBatch` `"0"`, and `iteration` and
//! `totalElementsParsed` keep the values of the last real batch.
//!
//! Assumptions that no server output has confirmed yet:
//! - A path is a JSON Pointer (`/topping/0/toppingA`); `~1` and `~0` are unescaped.
//! - A second call after the end leaves `iteration` unchanged again.

use std::cell::RefCell;
use std::collections::HashMap;

use serde_json::{json, Map, Value};

use crate::error::FlowError;
use crate::services::{list, s, set, stream_text, Res};
use crate::value::to_text;

const HANDLE_TYPE: &str = "jsonArrayIterator";

/// Most iterators that can be open at the same time in one run.
const MAX_OPEN: usize = 1024;

struct Iter {
    /// The arrays to read, in `arrayPaths` order, as (path, elements).
    arrays: Vec<(String, Vec<Value>)>,
    /// The array the next batch comes from; `arrays.len()` once all have been read.
    array: usize,
    pos: usize,
    iteration: u64,
    total: u64,
}

/// A `batch` with no elements: `documents` and `values` are null, as on the server.
fn empty_batch(path: &str) -> Value {
    json!({ "arrayPath": path, "documents": null, "values": null })
}

thread_local! {
    static OPEN: RefCell<HashMap<u64, Iter>> = RefCell::new(HashMap::new());
    /// Never reset, so a handle from an earlier run cannot match a newer iterator.
    static NEXT_ID: RefCell<u64> = const { RefCell::new(1) };
}

/// Forgets every iterator. Called at the start of a run.
pub fn reset() {
    OPEN.with(|o| o.borrow_mut().clear());
}

fn handle_id(p: &Value) -> Result<u64, FlowError> {
    p.get("iterator")
        .and_then(Value::as_object)
        .filter(|o| o.get("$type").and_then(Value::as_str) == Some(HANDLE_TYPE))
        .and_then(|o| o.get("id"))
        .and_then(Value::as_u64)
        .ok_or_else(|| FlowError::service("iterator is missing or is not an array iterator"))
}

/// The value a JSON Pointer points to.
fn resolve<'a>(root: &'a Value, path: &str) -> Option<&'a Value> {
    if path.is_empty() {
        return Some(root);
    }
    let mut cur = root;
    for seg in path.strip_prefix('/')?.split('/') {
        let seg = seg.replace("~1", "/").replace("~0", "~");
        cur = match cur {
            Value::Object(o) => o.get(&seg)?,
            Value::Array(a) => a.get(seg.parse::<usize>().ok()?)?,
            _ => return None,
        };
    }
    Some(cur)
}

pub fn get_array_iterator(p: &mut Value) -> Res {
    let parse = |text: &str| {
        serde_json::from_str(text)
            .map_err(|e| FlowError::service(format!("Invalid JSON stream: {e}")))
    };
    let root: Value = match stream_text(p.get("jsonStream"))? {
        Some(text) => parse(&text)?,
        None => match p.get("jsonStream") {
            Some(v @ (Value::Object(_) | Value::Array(_))) => v.clone(),
            _ => parse(&s(p, "jsonStream"))?,
        },
    };
    let mut paths: Vec<String> = Vec::new();
    for v in list(p, "arrayPaths") {
        let path = if v.is_null() {
            String::new()
        } else {
            to_text(&v)
        };
        if path.is_empty() {
            return Err(FlowError::service(
                "Input parameter \"arrayPaths\" contains an invalid path. An array path cannot be null or empty.",
            ));
        }
        if paths.contains(&path) {
            return Err(FlowError::service(format!(
                "[ISS.0086.9424] Duplicate array path \"{path}\" found in the \"arrayPaths\" input parameter."
            )));
        }
        paths.push(path);
    }
    if paths.is_empty() {
        if !root.is_array() {
            return Err(FlowError::service(
                "[ISC.0076.9025] JSON input stream does not start with \"[\" character.",
            ));
        }
        paths.push(String::new());
    }
    let arrays = paths
        .into_iter()
        .filter_map(|path| match resolve(&root, &path) {
            Some(Value::Array(a)) => Some((path, a.clone())),
            _ => None,
        })
        .collect();

    let id = NEXT_ID.with(|n| {
        let mut n = n.borrow_mut();
        let id = *n;
        *n += 1;
        id
    });
    OPEN.with(|o| {
        let mut open = o.borrow_mut();
        if open.len() >= MAX_OPEN {
            return Err(FlowError::service(format!(
                "more than {MAX_OPEN} array iterators are open; close them with pub.json:closeArrayIterator"
            )));
        }
        open.insert(
            id,
            Iter {
                arrays,
                array: 0,
                pos: 0,
                iteration: 0,
                total: 0,
            },
        );
        Ok(())
    })?;
    set(p, "iterator", json!({ "$type": HANDLE_TYPE, "id": id }))
}

/// The `batchSize` input, with the server's error for each way it can be wrong.
fn batch_size(p: &Value) -> Result<usize, FlowError> {
    let text = match p.get("batchSize") {
        None | Some(Value::Null) => {
            return Err(FlowError::service(
                "[ISS.0148.9001] batchSize cannot be null.",
            ))
        }
        Some(v) => to_text(v),
    };
    let text = text.trim();
    if text.is_empty() {
        return Err(FlowError::service(
            "[ISS.0148.9002] batchSize cannot be empty.",
        ));
    }
    match text.parse::<i64>() {
        Ok(n) if n > 0 => Ok(n as usize),
        Ok(_) => Err(FlowError::service(
            "[ISS.0148.9019] Specify a valid non-zero positive integer value for \"batchSize\".",
        )),
        Err(_) => Err(FlowError::service(
            "[ISS.0148.9008] A valid integer value must be specified for \"batchSize\".",
        )),
    }
}

pub fn get_next_batch(p: &mut Value) -> Res {
    let id = handle_id(p)?;
    let batch_size = batch_size(p)?;

    let (batch, status) = OPEN.with(|o| {
        let mut open = o.borrow_mut();
        let it = open
            .get_mut(&id)
            .ok_or_else(|| FlowError::service("the iterator is closed or does not exist"))?;
        if it.array >= it.arrays.len() {
            let status = json!({
                "hasNext": "false",
                "iteration": it.iteration.to_string(),
                "numberOfElementsInBatch": "0",
                "totalElementsParsed": it.total.to_string(),
            });
            return Ok((empty_batch(""), status));
        }
        let (path, elements) = &it.arrays[it.array];
        let end = elements.len().min(it.pos + batch_size);
        let items = &elements[it.pos..end];
        let (documents, values): (Vec<Value>, Vec<Value>) =
            items.iter().cloned().partition(Value::is_object);
        let batch = if items.is_empty() {
            empty_batch(path)
        } else {
            let mut batch = Map::new();
            batch.insert("arrayPath".into(), Value::String(path.clone()));
            if !documents.is_empty() {
                batch.insert("documents".into(), Value::Array(documents));
            }
            if !values.is_empty() {
                batch.insert("values".into(), Value::Array(values));
            }
            Value::Object(batch)
        };
        let taken = items.len() as u64;
        it.pos = end;
        if it.pos >= elements.len() {
            // this array is done: the next call starts the next one
            it.array += 1;
            it.pos = 0;
        }
        it.iteration += 1;
        it.total += taken;
        let status = json!({
            "hasNext": (it.array < it.arrays.len()).to_string(),
            "iteration": it.iteration.to_string(),
            "numberOfElementsInBatch": taken.to_string(),
            "totalElementsParsed": it.total.to_string(),
        });
        Ok::<_, FlowError>((batch, status))
    })?;
    set(p, "batch", batch)?;
    set(p, "iterationStatus", status)
}

pub fn close_array_iterator(p: &mut Value) -> Res {
    let id = handle_id(p)?;
    OPEN.with(|o| o.borrow_mut().remove(&id));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pipe(stream: &str, paths: Value) -> Value {
        json!({ "jsonStream": stream, "arrayPaths": paths })
    }

    fn next(p: &mut Value, size: u32) -> (Value, Value) {
        p["batchSize"] = json!(size.to_string());
        get_next_batch(p).unwrap();
        (p["batch"].clone(), p["iterationStatus"].clone())
    }

    #[test]
    fn follows_the_documented_example() {
        // arrays A (6 elements) and B (2), batch size 5
        let mut p = pipe(r#"{"A":[1,2,3,4,5,6],"B":[7,8]}"#, json!(["/A", "/B"]));
        get_array_iterator(&mut p).unwrap();

        let (b, st) = next(&mut p, 5);
        assert_eq!(b, json!({"arrayPath": "/A", "values": [1, 2, 3, 4, 5]}));
        assert_eq!(st["hasNext"], "true");
        assert_eq!(st["iteration"], "1");
        assert_eq!(st["numberOfElementsInBatch"], "5");
        assert_eq!(st["totalElementsParsed"], "5");

        let (b, st) = next(&mut p, 5);
        assert_eq!(b, json!({"arrayPath": "/A", "values": [6]}));
        assert_eq!(st["hasNext"], "true");
        assert_eq!(st["numberOfElementsInBatch"], "1");
        assert_eq!(st["totalElementsParsed"], "6");

        let (b, st) = next(&mut p, 5);
        assert_eq!(b, json!({"arrayPath": "/B", "values": [7, 8]}));
        assert_eq!(st["hasNext"], "false");
        assert_eq!(st["iteration"], "3");
        assert_eq!(st["totalElementsParsed"], "8");

        // after the end: no batch, hasNext false, nothing in the batch, the totals stay
        let (b, st) = next(&mut p, 5);
        assert_eq!(b, empty_batch(""));
        assert_eq!(st["hasNext"], "false");
        assert_eq!(st["iteration"], "3");
        assert_eq!(st["numberOfElementsInBatch"], "0");
        assert_eq!(st["totalElementsParsed"], "8");
    }

    #[test]
    fn objects_go_to_documents_and_the_root_array_needs_no_path() {
        let mut p = pipe(r#"[{"a":1},{"a":2}]"#, Value::Null);
        get_array_iterator(&mut p).unwrap();
        let (b, st) = next(&mut p, 10);
        assert_eq!(
            b,
            json!({"arrayPath": "", "documents": [{"a": 1}, {"a": 2}]})
        );
        assert_eq!(st["hasNext"], "false");
    }

    #[test]
    fn nested_paths_and_invalid_paths() {
        let stream = r#"{"topping":[{"toppingA":[{"toppingA1":[1,2]}]}],"x":"no array"}"#;
        let mut p = pipe(
            stream,
            json!(["/missing", "/x", "/topping/0/toppingA/0/toppingA1"]),
        );
        get_array_iterator(&mut p).unwrap();
        let (b, _) = next(&mut p, 1);
        assert_eq!(
            b,
            json!({"arrayPath": "/topping/0/toppingA/0/toppingA1", "values": [1]})
        );
        // every path invalid: nothing to read
        let mut p = pipe(stream, json!(["/missing"]));
        get_array_iterator(&mut p).unwrap();
        let (b, st) = next(&mut p, 1);
        assert_eq!(b, empty_batch(""));
        assert_eq!(st["hasNext"], "false");
        assert_eq!(st["iteration"], "0");
    }

    #[test]
    fn an_empty_array_gives_an_empty_batch_of_its_own() {
        // server output: `{"a":[],"b":[7]}` with /a, /b gives /a empty with hasNext true
        let mut p = pipe(r#"{"a":[],"b":[7]}"#, json!(["/a", "/b"]));
        get_array_iterator(&mut p).unwrap();
        let (b, st) = next(&mut p, 5);
        assert_eq!(b, empty_batch("/a"));
        assert_eq!(st["hasNext"], "true");
        assert_eq!(st["iteration"], "1");
        assert_eq!(st["numberOfElementsInBatch"], "0");
        let (b, st) = next(&mut p, 5);
        assert_eq!(b, json!({"arrayPath": "/b", "values": [7]}));
        assert_eq!(st["hasNext"], "false");
        assert_eq!(st["iteration"], "2");

        // an empty array after the last element still counts as "more to come"
        let mut p = pipe(r#"{"b":[7],"a":[]}"#, json!(["/b", "/a"]));
        get_array_iterator(&mut p).unwrap();
        let (_, st) = next(&mut p, 5);
        assert_eq!(st["hasNext"], "true");

        // a root array that is empty: one empty batch
        let mut p = pipe("[]", Value::Null);
        get_array_iterator(&mut p).unwrap();
        let (b, st) = next(&mut p, 5);
        assert_eq!(b, empty_batch(""));
        assert_eq!(st["hasNext"], "false");
        assert_eq!(st["iteration"], "1");
    }

    #[test]
    fn a_root_that_is_not_an_array_needs_array_paths() {
        let mut p = pipe(r#"{"a":[1]}"#, Value::Null);
        let err = get_array_iterator(&mut p).unwrap_err();
        assert!(err.to_string().contains("ISC.0076.9025"), "{err}");
        let mut p = pipe("5", Value::Null);
        assert!(get_array_iterator(&mut p).is_err());
        // with paths, a root array and a path that does not exist: nothing to read, no error
        let mut p = pipe("[1,2]", json!(["/a"]));
        get_array_iterator(&mut p).unwrap();
        let (b, st) = next(&mut p, 5);
        assert_eq!(b, empty_batch(""));
        assert_eq!(st["hasNext"], "false");
    }

    #[test]
    fn a_batch_that_ends_an_array_exactly_has_no_more_when_it_is_the_last() {
        let mut p = pipe("[1,2]", Value::Null);
        get_array_iterator(&mut p).unwrap();
        let (_, st) = next(&mut p, 2);
        assert_eq!(st["hasNext"], "false");
        let mut p = pipe(r#"{"a":[1],"b":[2]}"#, json!(["/a", "/b"]));
        get_array_iterator(&mut p).unwrap();
        let (_, st) = next(&mut p, 1);
        assert_eq!(st["hasNext"], "true");
    }

    #[test]
    fn a_copy_of_the_handle_sees_the_same_position() {
        let mut p = pipe(r#"[1,2,3]"#, Value::Null);
        get_array_iterator(&mut p).unwrap();
        let copy = p["iterator"].clone();
        next(&mut p, 2);
        let mut q = json!({"iterator": copy, "batchSize": "2"});
        get_next_batch(&mut q).unwrap();
        assert_eq!(q["batch"]["values"], json!([3]));
    }

    #[test]
    fn a_mixed_array_fills_both_lists() {
        // output of a real server for `[1, {"b": 2}]`: the object in documents, the 1 in values
        let mut p = pipe(r#"[1,{"b":2},3]"#, Value::Null);
        get_array_iterator(&mut p).unwrap();
        let (b, st) = next(&mut p, 5);
        assert_eq!(
            b,
            json!({"arrayPath": "", "documents": [{"b": 2}], "values": [1, 3]})
        );
        assert_eq!(st["numberOfElementsInBatch"], "3");
    }

    #[test]
    fn errors() {
        let mut p = pipe("{", Value::Null);
        assert!(get_array_iterator(&mut p).is_err());
        let mut p = pipe("[1]", json!(["/a", ""]));
        let err = get_array_iterator(&mut p).unwrap_err();
        assert!(err.to_string().contains("cannot be null or empty"), "{err}");
        let mut p = pipe(r#"{"a":[1]}"#, json!(["/a", "/a"]));
        let err = get_array_iterator(&mut p).unwrap_err();
        assert!(err.to_string().contains("ISS.0086.9424"), "{err}");
        let mut p = pipe("[1]", Value::Null);
        get_array_iterator(&mut p).unwrap();
        for (bad, code) in [
            ("0", "9019"),
            ("-1", "9019"),
            ("x", "9008"),
            ("1.5", "9008"),
            ("", "9002"),
        ] {
            p["batchSize"] = json!(bad);
            let err = get_next_batch(&mut p).unwrap_err();
            assert!(err.to_string().contains(code), "{bad}: {err}");
        }
        p.as_object_mut().unwrap().remove("batchSize");
        let err = get_next_batch(&mut p).unwrap_err();
        assert!(err.to_string().contains("9001"), "{err}");
        // closed iterator, and a value that is not a handle
        p["batchSize"] = json!("1");
        close_array_iterator(&mut p).unwrap();
        assert!(get_next_batch(&mut p).is_err());
        assert!(close_array_iterator(&mut json!({"iterator": "x"})).is_err());
    }

    #[test]
    fn reset_forgets_iterators() {
        let mut p = pipe("[1]", Value::Null);
        get_array_iterator(&mut p).unwrap();
        reset();
        p["batchSize"] = json!("1");
        assert!(get_next_batch(&mut p).is_err());
    }
}
