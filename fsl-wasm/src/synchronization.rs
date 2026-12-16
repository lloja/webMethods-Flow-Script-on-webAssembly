//! In-memory cross-reference table and latches for `pub.synchronization.xref:*` and
//! `pub.synchronization.latch:*`.
//!
//! On Integration Server these live in a database table (`ATC_XREF`, a Derby table by default);
//! here they live for one run, like `pub.storage`. Checked on a real Integration Server 11.1
//! (2026-12-16, `/invoke/pub.synchronization.xref/<name>` and `.../latch/<name>`):
//! - Every input is a String; a number, boolean, document or list fails with
//!   `java.lang.ClassCastException: java.lang.Long incompatible with java.lang.String` (the class
//!   of the value). The services keep the inputs in the pipeline, so the output holds them too.
//! - A missing input fails with `[ISC.0084.9201] Required parameter <name> is null.`; an empty
//!   one with `[ISC.0084.9209] Required parameter <name> is empty.`. `objectId` is called `objId`
//!   in both messages. A text of blanks is not empty.
//! - The values are Derby `VARCHAR` columns: `appId` 30, `nativeId` 100, `canonicalKey` 100,
//!   `objectId` 30 UTF-16 units. A longer value fails (`insertXReference`, `createXReference`,
//!   `closeLatch` only; a lookup or delete just finds nothing) with `[ISC.0084.9205] Error
//!   Message: A truncation error was encountered trying to shrink VARCHAR '<value>' to length
//!   N.; Error Code: 30000; SQLState: 22001`. The value is cut to 60 units plus `&` when longer
//!   than 60. For the xref the columns are checked in the order `appId`, `objectId`,
//!   `nativeId`, `canonicalKey`.
//! - Derby compares `VARCHAR` with blank padding: `a` equals `a  `, and `a` sorts after `a\t`
//!   (the shorter text is padded with blanks), by UTF-16 units. This holds for every lookup.
//! - A cross-reference is unique by all four values (`PK_ATC_XREF`); the same one inserted twice
//!   fails with `[ISC.0084.9205] Error Message: The statement was aborted because it would have
//!   caused a duplicate key value in a unique or primary key constraint or unique index
//!   identified by 'PK_ATC_XREF' defined on 'ATC_XREF'.; Error Code: 30000; SQLState: 23505`.
//! - `createXReference` without a `canonicalKey` (or with an empty one) makes
//!   `<objectId>-<32 hex digits>` (a version 4 UUID without dashes), and a new one on each call.
//! - `getCanonicalKey` and `getNativeId` return the smallest match (the one that sorts first),
//!   cut with Java `String.trim()` (every char up to a blank, at both ends), or an empty text when
//!   nothing matches. `deleteXReference` removes every native ID of the key; `deleteByObjectId`
//!   everything of the object. Neither fails when nothing matches.
//! - Latches: `closeLatch` adds, `openLatch` removes, `isLatchClosed` returns the text `true` or
//!   `false` in `isLatchClosed`. Closing twice or opening a latch that is not closed is fine.
//!
//! Not checked: the order in which several bad inputs are reported beyond what the differential
//! runs covered, a list of numbers as input (refused), and surrogate pairs cut at the 60 units.

use std::cell::RefCell;
use std::cmp::Ordering;

use serde_json::Value;

use crate::error::FlowError;
use crate::host;
use crate::services::{out, set, Res};

const MAX_APP: usize = 30;
const MAX_NATIVE: usize = 100;
const MAX_KEY: usize = 100;
const MAX_OBJ: usize = 30;
/// Maximum number of cross-references (and of latches) held at once.
const MAX_ROWS: usize = 100_000;

#[derive(Clone)]
struct Row {
    app: String,
    native: String,
    key: String,
    obj: String,
}

#[derive(Default)]
struct State {
    rows: Vec<Row>,
    /// `(appId, canonicalKey, objectId)` of the closed latches.
    latches: Vec<(String, String, String)>,
}

thread_local! {
    static STATE: RefCell<State> = RefCell::new(State::default());
}

/// Clears the cross-references and latches.
pub fn reset_all() {
    STATE.with(|c| *c.borrow_mut() = State::default());
}

/// Derby text comparison: UTF-16 units, the shorter text padded with blanks.
fn cmp_padded(a: &str, b: &str) -> Ordering {
    let (mut x, mut y) = (a.encode_utf16(), b.encode_utf16());
    loop {
        match (x.next(), y.next()) {
            (None, None) => return Ordering::Equal,
            (u, v) => {
                let (u, v) = (u.unwrap_or(32), v.unwrap_or(32));
                if u != v {
                    return u.cmp(&v);
                }
            }
        }
    }
}

fn same(a: &str, b: &str) -> bool {
    cmp_padded(a, b) == Ordering::Equal
}

/// Java `String.trim()`: drops every char up to U+0020 at both ends.
fn java_trim(s: &str) -> &str {
    s.trim_matches(|c: char| c <= ' ')
}

fn java_class(v: &Value) -> Option<&'static str> {
    match v {
        Value::Number(n) if n.is_i64() || n.is_u64() => Some("java.lang.Long"),
        Value::Number(_) => Some("java.lang.Double"),
        Value::Bool(_) => Some("java.lang.Boolean"),
        Value::Object(_) => Some("com.wm.data.ISMemDataImpl"),
        Value::Array(a) if a.iter().all(Value::is_string) => Some("[Ljava.lang.String;"),
        _ => None,
    }
}

/// A String input; `None` when it is missing or null.
fn input(p: &Value, name: &str) -> Result<Option<String>, FlowError> {
    match p.get(name) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(t)) => Ok(Some(t.clone())),
        Some(v) => match java_class(v) {
            Some(class) => Err(FlowError::service(format!(
                "java.lang.ClassCastException: {class} incompatible with java.lang.String"
            ))),
            None => Err(FlowError::service(format!(
                "pub.synchronization: {name} as a list of other than text is not supported by this runtime"
            ))),
        },
    }
}

/// Reads the inputs one by one, as the server checks them: every one must be there and not empty.
fn required(p: &Value, names: &[&str]) -> Result<Vec<String>, FlowError> {
    let mut values = Vec::new();
    for name in names {
        let shown = if *name == "objectId" { "objId" } else { name };
        match input(p, name)? {
            None => {
                return Err(FlowError::service(format!(
                    "[ISC.0084.9201] Required parameter {shown} is null."
                )))
            }
            Some(t) if t.is_empty() => {
                return Err(FlowError::service(format!(
                    "[ISC.0084.9209] Required parameter {shown} is empty."
                )))
            }
            Some(t) => values.push(t),
        }
    }
    Ok(values)
}

fn truncation(value: &str, max: usize) -> FlowError {
    let units: Vec<u16> = value.encode_utf16().collect();
    let shown = if units.len() > 60 {
        format!("{}&", String::from_utf16_lossy(&units[..60]))
    } else {
        value.to_string()
    };
    FlowError::service(format!(
        "[ISC.0084.9205] Error Message: A truncation error was encountered trying to shrink VARCHAR '{shown}' to length {max}.; Error Code: 30000; SQLState: 22001"
    ))
}

/// Fails on the first value longer than its column.
fn fits(values: &[(&str, usize)]) -> Res {
    for (v, max) in values {
        if v.encode_utf16().count() > *max {
            return Err(truncation(v, *max));
        }
    }
    Ok(())
}

const DUPLICATE: &str = "[ISC.0084.9205] Error Message: The statement was aborted because it would have caused a duplicate key value in a unique or primary key constraint or unique index identified by 'PK_ATC_XREF' defined on 'ATC_XREF'.; Error Code: 30000; SQLState: 23505";

fn insert(row: Row) -> Res {
    fits(&[
        (&row.app, MAX_APP),
        (&row.obj, MAX_OBJ),
        (&row.native, MAX_NATIVE),
        (&row.key, MAX_KEY),
    ])?;
    STATE.with(|c| {
        let mut st = c.borrow_mut();
        let exists = st.rows.iter().any(|r| {
            same(&r.app, &row.app)
                && same(&r.native, &row.native)
                && same(&r.key, &row.key)
                && same(&r.obj, &row.obj)
        });
        if exists {
            return Err(FlowError::service(DUPLICATE));
        }
        if st.rows.len() >= MAX_ROWS {
            return Err(FlowError::service(format!(
                "maximum number of cross-references ({MAX_ROWS}) reached"
            )));
        }
        st.rows.push(row);
        Ok(())
    })
}

/// A new key: the object ID, a dash and a version 4 UUID without dashes.
fn generated_key(obj: &str) -> String {
    let mut b = host::random_bytes(16);
    b[6] = b[6] & 0x0f | 0x40;
    b[8] = b[8] & 0x3f | 0x80;
    let hex: String = b.iter().map(|x| format!("{x:02x}")).collect();
    format!("{obj}-{hex}")
}

/// Dispatches a `pub.synchronization.*` service call.
pub fn call(name: &str, p: &mut Value) -> Res {
    match name {
        "pub.synchronization.xref:createXReference" => {
            let v = required(p, &["appId", "nativeId", "objectId"])?;
            let key = match input(p, "canonicalKey")? {
                Some(k) if !k.is_empty() => k,
                _ => generated_key(&v[2]),
            };
            insert(Row {
                app: v[0].clone(),
                native: v[1].clone(),
                key: key.clone(),
                obj: v[2].clone(),
            })?;
            out(p, "canonicalKey", key)
        }
        "pub.synchronization.xref:insertXReference" => {
            let v = required(p, &["appId", "nativeId", "canonicalKey", "objectId"])?;
            insert(Row {
                app: v[0].clone(),
                native: v[1].clone(),
                key: v[2].clone(),
                obj: v[3].clone(),
            })
        }
        "pub.synchronization.xref:getCanonicalKey" => {
            let v = required(p, &["appId", "nativeId", "objectId"])?;
            let found = STATE.with(|c| {
                let st = c.borrow();
                st.rows
                    .iter()
                    .filter(|r| {
                        same(&r.app, &v[0]) && same(&r.native, &v[1]) && same(&r.obj, &v[2])
                    })
                    .min_by(|a, b| cmp_padded(&a.key, &b.key))
                    .map(|r| java_trim(&r.key).to_string())
            });
            out(p, "canonicalKey", found.unwrap_or_default())
        }
        "pub.synchronization.xref:getNativeId" => {
            let v = required(p, &["appId", "canonicalKey", "objectId"])?;
            let found = STATE.with(|c| {
                let st = c.borrow();
                st.rows
                    .iter()
                    .filter(|r| same(&r.app, &v[0]) && same(&r.key, &v[1]) && same(&r.obj, &v[2]))
                    .min_by(|a, b| cmp_padded(&a.native, &b.native))
                    .map(|r| java_trim(&r.native).to_string())
            });
            out(p, "nativeId", found.unwrap_or_default())
        }
        "pub.synchronization.xref:deleteXReference" => {
            let v = required(p, &["appId", "canonicalKey", "objectId"])?;
            STATE.with(|c| {
                c.borrow_mut().rows.retain(|r| {
                    !(same(&r.app, &v[0]) && same(&r.key, &v[1]) && same(&r.obj, &v[2]))
                });
            });
            Ok(())
        }
        "pub.synchronization.xref:deleteByObjectId" => {
            let v = required(p, &["objectId"])?;
            STATE.with(|c| c.borrow_mut().rows.retain(|r| !same(&r.obj, &v[0])));
            Ok(())
        }
        "pub.synchronization.latch:closeLatch" => {
            let v = required(p, &["appId", "canonicalKey", "objectId"])?;
            fits(&[(&v[0], MAX_APP), (&v[2], MAX_OBJ), (&v[1], MAX_KEY)])?;
            STATE.with(|c| {
                let mut st = c.borrow_mut();
                if st.latches.iter().any(|l| latch_is(l, &v)) {
                    return Ok(());
                }
                if st.latches.len() >= MAX_ROWS {
                    return Err(FlowError::service(format!(
                        "maximum number of latches ({MAX_ROWS}) reached"
                    )));
                }
                st.latches.push((v[0].clone(), v[1].clone(), v[2].clone()));
                Ok(())
            })
        }
        "pub.synchronization.latch:openLatch" => {
            let v = required(p, &["appId", "canonicalKey", "objectId"])?;
            STATE.with(|c| c.borrow_mut().latches.retain(|l| !latch_is(l, &v)));
            Ok(())
        }
        "pub.synchronization.latch:isLatchClosed" => {
            let v = required(p, &["appId", "canonicalKey", "objectId"])?;
            let closed = STATE.with(|c| c.borrow().latches.iter().any(|l| latch_is(l, &v)));
            set(p, "isLatchClosed", Value::String(closed.to_string()))
        }
        other => Err(FlowError::service(format!("{other} has no implementation"))),
    }
}

fn latch_is(l: &(String, String, String), v: &[String]) -> bool {
    same(&l.0, &v[0]) && same(&l.1, &v[1]) && same(&l.2, &v[2])
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn run(name: &str, input: Value) -> Result<Value, String> {
        let mut p = input;
        call(&format!("pub.synchronization.{name}"), &mut p)
            .map(|_| p)
            .map_err(|e| e.message)
    }

    fn err(name: &str, input: Value) -> String {
        run(name, input).unwrap_err()
    }

    #[test]
    fn padded_compare_follows_derby() {
        assert!(same("a", "a  "));
        assert_eq!(cmp_padded("a\t", "a"), Ordering::Less);
        assert_eq!(cmp_padded("B", "a"), Ordering::Less);
        assert_eq!(cmp_padded("10", "9"), Ordering::Less);
        assert_eq!(cmp_padded("a", "ab"), Ordering::Less);
        // UTF-16 order, not code point order: U+1F600 is D83D DE00, before U+FF5E
        assert_eq!(cmp_padded("\u{1F600}", "\u{FF5E}"), Ordering::Less);
        assert_eq!(java_trim(" \tx\u{a0} "), "x\u{a0}");
    }

    #[test]
    fn xref_round_trip() {
        reset_all();
        let o = "obj";
        let c = run(
            "xref:createXReference",
            json!({"appId":"A","nativeId":"n1","objectId":o}),
        )
        .unwrap();
        let key = c["canonicalKey"].as_str().unwrap().to_string();
        assert!(key.starts_with("obj-") && key.len() == 4 + 32);
        let g = run(
            "xref:getCanonicalKey",
            json!({"appId":"A","nativeId":"n1","objectId":o}),
        )
        .unwrap();
        assert_eq!(g["canonicalKey"], json!(key));
        // case matters
        let g = run(
            "xref:getCanonicalKey",
            json!({"appId":"a","nativeId":"n1","objectId":o}),
        )
        .unwrap();
        assert_eq!(g["canonicalKey"], json!(""));
        run(
            "xref:insertXReference",
            json!({"appId":"B","nativeId":"m1","canonicalKey":&key,"objectId":o}),
        )
        .unwrap();
        let n = run(
            "xref:getNativeId",
            json!({"appId":"B","canonicalKey":&key,"objectId":o}),
        )
        .unwrap();
        assert_eq!(n["nativeId"], json!("m1"));
        run(
            "xref:deleteXReference",
            json!({"appId":"B","canonicalKey":&key,"objectId":o}),
        )
        .unwrap();
        let n = run(
            "xref:getNativeId",
            json!({"appId":"B","canonicalKey":&key,"objectId":o}),
        )
        .unwrap();
        assert_eq!(n["nativeId"], json!(""));
        run("xref:deleteByObjectId", json!({"objectId":o})).unwrap();
        let g = run(
            "xref:getCanonicalKey",
            json!({"appId":"A","nativeId":"n1","objectId":o}),
        )
        .unwrap();
        assert_eq!(g["canonicalKey"], json!(""));
    }

    #[test]
    fn smallest_match_wins_and_results_are_trimmed() {
        reset_all();
        for k in ["z1", "a1", "m1"] {
            run(
                "xref:insertXReference",
                json!({"appId":"A","nativeId":"n","canonicalKey":k,"objectId":"o"}),
            )
            .unwrap();
        }
        let g = run(
            "xref:getCanonicalKey",
            json!({"appId":"A","nativeId":"n","objectId":"o"}),
        )
        .unwrap();
        assert_eq!(g["canonicalKey"], json!("a1"));
        run(
            "xref:insertXReference",
            json!({"appId":"T","nativeId":"n","canonicalKey":" x\t","objectId":"o"}),
        )
        .unwrap();
        let g = run(
            "xref:getCanonicalKey",
            json!({"appId":"T","nativeId":"n","objectId":"o"}),
        )
        .unwrap();
        assert_eq!(g["canonicalKey"], json!("x"));
        // trailing blanks do not count
        let g = run(
            "xref:getCanonicalKey",
            json!({"appId":"T  ","nativeId":"n","objectId":"o"}),
        )
        .unwrap();
        assert_eq!(g["canonicalKey"], json!("x"));
    }

    #[test]
    fn xref_errors() {
        reset_all();
        let row = json!({"appId":"D","nativeId":"d1","canonicalKey":"k","objectId":"o"});
        run("xref:insertXReference", row.clone()).unwrap();
        assert!(err("xref:insertXReference", row).contains("'PK_ATC_XREF' defined on 'ATC_XREF'."));
        assert_eq!(
            err(
                "xref:insertXReference",
                json!({"nativeId":"n","canonicalKey":"k","objectId":"o"})
            ),
            "[ISC.0084.9201] Required parameter appId is null."
        );
        assert_eq!(
            err(
                "xref:getCanonicalKey",
                json!({"appId":"A","nativeId":"n","objectId":""})
            ),
            "[ISC.0084.9209] Required parameter objId is empty."
        );
        assert_eq!(
            err("xref:deleteByObjectId", json!({})),
            "[ISC.0084.9201] Required parameter objId is null."
        );
        assert_eq!(
            err(
                "xref:getNativeId",
                json!({"appId":5,"canonicalKey":"k","objectId":"o"})
            ),
            "java.lang.ClassCastException: java.lang.Long incompatible with java.lang.String"
        );
        let long = "a".repeat(61);
        assert_eq!(
            err(
                "xref:insertXReference",
                json!({"appId":long,"nativeId":"n","canonicalKey":"k","objectId":"o"})
            ),
            format!(
                "[ISC.0084.9205] Error Message: A truncation error was encountered trying to shrink VARCHAR '{}&' to length 30.; Error Code: 30000; SQLState: 22001",
                "a".repeat(60)
            )
        );
        // a lookup with a long value finds nothing
        let g = run(
            "xref:getCanonicalKey",
            json!({"appId":"a".repeat(40),"nativeId":"n","objectId":"o"}),
        )
        .unwrap();
        assert_eq!(g["canonicalKey"], json!(""));
        // the object is checked before the native ID
        let e = err(
            "xref:insertXReference",
            json!({"appId":"A","nativeId":"b".repeat(200),"canonicalKey":"k","objectId":"d".repeat(40)}),
        );
        assert!(e.contains("to length 30."));
    }

    #[test]
    fn latches() {
        reset_all();
        let l = json!({"appId":"A","canonicalKey":"c","objectId":"o"});
        let is =
            |l: &Value| run("latch:isLatchClosed", l.clone()).unwrap()["isLatchClosed"].clone();
        assert_eq!(is(&l), json!("false"));
        run("latch:closeLatch", l.clone()).unwrap();
        run("latch:closeLatch", l.clone()).unwrap();
        assert_eq!(is(&l), json!("true"));
        assert_eq!(
            is(&json!({"appId":"A","canonicalKey":"c ","objectId":"o"})),
            json!("true")
        );
        assert_eq!(
            is(&json!({"appId":"B","canonicalKey":"c","objectId":"o"})),
            json!("false")
        );
        run("latch:openLatch", l.clone()).unwrap();
        run("latch:openLatch", l.clone()).unwrap();
        assert_eq!(is(&l), json!("false"));
        assert!(err(
            "latch:closeLatch",
            json!({"appId":"A","canonicalKey":"c","objectId":"o".repeat(31)})
        )
        .contains("to length 30."));
        // opening never checks the length
        run(
            "latch:openLatch",
            json!({"appId":"A","canonicalKey":"c","objectId":"o".repeat(31)}),
        )
        .unwrap();
    }
}
