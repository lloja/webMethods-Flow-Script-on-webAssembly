//! Reading and writing values in the pipeline, which is a JSON object.

use serde_json::{Map, Value};

use crate::error::FlowError;
use crate::value::{as_number, to_text};

/// A resolved path: field names, each with an optional array index.
pub type Segs = Vec<(String, Option<usize>)>;

pub fn get_at<'a>(root: &'a Value, segs: &[(String, Option<usize>)]) -> Option<&'a Value> {
    let mut cur = root;
    for (name, idx) in segs {
        cur = cur.as_object()?.get(name)?;
        if let Some(i) = idx {
            cur = cur.as_array()?.get(*i)?;
        }
    }
    Some(cur)
}

/// Writes `val` at `segs`, creating objects and arrays on the way.
pub fn set_at(
    root: &mut Value,
    segs: &[(String, Option<usize>)],
    val: Value,
) -> Result<(), FlowError> {
    let Some(((name, idx), rest)) = segs.split_first() else {
        *root = val;
        return Ok(());
    };
    if root.is_null() {
        *root = Value::Object(Map::new());
    }
    let Some(obj) = root.as_object_mut() else {
        return Err(FlowError::flow(format!(
            "cannot set '{name}': the parent is not a document"
        )));
    };
    let slot = obj.entry(name.clone()).or_insert(Value::Null);
    match idx {
        None => set_at(slot, rest, val),
        Some(i) => {
            if slot.is_null() {
                *slot = Value::Array(Vec::new());
            }
            let Some(arr) = slot.as_array_mut() else {
                return Err(FlowError::flow(format!(
                    "cannot index '{name}': it is not a list"
                )));
            };
            while arr.len() <= *i {
                arr.push(Value::Null);
            }
            set_at(&mut arr[*i], rest, val)
        }
    }
}

/// Removes the value at `segs`. Missing paths are ignored.
pub fn remove_at(root: &mut Value, segs: &[(String, Option<usize>)]) {
    let Some(((name, idx), rest)) = segs.split_first() else {
        return;
    };
    let Some(obj) = root.as_object_mut() else {
        return;
    };
    if rest.is_empty() {
        match idx {
            None => {
                obj.shift_remove(name);
            }
            Some(i) => {
                if let Some(arr) = obj.get_mut(name).and_then(Value::as_array_mut) {
                    if *i < arr.len() {
                        arr.remove(*i);
                    }
                }
            }
        }
        return;
    }
    let Some(child) = obj.get_mut(name) else {
        return;
    };
    match idx {
        None => remove_at(child, rest),
        Some(i) => {
            if let Some(el) = child.as_array_mut().and_then(|a| a.get_mut(*i)) {
                remove_at(el, rest);
            }
        }
    }
}

/// Parses `"/order/items[2]/name"` (or without the leading slash) into segments.
pub fn path_from_str(s: &str) -> Segs {
    segs_with(s, None)
}

/// Like [`path_from_str`], and when `root` is given an index may name a variable, as in
/// `list[$iterationCount]`.
fn segs_with(s: &str, root: Option<&Value>) -> Segs {
    s.trim()
        .trim_matches('%')
        .trim_start_matches('/')
        .split('/')
        .filter(|part| !part.is_empty())
        .map(|part| match part.split_once('[') {
            Some((name, rest)) => {
                let text = rest.trim_end_matches(']').trim();
                let idx = text.parse::<usize>().ok().or_else(|| {
                    let value = get_at(root?, &path_from_str(text))?;
                    as_number(value).filter(|n| *n >= 0.0).map(|n| n as usize)
                });
                (name.to_string(), idx)
            }
            None => (part.to_string(), None),
        })
        .collect()
}

/// Replaces each `%path%` token with the text of the pipeline value. Tokens whose value is
/// missing are left as they are.
pub fn substitute(template: &str, root: &Value) -> String {
    let mut out = String::with_capacity(template.len());
    let mut rest = template;
    while let Some(start) = rest.find('%') {
        out.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        match after.find('%') {
            Some(end) => {
                let token = &after[..end];
                let segs = segs_with(token, Some(root));
                let found = if token.is_empty() || token.contains(char::is_whitespace) {
                    None
                } else {
                    get_at(root, &segs).filter(|v| !v.is_null())
                };
                match found {
                    Some(v) => out.push_str(&to_text(v)),
                    None => {
                        out.push('%');
                        out.push_str(token);
                        out.push('%');
                    }
                }
                rest = &after[end + 1..];
            }
            None => {
                out.push('%');
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn sets_nested_values_and_arrays() {
        let mut v = json!({});
        set_at(&mut v, &path_from_str("a/b[1]/c"), json!("x")).unwrap();
        assert_eq!(v, json!({"a": {"b": [null, {"c": "x"}]}}));
        assert_eq!(get_at(&v, &path_from_str("/a/b[1]/c")), Some(&json!("x")));
    }

    #[test]
    fn removes_values() {
        let mut v = json!({"a": 1, "b": {"c": 2}});
        remove_at(&mut v, &path_from_str("a"));
        remove_at(&mut v, &path_from_str("b/c"));
        remove_at(&mut v, &path_from_str("missing/deep"));
        assert_eq!(v, json!({"b": {}}));
    }

    #[test]
    fn substitutes_indexed_tokens() {
        let v = json!({"rows": ["a", "b", "c"], "$iterationCount": "1"});
        assert_eq!(substitute("row=%rows[$iterationCount]%", &v), "row=b");
        assert_eq!(substitute("row=%rows[2]%", &v), "row=c");
    }

    #[test]
    fn substitutes_tokens() {
        let v = json!({"name": "Ada", "n": {"x": 3}});
        assert_eq!(substitute("Hi %name%, x=%n/x%", &v), "Hi Ada, x=3");
        assert_eq!(substitute("100% sure %nope%", &v), "100% sure %nope%");
        assert_eq!(substitute("trailing %", &v), "trailing %");
    }
}
