//! `pub.client.ldap:*` LDAP client services (bind, search, add, modify, delete, rename, compare).
//!
//! The connection lives in the host (`globalThis.__fslLdapRequest`, backed by `sync-bridge.cjs` and
//! `ldap-client.cjs`); the pipeline holds a handle `{"$type": "ldapHandle", "id": n}` in
//! `connectionHandle`. Each service connects (unless it gets a handle), runs one operation and then
//! closes the connection, unless `close` is `false`, as Integration Server does. The checks and the
//! messages follow what the real server answers (JNDI based); see `docs/supported-subset.md`.
//!
//! Host requests (JSON): `{op: "connect", url, principal, credentials, timeout}` answers
//! `{handle}`; `{op: "close", handle}`; every other `op` (`search`, `add`, `modify`, `delete`,
//! `rename`, `compare`) carries `handle` and its parameters. A failure is `{error: {message}}` with
//! the full message, class name included.

use serde_json::{json, Map, Value};

use crate::error::FlowError;
use crate::host;
use crate::services::{s, set, Res};
use crate::textutil::{base64_decode, base64_encode, bytes_to_value, value_to_bytes};
use crate::value::to_text;

const HANDLE_TYPE: &str = "ldapHandle";
const NO_VALUES_CAST: &str = "java.lang.String incompatible with [Ljava.lang.Object;";

/// Dispatches an LDAP service call.
pub fn call(name: &str, p: &mut Value) -> Res {
    match name.strip_prefix("pub.client.ldap:") {
        Some(op @ ("bind" | "add" | "compare" | "delete" | "modify" | "rename" | "search")) => {
            run(op, p)
        }
        _ => Err(FlowError::service(format!("unknown LDAP service {name}"))),
    }
}

fn host_call(req: &Value) -> Result<Value, FlowError> {
    let resp_str = host::ldap_request(&req.to_string())
        .map_err(|e| FlowError::service(format!("LDAP host error: {e}")))?;
    let resp: Value = serde_json::from_str(&resp_str)
        .map_err(|e| FlowError::service(format!("invalid JSON from LDAP host: {e}")))?;
    if let Some(err) = resp.get("error") {
        let msg = err
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("LDAP operation failed");
        return Err(FlowError::service(msg.to_string()));
    }
    Ok(resp)
}

fn missing(name: &str) -> FlowError {
    FlowError::service(format!("[ISS.0086.9212] {name} is a required input"))
}

/// A required input as text; a missing or null input is an error, an empty string is a value.
fn required(p: &Value, name: &str) -> Result<String, FlowError> {
    match p.get(name) {
        Some(v) if !v.is_null() => Ok(to_text(v)),
        _ => Err(missing(name)),
    }
}

fn java_class_of(v: &Value) -> &'static str {
    match v {
        Value::Object(_) => "com.wm.data.ISMemDataImpl",
        Value::Array(_) => "[Ljava.lang.String;",
        _ => "java.lang.String",
    }
}

/// The connection handle given as input, if any.
fn input_handle(p: &Value) -> Result<Option<u64>, FlowError> {
    match p.get("connectionHandle") {
        None | Some(Value::Null) => Ok(None),
        Some(v) => {
            let ty = v.get("$type").and_then(Value::as_str);
            match (ty, v.get("id").and_then(Value::as_u64)) {
                (Some(HANDLE_TYPE), Some(id)) => Ok(Some(id)),
                _ => Err(FlowError::service(format!(
                    "{} incompatible with pub.client.ldap$Handle",
                    java_class_of(v)
                ))),
            }
        }
    }
}

fn connect(p: &Value) -> Result<u64, FlowError> {
    let url = required(p, "url")?;
    if url.is_empty() {
        return Err(FlowError::service(
            "javax.naming.ConfigurationException: java.naming.provider.url property does not contain a URL",
        ));
    }
    let principal = s(p, "principal");
    let has_credentials = p.get("credentials").is_some_and(|v| !v.is_null());
    if !principal.is_empty() && !has_credentials {
        return Err(FlowError::service(
            "[ISS.0086.9211] No LDAP credentials provided",
        ));
    }
    let resp = host_call(&json!({
        "op": "connect",
        "url": url,
        "principal": principal,
        "credentials": s(p, "credentials"),
        "timeout": s(p, "timeout"),
    }))?;
    resp.get("handle")
        .and_then(Value::as_u64)
        .ok_or_else(|| FlowError::service("LDAP host did not return a connection handle"))
}

fn run(op: &str, p: &mut Value) -> Res {
    let given = input_handle(p)?;
    let handle = match given {
        Some(h) => h,
        None => connect(p)?,
    };
    let result = operate(op, p, handle);

    let close = s(p, "close");
    // Open afterwards when the caller asked for it, or when it is the caller's own connection and
    // the operation failed.
    let leave_open = if result.is_ok() {
        close.trim().eq_ignore_ascii_case("false")
    } else {
        given.is_some()
    };
    if !leave_open {
        // Best effort: a failed close must not hide the result of the operation.
        let _ = host_call(&json!({"op": "close", "handle": handle}));
    }
    result?;
    if p.get("close").is_some_and(|v| !v.is_null())
        && matches!(close.to_ascii_lowercase().as_str(), "" | "true" | "false")
    {
        set(
            p,
            "connectionHandle",
            json!({"$type": HANDLE_TYPE, "id": handle}),
        )?;
    }
    Ok(())
}

fn operate(op: &str, p: &mut Value, handle: u64) -> Res {
    match op {
        "bind" => Ok(()),
        "search" => search(p, handle),
        "add" => {
            let dn = required(p, "dn")?;
            let attrs = add_attrs(p, &dn)?;
            host_call(&json!({"op": "add", "handle": handle, "dn": dn, "attrs": attrs})).map(drop)
        }
        "modify" => {
            let dn = required(p, "dn")?;
            let attrs = required_list(p, "attrs")?;
            let mods = modifications(&attrs)?;
            host_call(&json!({"op": "modify", "handle": handle, "dn": dn, "attrs": mods})).map(drop)
        }
        "delete" => {
            let dn = required(p, "dn")?;
            host_call(&json!({"op": "delete", "handle": handle, "dn": dn})).map(drop)
        }
        "rename" => {
            let dn = required(p, "dn")?;
            let new_dn = required(p, "newDn")?;
            host_call(&json!({"op": "rename", "handle": handle, "dn": dn, "newDn": new_dn}))
                .map(drop)
        }
        _ => {
            let dn = required(p, "dn")?;
            let name = required(p, "attrName")?;
            let value = required(p, "attrValue")?;
            let resp = host_call(&json!({
                "op": "compare", "handle": handle, "dn": dn, "attrName": name, "attrValue": value
            }))?;
            let r = resp
                .get("result")
                .and_then(Value::as_str)
                .unwrap_or("false");
            set(p, "result", Value::String(r.to_string()))
        }
    }
}

fn required_list(p: &Value, name: &str) -> Result<Vec<Value>, FlowError> {
    match p.get(name) {
        Some(Value::Array(a)) => Ok(a.clone()),
        Some(v) if !v.is_null() => Err(FlowError::service(format!(
            "{} incompatible with [Lcom.wm.data.IData;",
            java_class_of(v)
        ))),
        _ => Err(missing(name)),
    }
}

/// The `values` of an attribute entry as text.
fn entry_values(a: &Value) -> Result<Vec<Value>, FlowError> {
    match a.get("values") {
        None | Some(Value::Null) => Ok(Vec::new()),
        Some(Value::Array(v)) => Ok(v.iter().map(|x| Value::String(to_text(x))).collect()),
        Some(_) => Err(FlowError::service(NO_VALUES_CAST)),
    }
}

/// `attrs` of `add`: a list of `{name, values[]}`; `attrsData` (`{name: "value"}`) only when `attrs`
/// is absent.
fn add_attrs(p: &Value, dn: &str) -> Result<Vec<Value>, FlowError> {
    if let Some(Value::Array(list)) = p.get("attrs") {
        return list
            .iter()
            .map(|a| Ok(json!({"name": s(a, "name"), "values": entry_values(a)?})))
            .collect();
    }
    let Some(Value::Object(data)) = p.get("attrsData") else {
        return Ok(Vec::new());
    };
    data.iter()
        .map(|(name, v)| match v {
            Value::Array(_) | Value::Object(_) => Err(FlowError::service(format!(
                "javax.naming.directory.InvalidAttributeValueException: Malformed '{name}' attribute value; remaining name '{dn}'"
            ))),
            _ => Ok(json!({"name": name, "values": [to_text(v)]})),
        })
        .collect()
}

/// `attrs` of `modify`: `{name, values[], mod}` with `mod` one of `add`, `replace`, `remove`.
fn modifications(list: &[Value]) -> Result<Vec<Value>, FlowError> {
    list.iter()
        .map(|a| {
            let m = s(a, "mod");
            if !matches!(m.as_str(), "add" | "replace" | "remove") {
                return Err(FlowError::service("Invalid modification code -1"));
            }
            if a.get("name").is_none_or(Value::is_null) {
                return Err(FlowError::service(
                    "Cannot invoke \"javax.naming.directory.ModificationItem.getModificationOp()\" because \"mod\" is null",
                ));
            }
            Ok(json!({"name": s(a, "name"), "mod": m, "values": entry_values(a)?}))
        })
        .collect()
}

/// `countLimit` and `pageSize`: empty means 0; text that is not an integer is a
/// `NumberFormatException`.
fn int_input(p: &Value, name: &str) -> Result<i64, FlowError> {
    let t = s(p, name);
    let t = t.trim();
    if t.is_empty() {
        return Ok(0);
    }
    t.parse::<i64>()
        .map_err(|_| FlowError::service(format!("For input string: \"{t}\"")))
}

fn cookie_error() -> FlowError {
    FlowError::service("[ISS.0086.9633] Input ldapCookie must be a byte array")
}

fn search(p: &mut Value, handle: u64) -> Res {
    let dn = s(p, "dn");
    let scope = required(p, "scope")?;
    let filter = required(p, "filter")?;

    let attrs = match p.get("returnAttributes") {
        None | Some(Value::Null) => Value::Null,
        Some(Value::Array(a)) => {
            Value::Array(a.iter().map(|x| Value::String(to_text(x))).collect())
        }
        Some(v) => {
            return Err(FlowError::service(format!(
                "{} incompatible with [Ljava.lang.String;",
                java_class_of(v)
            )))
        }
    };
    let count = int_input(p, "countLimit")?;
    if count < 0 {
        return Err(FlowError::service(format!(
            "[ISS.0086.9177] Invalid input. '{count}' must be a positive integer"
        )));
    }
    let time_limit = s(p, "timeLimit").trim().parse::<i64>().unwrap_or(0).max(0);
    let page = int_input(p, "pageSize")?.max(0);
    let cookie = match p.get("ldapCookie") {
        None | Some(Value::Null) => Value::Null,
        Some(v @ Value::Array(_)) => match value_to_bytes(v) {
            Ok(b) => Value::String(base64_encode(&b, false)),
            Err(_) => return Err(cookie_error()),
        },
        Some(_) => return Err(cookie_error()),
    };

    let resp = host_call(&json!({
        "op": "search", "handle": handle, "dn": dn, "scope": scope, "filter": filter,
        "returnAttributes": attrs, "countLimit": count, "timeLimit": time_limit,
        "pageSize": page, "cookie": cookie,
    }))?;

    let mut results = Map::new();
    if let Some(Value::Object(entries)) = resp.get("results") {
        for (name, entry) in entries {
            let mut doc = Map::new();
            if let Value::Object(attrs) = entry {
                for (a, v) in attrs {
                    let v = match v.get("b64").and_then(Value::as_str) {
                        Some(b) => bytes_to_value(&base64_decode(b)),
                        None => v.clone(),
                    };
                    doc.insert(a.clone(), v);
                }
            }
            results.insert(name.clone(), Value::Object(doc));
        }
    }
    set(p, "results", Value::Object(results))?;
    if let Some(m) = resp.get("message") {
        set(p, "message", m.clone())?;
    }
    if resp.get("paged").and_then(Value::as_bool) == Some(true) {
        let c = match resp.get("cookie").and_then(Value::as_str) {
            Some(b) => bytes_to_value(&base64_decode(b)),
            None => Value::Null,
        };
        set(p, "ldapCookie", c)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::services::call as svc;
    use std::cell::RefCell;
    use std::rc::Rc;

    /// Installs a hook that records the requests and answers with `reply(request)`.
    fn with_hook(reply: impl Fn(&Value) -> Value + 'static) -> Rc<RefCell<Vec<Value>>> {
        let seen = Rc::new(RefCell::new(Vec::new()));
        let log = seen.clone();
        host::set_ldap_hook(Some(Box::new(move |req| {
            let v: Value = serde_json::from_str(req).unwrap();
            let out = reply(&v);
            log.borrow_mut().push(v);
            Ok(out.to_string())
        })));
        seen
    }

    fn run_svc(name: &str, input: Value) -> Result<Value, String> {
        let mut p = input;
        let mut logs = Vec::new();
        match svc(name, &mut p, None, &mut logs) {
            Some(Ok(())) => Ok(p),
            Some(Err(e)) => Err(e.to_string()),
            None => Err("not supported".to_string()),
        }
    }

    fn ok_host(req: &Value) -> Value {
        match req["op"].as_str().unwrap() {
            "connect" => json!({"handle": 7}),
            "compare" => json!({"result": "true"}),
            "search" => json!({
                "results": {"": {"ou": "people"}, "cn=a": {"cn": "a", "jpegPhoto": {"b64": "AQI="}}},
                "message": "Search partially failed!  Server side result limit exceeded - only 2 entries returned",
                "paged": true,
                "cookie": "AQ=="
            }),
            _ => json!({}),
        }
    }

    #[test]
    fn required_inputs_and_order() {
        let _seen = with_hook(ok_host);
        let e = run_svc("pub.client.ldap:bind", json!({})).unwrap_err();
        assert!(e.contains("[ISS.0086.9212] url is a required input"), "{e}");
        let e = run_svc("pub.client.ldap:bind", json!({"url": ""})).unwrap_err();
        assert!(e.contains("ConfigurationException"), "{e}");
        let e = run_svc(
            "pub.client.ldap:bind",
            json!({"url": "ldap://h", "principal": "cn=x"}),
        )
        .unwrap_err();
        assert!(
            e.contains("[ISS.0086.9211] No LDAP credentials provided"),
            "{e}"
        );
        let e = run_svc(
            "pub.client.ldap:search",
            json!({"url": "ldap://h", "filter": "x"}),
        )
        .unwrap_err();
        assert!(e.contains("scope is a required input"), "{e}");
        let e = run_svc("pub.client.ldap:delete", json!({"url": "ldap://h"})).unwrap_err();
        assert!(e.contains("dn is a required input"), "{e}");
        let e = run_svc("pub.client.ldap:delete", json!({"connectionHandle": "x"})).unwrap_err();
        assert!(
            e.contains("java.lang.String incompatible with pub.client.ldap$Handle"),
            "{e}"
        );
        host::set_ldap_hook(None);
    }

    #[test]
    fn handle_output_and_close_rules() {
        let seen = with_hook(ok_host);
        let p = run_svc(
            "pub.client.ldap:bind",
            json!({"url": "ldap://h", "close": "FALSE"}),
        )
        .unwrap();
        assert_eq!(
            p["connectionHandle"],
            json!({"$type": "ldapHandle", "id": 7})
        );
        assert_eq!(
            seen.borrow().len(),
            1,
            "close=false keeps the connection open"
        );
        let p = run_svc("pub.client.ldap:bind", json!({"url": "ldap://h"})).unwrap();
        assert!(p.get("connectionHandle").is_none());
        assert_eq!(seen.borrow().last().unwrap()["op"], "close");
        let p = run_svc(
            "pub.client.ldap:bind",
            json!({"url": "ldap://h", "close": "yes"}),
        )
        .unwrap();
        assert!(p.get("connectionHandle").is_none());
        // a handle from an earlier step is reused without connecting
        let before = seen.borrow().len();
        let p = run_svc(
            "pub.client.ldap:delete",
            json!({"connectionHandle": {"$type": "ldapHandle", "id": 7}, "dn": "cn=a", "close": "false"}),
        )
        .unwrap();
        assert_eq!(p["connectionHandle"]["id"], 7);
        assert_eq!(seen.borrow().len(), before + 1);
        assert_eq!(seen.borrow().last().unwrap()["op"], "delete");
        host::set_ldap_hook(None);
    }

    #[test]
    fn search_inputs_and_outputs() {
        let seen = with_hook(ok_host);
        let p = run_svc(
            "pub.client.ldap:search",
            json!({"url": "ldap://h", "dn": "ou=p", "scope": "onelevel", "filter": "(cn=*)",
                   "countLimit": "5", "pageSize": "2", "ldapCookie": [1, 2]}),
        )
        .unwrap();
        let req = seen
            .borrow()
            .iter()
            .find(|r| r["op"] == "search")
            .cloned()
            .unwrap();
        assert_eq!(req["countLimit"], 5);
        assert_eq!(req["pageSize"], 2);
        assert_eq!(req["cookie"], "AQI=");
        assert_eq!(p["results"]["cn=a"]["jpegPhoto"], json!([1, 2]));
        assert_eq!(p["ldapCookie"], json!([1]));
        assert!(p["message"]
            .as_str()
            .unwrap()
            .starts_with("Search partially failed!  "));

        for (input, expect) in [
            (json!({"countLimit": "abc"}), "For input string: \"abc\""),
            (
                json!({"countLimit": "-1"}),
                "[ISS.0086.9177] Invalid input. '-1' must be a positive integer",
            ),
            (json!({"pageSize": "x"}), "For input string: \"x\""),
            (
                json!({"ldapCookie": "x"}),
                "[ISS.0086.9633] Input ldapCookie must be a byte array",
            ),
            (
                json!({"returnAttributes": {"a": "b"}}),
                "com.wm.data.ISMemDataImpl incompatible with [Ljava.lang.String;",
            ),
        ] {
            let mut i = json!({"url": "ldap://h", "dn": "", "scope": "object", "filter": "(a=b)"});
            i.as_object_mut()
                .unwrap()
                .extend(input.as_object().unwrap().clone());
            let e = run_svc("pub.client.ldap:search", i).unwrap_err();
            assert!(e.contains(expect), "{e}");
        }
        host::set_ldap_hook(None);
    }

    #[test]
    fn add_modify_and_compare_shapes() {
        let seen = with_hook(ok_host);
        run_svc(
            "pub.client.ldap:add",
            json!({"url": "ldap://h", "dn": "cn=z", "attrsData": {"sn": "Z", "n": 5},
                   "attrs": [{"name": "cn", "values": ["z"]}]}),
        )
        .unwrap();
        run_svc(
            "pub.client.ldap:add",
            json!({"url": "ldap://h", "dn": "cn=z", "attrsData": {"sn": "Z", "n": 5}}),
        )
        .unwrap();
        let adds: Vec<_> = seen
            .borrow()
            .iter()
            .filter(|r| r["op"] == "add")
            .cloned()
            .collect();
        assert_eq!(adds[0]["attrs"], json!([{"name": "cn", "values": ["z"]}]));
        assert_eq!(
            adds[1]["attrs"],
            json!([{"name": "sn", "values": ["Z"]}, {"name": "n", "values": ["5"]}])
        );
        let e = run_svc(
            "pub.client.ldap:add",
            json!({"url": "ldap://h", "dn": "cn=z", "attrsData": {"sn": ["a"]}}),
        )
        .unwrap_err();
        assert!(
            e.contains("Malformed 'sn' attribute value; remaining name 'cn=z'"),
            "{e}"
        );

        let e = run_svc(
            "pub.client.ldap:modify",
            json!({"url": "ldap://h", "dn": "cn=z", "attrs": [{"name": "a"}]}),
        )
        .unwrap_err();
        assert!(e.ends_with("Invalid modification code -1"), "{e}");
        let e = run_svc(
            "pub.client.ldap:modify",
            json!({"url": "ldap://h", "dn": "cn=z"}),
        )
        .unwrap_err();
        assert!(e.contains("attrs is a required input"), "{e}");
        run_svc(
            "pub.client.ldap:modify",
            json!({"url": "ldap://h", "dn": "cn=z", "attrs": [{"name": "a", "mod": "remove"}]}),
        )
        .unwrap();

        let p = run_svc(
            "pub.client.ldap:compare",
            json!({"url": "ldap://h", "dn": "cn=z", "attrName": "sn", "attrValue": "Z"}),
        )
        .unwrap();
        assert_eq!(p["result"], "true");
        host::set_ldap_hook(None);
    }

    #[test]
    fn failure_closes_connection_it_opened() {
        let seen = with_hook(|req| match req["op"].as_str().unwrap() {
            "connect" => json!({"handle": 3}),
            "delete" => json!({"error": {"message": "javax.naming.NameNotFoundException: boom"}}),
            _ => json!({}),
        });
        let e = run_svc(
            "pub.client.ldap:delete",
            json!({"url": "ldap://h", "dn": "cn=a", "close": "false"}),
        )
        .unwrap_err();
        assert!(
            e.contains("javax.naming.NameNotFoundException: boom"),
            "{e}"
        );
        assert_eq!(seen.borrow().last().unwrap()["op"], "close");
        host::set_ldap_hook(None);
    }

    #[test]
    fn no_host_is_a_service_error() {
        host::set_ldap_hook(None);
        let e = run_svc("pub.client.ldap:bind", json!({"url": "ldap://h"})).unwrap_err();
        assert!(e.contains("this host has no LDAP client"), "{e}");
    }
}
