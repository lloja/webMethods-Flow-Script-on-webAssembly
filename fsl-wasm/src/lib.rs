//! Interpreter for a subset of webMethods Flow Script Language (FSL), built to run as WebAssembly.
//!
//! Rust callers use [`run_flow`]. JavaScript callers use the `run`, `check` and
//! `supportedServices` functions that `wasm-bindgen` exports.

pub mod ast;
pub mod cache;
pub mod collections;
pub mod compress;
pub mod datetime;
pub mod decimal;
pub mod error;
pub mod file;
pub mod flowsvc;
pub mod ftp;
pub mod hash;
pub mod host;
pub mod http;
pub mod httpresp;
pub mod interp;
pub mod iostreams;
pub mod javatime;
pub mod jsoniter;
pub mod jsonschema;
pub mod ldap;
pub mod lexer;
pub mod mime;
pub mod oauth;
pub mod parser;
pub mod pipeline;
#[cfg(feature = "regex")]
pub mod regex;
pub mod report;
pub mod restclient;
pub mod services;
pub mod smtp;
pub mod storage;
pub mod synchronization;
pub mod textutil;
pub mod value;
pub mod xml;
pub mod xmldata;
pub mod xmlvalues;

use serde_json::{json, Value};
use wasm_bindgen::prelude::*;

pub use error::FlowError;
pub use interp::{RunResult, TraceEntry};

/// Parses and runs a flow against an input pipeline.
pub fn run_flow(source: &str, input: Value) -> Result<RunResult, FlowError> {
    run_flow_traced(source, input, false)
}

/// Like [`run_flow`]; with `trace` on, `RunResult::trace` holds the pipeline after every step.
pub fn run_flow_traced(source: &str, input: Value, trace: bool) -> Result<RunResult, FlowError> {
    let service = parser::parse(source)?;
    interp::run_with(&service, input, trace)
}

fn js_error(e: FlowError) -> JsError {
    JsError::new(&e.to_string())
}

/// Runs a flow. `input_json` is a JSON object; the result is `{"output": {...}, "logs": [...]}`,
/// plus `"response"` (see [`httpresp::take`]) when a `pub.flow` response service ran.
/// `options_json` is optional; `{"trace": true}` adds `"trace": [{step, label?, depth, pipeline,
/// error?}, ...]` (the pipeline after each step) and `"traceTruncated": true` past the limit.
/// Parse and run-time failures are thrown as `Error` with the text `Name: message`.
#[wasm_bindgen]
pub fn run(
    source: &str,
    input_json: &str,
    options_json: Option<String>,
) -> Result<String, JsError> {
    let input: Value = if input_json.trim().is_empty() {
        json!({})
    } else {
        serde_json::from_str(input_json)
            .map_err(|e| JsError::new(&format!("ParseError: input is not valid JSON: {e}")))?
    };
    let trace = match options_json.as_deref().map(str::trim) {
        None | Some("") => false,
        Some(text) => serde_json::from_str::<Value>(text)
            .map_err(|e| JsError::new(&format!("ParseError: options are not valid JSON: {e}")))?
            .get("trace")
            .and_then(Value::as_bool)
            .unwrap_or(false),
    };
    let result = run_flow_traced(source, input, trace).map_err(js_error)?;
    let mut out = json!({ "output": result.output, "logs": result.logs });
    if let Some(response) = result.response {
        out["response"] = response;
    }
    if trace {
        let entries: Vec<Value> = result
            .trace
            .into_iter()
            .map(|t| {
                let mut e = json!({ "step": t.step, "depth": t.depth, "pipeline": t.pipeline });
                if let Some(label) = t.label {
                    e["label"] = json!(label);
                }
                if let Some(error) = t.error {
                    e["error"] = json!(error);
                }
                e
            })
            .collect();
        out["trace"] = Value::Array(entries);
        if result.trace_truncated {
            out["traceTruncated"] = json!(true);
        }
    }
    Ok(out.to_string())
}

/// Parses a flow without running it. Returns `{"name": "...", "inputs": [...], "outputs": [...]}` or throws.
#[wasm_bindgen]
pub fn check(source: &str) -> Result<String, JsError> {
    let service = parser::parse(source).map_err(js_error)?;
    Ok(json!({
        "name": service.name,
        "inputs": service.inputs,
        "outputs": service.outputs
    })
    .to_string())
}

/// Whether this build was compiled with the `regex` feature, which `useRegex` needs.
#[wasm_bindgen(js_name = hasRegex)]
pub fn has_regex() -> bool {
    cfg!(feature = "regex")
}

/// Declares the cache managers and caches that `pub.cache` services can use:
/// `{"<cacheManagerName>": ["<cacheName>", ...], ...}`. Replaces every earlier declaration and
/// empties all caches. The contents of the caches outlive a `run`.
#[wasm_bindgen(js_name = configureCaches)]
pub fn configure_caches(config_json: &str) -> Result<(), JsError> {
    let config: Value = if config_json.trim().is_empty() {
        json!({})
    } else {
        serde_json::from_str(config_json).map_err(|e| {
            JsError::new(&format!(
                "ParseError: the cache configuration is not valid JSON: {e}"
            ))
        })?
    };
    cache::configure(&config).map_err(js_error)
}

/// Declares the REST API descriptors that `pub.client:restClient` uses:
/// `{"<radName>": <Swagger 2.0 document>, ...}`. Replaces every earlier declaration.
#[wasm_bindgen(js_name = configureRestDescriptors)]
pub fn configure_rest_descriptors(config_json: &str) -> Result<(), JsError> {
    let config: Value = if config_json.trim().is_empty() {
        json!({})
    } else {
        serde_json::from_str(config_json).map_err(|e| {
            JsError::new(&format!(
                "ParseError: the REST descriptors are not valid JSON: {e}"
            ))
        })?
    };
    restclient::configure(&config).map_err(js_error)
}

/// Empties every cache and enables it again. The declarations stay.
#[wasm_bindgen(js_name = resetCaches)]
pub fn reset_caches() {
    cache::reset();
}

/// Names of the `pub.*` services this runtime implements.
#[wasm_bindgen(js_name = supportedServices)]
pub fn supported_services() -> Vec<String> {
    services::SUPPORTED.iter().map(|s| s.to_string()).collect()
}
