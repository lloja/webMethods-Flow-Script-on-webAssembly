//! `pub.flow` services that work on the pipeline as a whole: `clearPipeline`, `savePipeline`,
//! `restorePipeline`, `tracePipeline`, `getCallingService`, `invokeService`, `getRetryCount`,
//! `throwExceptionForRetry` and `getCallerIdentity`, plus six stand-ins for server state this
//! runtime does not have: `getSession`, `getTransportInfo`, `setActivityLog`,
//! `setCustomContextID`, `setCustomTransactionId` and `setCustomTransactionIds`.
//!
//! Behaviour follows the IBM webMethods Integration Server built-in services reference (Flow
//! folder). `clearPipeline`, `savePipeline`/`restorePipeline` (merge, remove and the error for a
//! name that was not saved or missing), `invokeService` (both flat and with a scoped `pipeline`
//! document), `getCallingService` at top level, `getRetryCount`, `throwExceptionForRetry`,
//! `getCallerIdentity` and the `tracePipeline` log format were checked against a real
//! Integration Server 11.1. Differences from the server:
//! - Saved pipelines live for one run only (they are dropped at the start of every run).
//! - `tracePipeline` writes its lines to the run's log, whatever `level` says, and cuts long
//!   values. The type shown for a value that is not a String is a guess.
//! - There is no parent service, so `getCallingService` returns nothing, as it does for a
//!   top-level service.
//! - The system variables `$iterationCount` and `$retries` are not part of the pipeline for
//!   these services: `clearPipeline` keeps them, `savePipeline` leaves them out and
//!   `restorePipeline` does not overwrite them.
//! - `getSession`, `getTransportInfo`, `setActivityLog` and the three `setCustom*` services
//!   (checked on Integration Server 11.1 for their fields and for the error of `setActivityLog`)
//!   are mocks: there is no session, no HTTP request, no activity log table and no End-to-End
//!   Monitoring. `getTransportInfo` returns a fixed, empty-looking HTTP transport; `setActivityLog`
//!   writes one line to the run's log; the `setCustom*` services change nothing.

use std::cell::RefCell;
use std::collections::HashMap;

use serde_json::{json, Value};

use crate::error::FlowError;
use crate::interp::SYSTEM_VARS;
use crate::services::{self, flag, list, s, Res};
use crate::value::to_text;

/// Maximum number of pipelines that can be saved at once.
const MAX_SAVED: usize = 256;
/// `tracePipeline` cuts a value longer than this many characters.
const MAX_TRACE_TEXT: usize = 1000;

thread_local! {
    static SAVED: RefCell<HashMap<String, Value>> = RefCell::new(HashMap::new());
}

/// Forgets every saved pipeline.
pub fn reset() {
    SAVED.with(|cell| cell.borrow_mut().clear());
}

/// Dispatches a `pub.flow:*` service call handled by this module.
pub fn call(
    name: &str,
    p: &mut Value,
    last_error: Option<&FlowError>,
    logs: &mut Vec<String>,
) -> Res {
    match name {
        "pub.flow:clearPipeline" => clear(p),
        "pub.flow:savePipeline" => save(p),
        "pub.flow:restorePipeline" => restore(p),
        "pub.flow:tracePipeline" => {
            trace(p, logs);
            Ok(())
        }
        "pub.flow:getCallingService" => Ok(()),
        "pub.flow:invokeService" => invoke(p, last_error, logs),
        "pub.flow:getRetryCount" => get_retry_count(p),
        "pub.flow:throwExceptionForRetry" => throw_exception_for_retry(p),
        "pub.flow:getCallerIdentity" => get_caller_identity(p),
        "pub.flow:getSession" => get_session(p),
        "pub.flow:getTransportInfo" => get_transport_info(p),
        "pub.flow:setActivityLog" => set_activity_log(p, logs),
        "pub.flow:setHTTPResponse"
        | "pub.flow:setResponse"
        | "pub.flow:setResponse2"
        | "pub.flow:setResponseCode"
        | "pub.flow:setResponseHeader"
        | "pub.flow:setResponseHeaders" => crate::httpresp::call(name, p),
        // No End-to-End Monitoring or audit context here: the input stays in the pipeline.
        "pub.flow:setCustomContextID"
        | "pub.flow:setCustomTransactionId"
        | "pub.flow:setCustomTransactionIds" => Ok(()),
        other => Err(FlowError::service(format!("{other} has no implementation"))),
    }
}

fn is_system(name: &str) -> bool {
    SYSTEM_VARS.contains(&name)
}

/// Removes every field except those named in `preserve`.
fn clear(p: &mut Value) -> Res {
    let keep: Vec<String> = list(p, "preserve").iter().map(to_text).collect();
    if let Some(o) = p.as_object_mut() {
        o.retain(|k, _| is_system(k) || keep.contains(k));
    }
    Ok(())
}

fn saved_name(p: &Value) -> Result<String, FlowError> {
    let name = s(p, "$name");
    if name.is_empty() {
        return Err(FlowError::service(
            "[ISS.0086.9023] Missing required parameter: '$name'",
        ));
    }
    Ok(name)
}

/// Keeps a copy of the pipeline under `$name`, replacing an earlier one with the same name.
fn save(p: &mut Value) -> Res {
    let name = saved_name(p)?;
    let mut snapshot = p.clone();
    if let Some(o) = snapshot.as_object_mut() {
        o.retain(|k, _| !is_system(k) && k != "$name");
    }
    SAVED.with(|cell| {
        let mut saved = cell.borrow_mut();
        if !saved.contains_key(&name) && saved.len() >= MAX_SAVED {
            return Err(FlowError::service(format!(
                "at most {MAX_SAVED} pipelines can be saved"
            )));
        }
        saved.insert(name, snapshot);
        Ok(())
    })
}

/// Puts a saved pipeline back: the current fields are cleared first unless `$merge` is `true`
/// (then a saved field wins over a current one). `$remove` `true` forgets the saved copy.
fn restore(p: &mut Value) -> Res {
    let name = saved_name(p)?;
    let (merge, remove) = (flag(p, "$merge"), flag(p, "$remove"));
    let found = SAVED.with(|cell| {
        let mut saved = cell.borrow_mut();
        if remove {
            saved.remove(&name)
        } else {
            saved.get(&name).cloned()
        }
    });
    let Some(Value::Object(fields)) = found else {
        return Err(FlowError::service(format!(
            "[ISS.0086.9025] Saved pipeline {name} does not exist"
        )));
    };
    let Some(target) = p.as_object_mut() else {
        return Err(FlowError::service("the pipeline is not a document"));
    };
    if !merge {
        target.retain(|k, _| is_system(k));
    }
    for (k, v) in fields {
        target.insert(k, v);
    }
    Ok(())
}

/// The Java class the server shows for a value. Only `java.lang.String` was checked.
fn java_type(v: &Value) -> &'static str {
    match v {
        Value::String(_) => "java.lang.String",
        Value::Object(_) => "com.wm.data.IData",
        Value::Array(_) => "java.lang.Object[]",
        Value::Bool(_) => "java.lang.Boolean",
        Value::Number(n) if n.is_f64() => "java.lang.Double",
        Value::Number(_) => "java.lang.Long",
        Value::Null => "null",
    }
}

/// Writes the name, type and value of every top-level field to the log, between a START and an
/// END line, in the layout the server uses: `0 <name> {<java class>} = '<value>'`.
fn trace(p: &Value, logs: &mut Vec<String>) {
    let Some(o) = p.as_object() else { return };
    logs.push("--- START tracePipeline ---".to_string());
    for (k, v) in o.iter().filter(|(k, _)| !is_system(k)) {
        let text = to_text(v);
        let shown: String = if text.chars().count() > MAX_TRACE_TEXT {
            let cut: String = text.chars().take(MAX_TRACE_TEXT).collect();
            format!("{cut}...")
        } else {
            text
        };
        logs.push(format!("0 {k} {{{}}} = '{shown}'", java_type(v)));
    }
    logs.push("--- END tracePipeline ---".to_string());
}

/// Returns the current and maximum retry count for the current trigger execution. Outside of a
/// retry trigger, returns 0 for both fields as Strings.
fn get_retry_count(p: &mut Value) -> Res {
    if let Some(o) = p.as_object_mut() {
        o.insert("retryCount".to_string(), Value::String("0".to_string()));
        o.insert("maxRetryCount".to_string(), Value::String("0".to_string()));
    }
    Ok(())
}

/// Throws an ISRuntimeException with `message`. When uncaught, the flow terminates with an error;
/// when enclosed in TRY/CATCH, it is caught as a service failure.
fn throw_exception_for_retry(p: &mut Value) -> Res {
    let msg = s(p, "message");
    Err(FlowError::new("ISRuntimeException", msg))
}

/// Returns the caller identity. In this runtime, returns Administrator.
fn get_caller_identity(p: &mut Value) -> Res {
    if let Some(o) = p.as_object_mut() {
        o.insert(
            "userId".to_string(),
            Value::String("Administrator".to_string()),
        );
        o.insert("isAdministrator".to_string(), Value::Bool(true));
        o.insert("openId".to_string(), Value::Object(serde_json::Map::new()));
        o.insert("oAuth".to_string(), Value::Object(serde_json::Map::new()));
    }
    Ok(())
}

/// Adds `$session`. The server fills it from the caller's session; without tenants or stages
/// both fields are null.
fn get_session(p: &mut Value) -> Res {
    if let Some(o) = p.as_object_mut() {
        o.insert(
            "$session".to_string(),
            json!({"tenantID": null, "stageID": null}),
        );
    }
    Ok(())
}

/// Adds `transport` with the layout the server uses for an HTTP request. This runtime has no
/// request to describe, so the values are fixed placeholders.
fn get_transport_info(p: &mut Value) -> Res {
    if let Some(o) = p.as_object_mut() {
        o.insert(
            "transport".to_string(),
            json!({
                "protocol": "http",
                "subprotocol": "HTTP",
                "http": {
                    "requestUrl": "",
                    "method": "POST",
                    "requestHdrs": {},
                    "ipInfo": {
                        "localIp": "127.0.0.1",
                        "localPort": "0",
                        "remoteIp": "127.0.0.1",
                        "remotePort": "0"
                    }
                }
            }),
        );
    }
    Ok(())
}

/// The server writes an activity log entry to the database. Here it is one line in the run's
/// log. `entryType` is required; its value is not checked (the server does not check it either).
fn set_activity_log(p: &Value, logs: &mut Vec<String>) -> Res {
    let entry_type = s(p, "entryType");
    if entry_type.is_empty() {
        return Err(FlowError::service(
            "[ISS.0086.9609] No value was supplied for the required parameter entryType",
        ));
    }
    logs.push(format!(
        "activityLog {entry_type}: {} | {}",
        s(p, "briefMessage"),
        s(p, "fullMessage")
    ));
    Ok(())
}

/// Runs the supported service `ifcname:svcname`. It works on the current pipeline, or on the
/// `pipeline` document when one is given.
fn invoke(p: &mut Value, last_error: Option<&FlowError>, logs: &mut Vec<String>) -> Res {
    let ifc = s(p, "ifcname");
    if ifc.is_empty() {
        return Err(FlowError::service(
            "[ISS.0086.9331] Service interface name required.",
        ));
    }
    let svc = s(p, "svcname");
    if svc.is_empty() {
        return Err(FlowError::service("[ISS.0086.9332] Service name required."));
    }
    let target = format!("{ifc}:{svc}");
    if target == "pub.flow:invokeService" {
        return Err(FlowError::service(
            "pub.flow:invokeService cannot invoke itself",
        ));
    }
    let not_supported = || FlowError::service(format!("[ISS.0026.9201] Unknown service: {target}"));
    if let Some(doc @ Value::Object(_)) = p.get_mut("pipeline") {
        services::call(&target, doc, last_error, logs).ok_or_else(not_supported)?
    } else {
        services::call(&target, p, last_error, logs).ok_or_else(not_supported)?
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(name: &str, p: &mut Value) -> Res {
        let mut logs = Vec::new();
        services::call(name, p, None, &mut logs).expect("supported")
    }

    #[test]
    fn clear_keeps_only_the_preserved_fields() {
        let mut p = json!({"a": "1", "b": "2", "c": "3", "preserve": ["a", "c"]});
        run("pub.flow:clearPipeline", &mut p).unwrap();
        assert_eq!(p, json!({"a": "1", "c": "3"}));
        run("pub.flow:clearPipeline", &mut p).unwrap();
        assert_eq!(p, json!({}));
    }

    #[test]
    fn clear_keeps_the_system_variables() {
        let mut p = json!({"a": "1", "$iterationCount": "4", "$retries": "1"});
        run("pub.flow:clearPipeline", &mut p).unwrap();
        assert_eq!(p, json!({"$iterationCount": "4", "$retries": "1"}));
    }

    #[test]
    fn save_and_restore_replace_the_pipeline() {
        reset();
        let mut p = json!({"a": "1", "$name": "one", "$iterationCount": "2"});
        run("pub.flow:savePipeline", &mut p).unwrap();
        p = json!({"b": "2", "$name": "one", "$iterationCount": "5"});
        run("pub.flow:restorePipeline", &mut p).unwrap();
        assert_eq!(p, json!({"$iterationCount": "5", "a": "1"}));
        // Kept in memory: a second restore still works.
        p = json!({"$name": "one"});
        run("pub.flow:restorePipeline", &mut p).unwrap();
        assert_eq!(p["a"], "1");
    }

    #[test]
    fn restore_merges_and_removes() {
        reset();
        let mut p = json!({"a": "saved", "x": "1", "$name": "m"});
        run("pub.flow:savePipeline", &mut p).unwrap();
        p = json!({"a": "now", "b": "now", "$name": "m", "$merge": "true", "$remove": "true"});
        run("pub.flow:restorePipeline", &mut p).unwrap();
        assert_eq!(p["a"], "saved");
        assert_eq!(p["b"], "now");
        assert_eq!(p["x"], "1");
        let err = run("pub.flow:restorePipeline", &mut p).unwrap_err();
        assert!(
            err.message == "[ISS.0086.9025] Saved pipeline m does not exist",
            "{}",
            err.message
        );
    }

    #[test]
    fn save_and_restore_need_a_name() {
        reset();
        for name in ["pub.flow:savePipeline", "pub.flow:restorePipeline"] {
            let err = run(name, &mut json!({})).unwrap_err();
            assert_eq!(
                err.message,
                "[ISS.0086.9023] Missing required parameter: '$name'"
            );
        }
        let err = run("pub.flow:restorePipeline", &mut json!({"$name": "nope"})).unwrap_err();
        assert_eq!(
            err.message,
            "[ISS.0086.9025] Saved pipeline nope does not exist"
        );
    }

    #[test]
    fn save_limit() {
        reset();
        for i in 0..MAX_SAVED {
            run(
                "pub.flow:savePipeline",
                &mut json!({"$name": i.to_string()}),
            )
            .unwrap();
        }
        // Replacing an existing name is fine; a new one is not.
        run("pub.flow:savePipeline", &mut json!({"$name": "0"})).unwrap();
        assert!(run("pub.flow:savePipeline", &mut json!({"$name": "new"})).is_err());
        reset();
    }

    #[test]
    fn trace_writes_one_line_per_field_and_cuts_long_values() {
        let mut p = json!({"a": "x", "d": {"k": 1}, "long": "y".repeat(2000), "$retries": "0"});
        let mut logs = Vec::new();
        services::call("pub.flow:tracePipeline", &mut p, None, &mut logs)
            .unwrap()
            .unwrap();
        assert_eq!(logs.len(), 5);
        assert_eq!(logs[0], "--- START tracePipeline ---");
        assert_eq!(logs[1], "0 a {java.lang.String} = 'x'");
        assert_eq!(logs[2], "0 d {com.wm.data.IData} = '{\"k\":1}'");
        assert_eq!(
            logs[3].len(),
            "0 long {java.lang.String} = ''".len() + MAX_TRACE_TEXT + 3
        );
        assert!(logs[3].ends_with("...'"));
        assert_eq!(logs[4], "--- END tracePipeline ---");
    }

    #[test]
    fn calling_service_returns_nothing() {
        let mut p = json!({});
        run("pub.flow:getCallingService", &mut p).unwrap();
        assert_eq!(p, json!({}));
    }

    #[test]
    fn invoke_runs_a_supported_service_on_the_pipeline() {
        let mut p = json!({"ifcname": "pub.math", "svcname": "addInts", "num1": "2", "num2": "3"});
        run("pub.flow:invokeService", &mut p).unwrap();
        assert_eq!(p["value"], "5");
    }

    #[test]
    fn invoke_with_a_pipeline_document_runs_in_scope() {
        let mut p = json!({
            "ifcname": "pub.math", "svcname": "addInts",
            "pipeline": {"num1": "10", "num2": "5"}
        });
        run("pub.flow:invokeService", &mut p).unwrap();
        assert!(p.get("value").is_none());
        assert_eq!(p["pipeline"]["value"], "15");
        assert_eq!(p["pipeline"]["num1"], "10");
    }

    #[test]
    fn invoke_refuses_what_it_cannot_run() {
        let err = run(
            "pub.flow:invokeService",
            &mut json!({"ifcname": "pub.math"}),
        )
        .unwrap_err();
        assert_eq!(err.message, "[ISS.0086.9332] Service name required.");
        let err = run("pub.flow:invokeService", &mut json!({})).unwrap_err();
        assert_eq!(
            err.message,
            "[ISS.0086.9331] Service interface name required."
        );
        let err = run(
            "pub.flow:invokeService",
            &mut json!({"ifcname": "pub.flow", "svcname": "invokeService"}),
        )
        .unwrap_err();
        assert!(err.message.contains("itself"));
        let err = run(
            "pub.flow:invokeService",
            &mut json!({"ifcname": "pub.client", "svcname": "soapHTTP"}),
        )
        .unwrap_err();
        assert_eq!(
            err.message,
            "[ISS.0026.9201] Unknown service: pub.client:soapHTTP"
        );
    }

    #[test]
    fn get_retry_count_returns_zeros() {
        let mut p = json!({"marker": "orig"});
        run("pub.flow:getRetryCount", &mut p).unwrap();
        assert_eq!(p["retryCount"], "0");
        assert_eq!(p["maxRetryCount"], "0");
        assert_eq!(p["marker"], "orig");
    }

    #[test]
    fn throw_exception_for_retry_throws_service_error() {
        let mut p = json!({"message": "boom"});
        let err = run("pub.flow:throwExceptionForRetry", &mut p).unwrap_err();
        assert_eq!(err.message, "boom");
    }

    #[test]
    fn get_session_adds_a_session_document() {
        let mut p = json!({"x": "1"});
        run("pub.flow:getSession", &mut p).unwrap();
        assert_eq!(p["$session"], json!({"tenantID": null, "stageID": null}));
        assert_eq!(p["x"], "1");
    }

    #[test]
    fn get_transport_info_adds_an_http_transport() {
        let mut p = json!({});
        run("pub.flow:getTransportInfo", &mut p).unwrap();
        assert_eq!(p["transport"]["protocol"], "http");
        assert_eq!(p["transport"]["subprotocol"], "HTTP");
        assert!(p["transport"]["http"]["requestHdrs"].is_object());
        assert!(p["transport"]["http"]["ipInfo"]["localPort"].is_string());
    }

    #[test]
    fn set_activity_log_logs_one_line_and_needs_an_entry_type() {
        let mut p = json!({"entryType": "MESSAGE", "briefMessage": "b", "fullMessage": "f"});
        let mut logs = Vec::new();
        services::call("pub.flow:setActivityLog", &mut p, None, &mut logs)
            .unwrap()
            .unwrap();
        assert_eq!(logs, vec!["activityLog MESSAGE: b | f".to_string()]);
        // The server does not check the value of entryType.
        run(
            "pub.flow:setActivityLog",
            &mut json!({"entryType": "BOGUS"}),
        )
        .unwrap();
        let err = run("pub.flow:setActivityLog", &mut json!({"briefMessage": "b"})).unwrap_err();
        assert_eq!(
            err.message,
            "[ISS.0086.9609] No value was supplied for the required parameter entryType"
        );
    }

    #[test]
    fn set_custom_services_change_nothing() {
        for name in [
            "pub.flow:setCustomContextID",
            "pub.flow:setCustomTransactionId",
            "pub.flow:setCustomTransactionIds",
        ] {
            let mut p = json!({"id": "c1", "e2emTransactionId": "t1"});
            run(name, &mut p).unwrap();
            assert_eq!(p, json!({"id": "c1", "e2emTransactionId": "t1"}));
            run(name, &mut json!({})).unwrap();
        }
    }

    #[test]
    fn get_caller_identity_returns_administrator() {
        let mut p = json!({"marker": "orig"});
        run("pub.flow:getCallerIdentity", &mut p).unwrap();
        assert_eq!(p["userId"], "Administrator");
        assert_eq!(p["isAdministrator"], true);
        assert_eq!(p["openId"], json!({}));
        assert_eq!(p["oAuth"], json!({}));
    }
}
