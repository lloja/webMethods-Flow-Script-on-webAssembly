//! `pub.client:ftp` and `pub.client.ftp:*` FTP client services.
//!
//! State is maintained across flow steps by the host via `globalThis.__fslFtpRequest`
//! (backed by `sync-bridge.cjs` and `ftp-client.cjs`). This module only picks the input
//! fields of each service and copies the host's answer back; the host checks the parameters
//! in the order the Integration Server does (session key, session, then the others), because
//! a missing `content` is only noticed after `TYPE` was sent.

use serde_json::{json, Map, Value};

use crate::error::FlowError;
use crate::host;
use crate::services::{s, set, Res};
use crate::value::to_text;

/// Fields the host may return, copied to the pipeline when present. `content` is decoded separately.
const OUTPUTS: &[&str] = &[
    "sessionkey",
    "returncode",
    "returnmsg",
    "logmsg",
    "currentDir",
    "dirlist",
    "islargefile",
    "sessioninfo",
    "filenames",
];

/// Dispatches an FTP service call.
pub fn call(name: &str, p: &mut Value) -> Res {
    match name {
        "pub.client:ftp" => oneshot_ftp(p),
        "pub.client.ftp:login" => login(p),
        "pub.client.ftp:logout" => session_op(p, "logout", &[]),
        "pub.client.ftp:cd" => session_op(p, "cd", &["dirpath"]),
        "pub.client.ftp:cdls" => session_op(p, "cdls", &["dirpath", "filenamepattern"]),
        "pub.client.ftp:ls" => session_op(p, "ls", &["filenamepattern"]),
        "pub.client.ftp:dir" => session_op(p, "dir", &["filenamepattern"]),
        "pub.client.ftp:get" => session_op(p, "get", &["remotefile", "transfermode"]),
        "pub.client.ftp:put" => upload(p, "put", &["remotefile", "transfermode", "putunique"]),
        "pub.client.ftp:append" => upload(p, "append", &["remotefile", "transfermode"]),
        "pub.client.ftp:delete" => session_op(p, "delete", &["remotefile"]),
        "pub.client.ftp:mdelete" => session_op(p, "mdelete", &["filenamepattern"]),
        "pub.client.ftp:mget" => multi(
            p,
            "mget",
            &["localdir", "filenamepattern", "transfermode", "encoding"],
        ),
        "pub.client.ftp:mput" => multi(
            p,
            "mput",
            &["localdir", "filenamepattern", "transfermode", "putunique"],
        ),
        "pub.client.ftp:rename" => session_op(p, "rename", &["oldname", "newname"]),
        "pub.client.ftp:quote" => session_op(p, "quote", &["string"]),
        "pub.client.ftp:sessioninfo" => host_call(p, "sessioninfo", Map::new()),
        _ => Err(FlowError::service(format!("unknown FTP service {name}"))),
    }
}

/// Sends the request to the host and maps an error to `ftpCException` or `ServiceException`.
fn execute_host_ftp(req: &Value) -> Result<Value, FlowError> {
    let req_str = req.to_string();
    let resp_str = host::ftp_request(&req_str)
        .map_err(|e| FlowError::service(format!("FTP host error: {e}")))?;

    let resp: Value = serde_json::from_str(&resp_str)
        .map_err(|e| FlowError::service(format!("invalid JSON from FTP host: {e}")))?;

    if let Some(err) = resp.get("error") {
        let msg = err
            .get("message")
            .and_then(|m| m.as_str())
            .unwrap_or("FTP operation failed");
        let class = err.get("class").and_then(|c| c.as_str()).unwrap_or("");
        return Err(if class.ends_with("ftpCException") {
            FlowError::new("ftpCException", msg)
        } else {
            FlowError::service(msg)
        });
    }

    Ok(resp)
}

/// Copies the named input fields that are present into a request; `transfertype` keeps the
/// difference between absent (active) and empty (passive).
fn pick(p: &Value, fields: &[&str]) -> Map<String, Value> {
    let mut req = Map::new();
    for f in fields {
        match p.get(*f) {
            None | Some(Value::Null) => {}
            Some(v) => {
                req.insert((*f).to_string(), Value::String(to_text(v)));
            }
        }
    }
    req
}

/// Runs `op` on the host and copies the answer to the pipeline.
fn host_call(p: &mut Value, op: &str, mut req: Map<String, Value>) -> Res {
    req.insert("op".to_string(), json!(op));
    let resp = execute_host_ftp(&Value::Object(req))?;
    for name in OUTPUTS {
        if let Some(v) = resp.get(*name) {
            set(p, name, v.clone())?;
        }
    }
    if let Some(v) = resp.get("content").and_then(Value::as_str) {
        let bytes = crate::textutil::base64_decode(v);
        set(p, "content", crate::textutil::bytes_to_value(&bytes))?;
    }
    Ok(())
}

/// A service that needs a logged-in session.
fn session_op(p: &mut Value, op: &str, fields: &[&str]) -> Res {
    if s(p, "sessionkey").is_empty() {
        return Err(FlowError::service(
            "[ISS.0086.9193] FTP session key not specified",
        ));
    }
    let mut names = vec!["sessionkey"];
    names.extend_from_slice(fields);
    host_call(p, op, pick(p, &names))
}

/// `mget` and `mput`: the pattern and the local directory are checked before the session key.
fn multi(p: &mut Value, op: &str, fields: &[&str]) -> Res {
    for name in ["filenamepattern", "localdir"] {
        if s(p, name).is_empty() {
            return Err(FlowError::service(format!(
                "[ISS.0086.9196] Missing Parameter: {name}"
            )));
        }
    }
    session_op(p, op, fields)
}

/// `put` and `append`: the body is text, or bytes sent as base64.
fn upload(p: &mut Value, op: &str, fields: &[&str]) -> Res {
    if s(p, "sessionkey").is_empty() {
        return Err(FlowError::service(
            "[ISS.0086.9193] FTP session key not specified",
        ));
    }
    let mut names = vec!["sessionkey", "cleanlinefeeds"];
    names.extend_from_slice(fields);
    let mut req = pick(p, &names);
    add_content(p, &mut req)?;
    host_call(p, op, req)
}

/// Adds `content` and `isBase64` to a request when the pipeline has a body.
fn add_content(p: &Value, req: &mut Map<String, Value>) -> Res {
    match p.get("content") {
        None | Some(Value::Null) => {}
        Some(v @ Value::Array(_)) => {
            let bytes = crate::textutil::value_to_bytes(v)?;
            req.insert(
                "content".to_string(),
                Value::String(crate::textutil::base64_encode(&bytes, false)),
            );
            req.insert("isBase64".to_string(), json!(true));
        }
        Some(v) => {
            req.insert("content".to_string(), Value::String(to_text(v)));
        }
    }
    Ok(())
}

/// Checks `serverhost` and `username`, which `login` and the one-shot `ftp` both need.
fn check_login_fields(p: &Value) -> Res {
    if s(p, "serverhost").is_empty() {
        return Err(FlowError::service(
            "[ISS.0086.9190] Missing Parameter 'serverhost'",
        ));
    }
    if s(p, "username").is_empty() {
        return Err(FlowError::service(
            "[ISS.0086.9191] Missing Parameter 'username'",
        ));
    }
    Ok(())
}

const LOGIN_FIELDS: &[&str] = &[
    "serverhost",
    "serverport",
    "username",
    "password",
    "transfertype",
    "encoding",
    "account",
];

fn login(p: &mut Value) -> Res {
    check_login_fields(p)?;
    host_call(p, "login", pick(p, LOGIN_FIELDS))
}

fn oneshot_ftp(p: &mut Value) -> Res {
    check_login_fields(p)?;
    let mut names = LOGIN_FIELDS.to_vec();
    names.extend_from_slice(&[
        "command",
        "dirpath",
        "remotefile",
        "transfermode",
        "putunique",
        "cleanlinefeeds",
    ]);
    let mut req = pick(p, &names);
    add_content(p, &mut req)?;
    host_call(p, "ftp", req)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_serverhost_error() {
        let mut p = json!({ "username": "ftpuser" });
        let err = call("pub.client.ftp:login", &mut p).unwrap_err();
        assert!(err.to_string().contains("[ISS.0086.9190]"));
    }

    #[test]
    fn missing_username_error() {
        let mut p = json!({ "serverhost": "127.0.0.1" });
        let err = call("pub.client.ftp:login", &mut p).unwrap_err();
        assert!(err.to_string().contains("[ISS.0086.9191]"));
    }

    #[test]
    fn missing_sessionkey_error() {
        let mut p = json!({});
        let err = call("pub.client.ftp:logout", &mut p).unwrap_err();
        assert!(err.to_string().contains("[ISS.0086.9193]"));
    }

    #[test]
    fn mget_and_mput_check_pattern_then_directory_then_session() {
        for name in ["pub.client.ftp:mget", "pub.client.ftp:mput"] {
            let mut p = json!({});
            let err = call(name, &mut p).unwrap_err();
            assert!(err
                .to_string()
                .contains("[ISS.0086.9196] Missing Parameter: filenamepattern"));
            let mut p = json!({ "filenamepattern": "*" });
            let err = call(name, &mut p).unwrap_err();
            assert!(err.to_string().contains("Missing Parameter: localdir"));
            let mut p = json!({ "filenamepattern": "*", "localdir": "C:/x" });
            let err = call(name, &mut p).unwrap_err();
            assert!(err.to_string().contains("[ISS.0086.9193]"));
        }
    }

    #[test]
    fn pick_keeps_empty_and_skips_absent() {
        let p = json!({ "transfertype": "", "password": null });
        let req = pick(&p, &["transfertype", "password", "account"]);
        assert_eq!(req.len(), 1);
        assert_eq!(req["transfertype"], json!(""));
    }
}
