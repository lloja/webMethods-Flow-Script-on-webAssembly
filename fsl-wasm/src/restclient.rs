//! `pub.client:restClient`: calls an operation of a REST API descriptor (RAD) through
//! `pub.client:http`.
//!
//! On Integration Server the service looks `radName` up in the namespace, where an administrator
//! generated a consumer RAD from a Swagger 2.0 document. This runtime has no namespace, so the host
//! hands over the Swagger documents with [`configure`] (`configureRestDescriptors` in JavaScript):
//! `{"<radName>": <Swagger 2.0 document>, ...}`. `rad-loader.cjs` builds that object from a folder.
//! Only `paths`, `definitions`, `parameters` and `responses` are read; `host`, `basePath` and
//! `schemes` of the document are ignored, as on the server (they are inputs of the service).
//!
//! Behaviour was checked on Integration Server 11.1 (a consumer RAD generated from a Swagger file
//! against a local server, about 200 calls, 2026-12-18) and in its decompiled `restClient`, and is
//! copied here.
//!
//! Checks, in the server's order: `httpMethod` missing, `httpMethod` not one of GET, PUT, POST,
//! DELETE, OPTIONS, HEAD, PATCH (any case), `radName` unknown, `host` empty, `scheme` empty,
//! `path` (default `/`, an exact key of the descriptor, templates like `{id}` kept literal) without
//! operations, the method missing on that path (405), `scheme` not http, https, ws or wss, a path
//! parameter missing, the `auth` document.
//!
//! Request:
//! - The URL is `scheme://host` + `basePath` + `path` + `?query`. `{name}` of the path is replaced by
//!   `params.path.name` (trimmed, form encoded). `params.query` is sent whatever the descriptor
//!   declares: keys sorted, null values skipped, arrays as `k=a&k=b`, each value decoded and
//!   encoded again, and a `?` follows the path even when the query is empty.
//! - `params.header` entries (sorted) are sent as headers. `Content-Type` (`consumes`, default
//!   `application/json`) and `Accept` (`produces`, same default) are always sent, `GET` too.
//! - `auth.type` is a list split at `_&_`: `basic` (`username`, `password`), `oauth2` (`token`),
//!   `apiKey` (`apiKey.in` `header` or `query`, `name`, `value`); `NONE` or an empty entry ends it.
//! - `POST`, `PUT`, `PATCH` and `DELETE` send a body. With `consumes` exactly `application/json` it
//!   is `body` as JSON: objects and arrays as they are, any other value in quotes (`"5"`). Fields
//!   that the descriptor types are converted (`"7"` to `7` for an integer, `"true"` to `true`, `""`
//!   to `null`; a text that is not a number is a `NumberFormatException`); others are kept. With
//!   `application/x-www-form-urlencoded` the body is `params.formData` (sorted, not encoded). Any
//!   other `consumes` sends an empty body.
//!
//! Response:
//! - `code` and `phrase` are the status as text; `response` is set even when it is null; `headers`
//!   is set when the descriptor declares headers for exactly that status.
//! - Only `Content-Type: application/json` (before a `;`) is read. The document is typed by the
//!   descriptor's response for the status (or `default`, or the operation's first 2xx response):
//!   fields it declares are converted (integers, floats, decimals, booleans, dates, arrays,
//!   references), the others are kept. A value that does not fit is a
//!   `com.wm.util.coder.InvalidDatatypeException: Invalid input "<value>" for param "<name>"`.
//!   The 401 and 501 to 599 statuses fail like in `pub.client:http`.
//!
//! Differences and gaps:
//! - XML (`consumes` or response `application/xml` and `text/xml`) is refused, so are the `ws` and
//!   `wss` schemes, and a `Content-Encoding` header on a request. `secure` is ignored.
//! - A pipeline has no `BigDecimal`, `Date` or `Float`: decimals are Strings (`3.10`), dates are the
//!   text `Date.toString()` gives in GMT (`Fri Jan 02 03:04:05 GMT 2026`; the server's time zone is
//!   assumed to be UTC), doubles and floats are numbers (`NaN` and `Infinity` are Strings),
//!   integers are numbers (Strings beyond 64 bits).
//! - Without a response schema the document is returned as it is, a root array as
//!   `{"$rootArray": [...]}` and a root scalar as `{"$rootValue": x}` (the server's JSON coder does
//!   the same; checked for scalars and for typed arrays only).
//! - When the method is missing on a path the server also tries other templates with an unanchored
//!   regular expression and can run a different operation; that quirk is not copied, the 405 is
//!   raised.
//! - A string field that holds a document is refused (the server writes `>>>BasicData:...<<<`);
//!   `Invalid input` shows arrays and documents as JSON, not as `[Ljava.lang.Long;@1a2b`;
//!   the `JsonParseException` text is the one of the Rust parser; `Content-Type` and header names
//!   are matched in any case.
//! - Descriptors support `$ref` to `#/definitions/`, `#/parameters/` and `#/responses/` only;
//!   `allOf`, `oneOf` and `anyOf` are not typed.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use serde_json::{json, Map, Value};

use crate::error::FlowError;
use crate::services::{check_generated_size, set, Res};
use crate::value::{java_double_string, to_text};
use crate::{http, textutil};

/// Descriptors that can be declared.
const MAX_DESCRIPTORS: usize = 64;
/// Nesting of one inline schema.
const MAX_SCHEMA_DEPTH: usize = 32;
const METHODS: [&str; 7] = ["GET", "PUT", "POST", "DELETE", "OPTIONS", "HEAD", "PATCH"];

// ----- descriptor model -------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Kind {
    Str,
    Date,
    DateTime,
    Int32,
    Int64,
    BigInt,
    Double,
    Float,
    Decimal,
    Bool,
    File,
    /// An object or a type the descriptor does not describe: kept as it is.
    Any,
    /// An object with inline `properties` (`Param::nested`).
    Object,
    /// A `$ref` to a definition.
    Ref,
}

impl Kind {
    fn numeric(self) -> bool {
        matches!(
            self,
            Kind::Int32 | Kind::Int64 | Kind::BigInt | Kind::Double | Kind::Float | Kind::Decimal
        )
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Source {
    Path,
    Query,
    Header,
    FormData,
    Body,
}

#[derive(Debug)]
struct Param {
    name: String,
    source: Source,
    kind: Kind,
    array: bool,
    /// Separator of a text that stands for an array (`collectionFormat`).
    sep: &'static str,
    reference: Option<String>,
    nested: Vec<Param>,
}

#[derive(Debug)]
struct Response {
    param: Option<Param>,
    headers: Vec<Param>,
}

#[derive(Debug)]
struct Operation {
    method: String,
    params: Vec<Param>,
    responses: Vec<(String, Response)>,
}

impl Operation {
    /// The response the status selects, then `default`.
    fn response(&self, status: &str) -> Option<&Response> {
        let find = |code: &str| {
            self.responses
                .iter()
                .find(|(c, _)| c == code)
                .map(|(_, r)| r)
        };
        find(status).or_else(|| find("default"))
    }

    /// The operation's own response parameter: the first 2xx response that has a schema.
    fn own_response_param(&self) -> Option<&Param> {
        self.responses
            .iter()
            .filter(|(c, _)| c.starts_with('2'))
            .find_map(|(_, r)| r.param.as_ref())
    }
}

#[derive(Debug, Default)]
struct Descriptor {
    paths: Vec<(String, Vec<Operation>)>,
    defs: HashMap<String, Vec<Param>>,
}

thread_local! {
    static RADS: RefCell<HashMap<String, Rc<Descriptor>>> = RefCell::new(HashMap::new());
}

// ----- host API ---------------------------------------------------------------------------------

/// Declares the descriptors: `{"<radName>": <Swagger 2.0 document>, ...}`. Replaces every earlier
/// declaration.
pub fn configure(config: &Value) -> Result<(), FlowError> {
    let Some(map) = config.as_object() else {
        return Err(bad(
            "must be an object that maps each radName to a Swagger 2.0 document",
        ));
    };
    if map.len() > MAX_DESCRIPTORS {
        return Err(bad(&format!(
            "declares more than {MAX_DESCRIPTORS} descriptors"
        )));
    }
    let mut rads = HashMap::new();
    for (name, doc) in map {
        if name.trim().is_empty() {
            return Err(bad("has an empty radName"));
        }
        let rad = parse_descriptor(doc).map_err(|m| bad(&format!("'{name}': {m}")))?;
        rads.insert(name.clone(), Rc::new(rad));
    }
    RADS.with(|r| *r.borrow_mut() = rads);
    Ok(())
}

fn bad(text: &str) -> FlowError {
    FlowError::service(format!("the REST descriptors are not valid: {text}"))
}

/// Runs `pub.client:restClient`.
pub fn call(name: &str, p: &mut Value) -> Res {
    match name {
        "pub.client:restClient" => rest_client(p),
        _ => Err(FlowError::service(format!("unknown service {name}"))),
    }
}

// ----- reading a Swagger document ---------------------------------------------------------------

fn parse_descriptor(doc: &Value) -> Result<Descriptor, String> {
    let root = doc
        .as_object()
        .ok_or("must be a Swagger 2.0 document (an object)")?;
    if root.contains_key("openapi") {
        return Err("OpenAPI 3 is not supported, use Swagger 2.0".into());
    }
    if root.get("swagger").map(to_text).as_deref() != Some("2.0") {
        return Err("must have \"swagger\": \"2.0\"".into());
    }
    let paths = root
        .get("paths")
        .and_then(Value::as_object)
        .ok_or("has no \"paths\" object")?;
    let mut rad = Descriptor::default();
    if let Some(defs) = root.get("definitions") {
        let defs = defs
            .as_object()
            .ok_or("\"definitions\" must be an object")?;
        for (name, schema) in defs {
            let mut props = Vec::new();
            if let Some(Value::Object(properties)) = schema.get("properties") {
                for (n, sub) in properties {
                    props.push(param_from_schema(n, sub, 1)?);
                }
            }
            rad.defs.insert(name.clone(), props);
        }
    }
    for (path, item) in paths {
        let item = item
            .as_object()
            .ok_or_else(|| format!("path {path} must be an object"))?;
        let shared = match item.get("parameters") {
            Some(list) => parse_params(list, root)?,
            None => Vec::new(),
        };
        let mut ops = Vec::new();
        for (key, op) in item {
            let method = key.to_ascii_uppercase();
            if !METHODS.contains(&method.as_str()) {
                continue;
            }
            let op = op
                .as_object()
                .ok_or_else(|| format!("{path}: {key} must be an object"))?;
            ops.push(parse_operation(method, op, &shared, root)?);
        }
        rad.paths.push((path.clone(), ops));
    }
    Ok(rad)
}

fn parse_operation(
    method: String,
    op: &Map<String, Value>,
    shared: &[Param],
    root: &Map<String, Value>,
) -> Result<Operation, String> {
    let mut params = match op.get("parameters") {
        Some(list) => parse_params(list, root)?,
        None => Vec::new(),
    };
    for s in shared {
        if !params
            .iter()
            .any(|p| p.name == s.name && p.source == s.source)
        {
            params.push(clone_param(s));
        }
    }
    let mut responses = Vec::new();
    if let Some(list) = op.get("responses") {
        let list = list.as_object().ok_or("\"responses\" must be an object")?;
        for (code, r) in list {
            let r = resolve(r, root, "#/responses/", "responses")?;
            let param = match r.get("schema") {
                Some(schema) => Some(param_from_schema("response", schema, 1)?),
                None => None,
            };
            let mut headers = Vec::new();
            if let Some(Value::Object(h)) = r.get("headers") {
                for (name, spec) in h {
                    headers.push(param_from_schema(name, spec, 1)?);
                }
            }
            responses.push((code.clone(), Response { param, headers }));
        }
    }
    Ok(Operation {
        method,
        params,
        responses,
    })
}

fn clone_param(p: &Param) -> Param {
    Param {
        name: p.name.clone(),
        source: p.source,
        kind: p.kind,
        array: p.array,
        sep: p.sep,
        reference: p.reference.clone(),
        nested: p.nested.iter().map(clone_param).collect(),
    }
}

/// An object, or the one a `$ref` of the form `<prefix><name>` names in `root[section]`.
fn resolve<'a>(
    v: &'a Value,
    root: &'a Map<String, Value>,
    prefix: &str,
    section: &str,
) -> Result<&'a Map<String, Value>, String> {
    if let Some(r) = v.get("$ref") {
        let name = r
            .as_str()
            .and_then(|r| r.strip_prefix(prefix))
            .ok_or_else(|| format!("only {prefix} references are supported, got {r}"))?;
        return root
            .get(section)
            .and_then(|s| s.get(name))
            .and_then(Value::as_object)
            .ok_or_else(|| format!("{prefix}{name} does not exist"));
    }
    v.as_object().ok_or_else(|| "must be an object".to_string())
}

fn parse_params(list: &Value, root: &Map<String, Value>) -> Result<Vec<Param>, String> {
    let list = list.as_array().ok_or("\"parameters\" must be a list")?;
    let mut out = Vec::new();
    for entry in list {
        let entry = resolve(entry, root, "#/parameters/", "parameters")?;
        let name = entry
            .get("name")
            .and_then(Value::as_str)
            .ok_or("a parameter has no name")?;
        let source = match entry.get("in").and_then(Value::as_str) {
            Some("path") => Source::Path,
            Some("query") => Source::Query,
            Some("header") => Source::Header,
            Some("formData") => Source::FormData,
            Some("body") => Source::Body,
            other => return Err(format!("parameter {name}: unsupported \"in\": {other:?}")),
        };
        let mut p = if source == Source::Body {
            match entry.get("schema") {
                Some(schema) => param_from_schema(name, schema, 1)?,
                None => param_from_schema(name, &Value::Null, 1)?,
            }
        } else {
            param_from_schema(name, &Value::Object(entry.clone()), 1)?
        };
        p.source = source;
        out.push(p);
    }
    Ok(out)
}

/// A parameter or a property from the `type`, `format`, `items`, `properties` or `$ref` of `schema`.
fn param_from_schema(name: &str, schema: &Value, depth: usize) -> Result<Param, String> {
    if depth > MAX_SCHEMA_DEPTH {
        return Err(format!(
            "{name}: the schema is nested deeper than {MAX_SCHEMA_DEPTH} levels"
        ));
    }
    let mut p = Param {
        name: name.to_string(),
        source: Source::Body,
        kind: Kind::Any,
        array: false,
        sep: ",",
        reference: None,
        nested: Vec::new(),
    };
    let Some(obj) = schema.as_object() else {
        return Ok(p);
    };
    if let Some(r) = obj.get("$ref") {
        let target = r
            .as_str()
            .and_then(|r| r.strip_prefix("#/definitions/"))
            .ok_or_else(|| {
                format!("{name}: only #/definitions/ references are supported, got {r}")
            })?;
        p.kind = Kind::Ref;
        p.reference = Some(target.to_string());
        return Ok(p);
    }
    let ty = obj.get("type").and_then(Value::as_str);
    let format = obj.get("format").and_then(Value::as_str);
    match ty {
        Some("array") => {
            if let Some(items) = obj.get("items") {
                p = param_from_schema(name, items, depth + 1)?;
            }
            p.array = true;
            p.sep = match obj.get("collectionFormat").and_then(Value::as_str) {
                Some("ssv") => " ",
                Some("tsv") => "\t",
                Some("pipes") => "|",
                _ => ",",
            };
        }
        Some("integer") => {
            p.kind = match format {
                Some("int32") => Kind::Int32,
                Some("int64") => Kind::Int64,
                _ => Kind::BigInt,
            }
        }
        Some("number") => {
            p.kind = match format {
                Some("double") => Kind::Double,
                Some("float") => Kind::Float,
                _ => Kind::Decimal,
            }
        }
        Some("string") => {
            p.kind = match format {
                Some("date") => Kind::Date,
                Some("date-time") => Kind::DateTime,
                _ => Kind::Str,
            }
        }
        Some("boolean") => p.kind = Kind::Bool,
        Some("file") => p.kind = Kind::File,
        _ => {
            if let Some(Value::Object(props)) = obj.get("properties") {
                p.kind = Kind::Object;
                for (n, sub) in props {
                    p.nested.push(param_from_schema(n, sub, depth + 1)?);
                }
            }
        }
    }
    Ok(p)
}

// ----- the service ------------------------------------------------------------------------------

fn text(p: &Value, name: &str) -> Option<String> {
    p.get(name).filter(|v| !v.is_null()).map(to_text)
}

fn missing(what: &str) -> FlowError {
    FlowError::service(format!("[ISS.0086.9249] Missing Parameter: {what}"))
}

fn put(headers: &mut Vec<(String, String)>, name: &str, value: String) {
    match headers.iter_mut().find(|(n, _)| n == name) {
        Some(h) => h.1 = value,
        None => headers.push((name.to_string(), value)),
    }
}

/// `String.split(sep)`: trailing empty parts go away, a text without `sep` is one part.
fn java_split<'a>(s: &'a str, sep: &str) -> Vec<&'a str> {
    if !s.contains(sep) {
        return vec![s];
    }
    let mut parts: Vec<&str> = s.split(sep).collect();
    while parts.last() == Some(&"") {
        parts.pop();
    }
    parts
}

/// The `{name}` groups of a path, in the way the server finds them (empty ones included).
fn template_keys(path: &str) -> Vec<String> {
    let mut keys = Vec::new();
    let mut rest = path;
    while let Some(open) = rest.find('{') {
        let after = &rest[open + 1..];
        let Some(close) = after.find('}') else { break };
        keys.push(after[..close].to_string());
        rest = &after[close + 1..];
    }
    keys
}

fn query_value(v: &Value) -> String {
    let t = to_text(v);
    let t = t.trim();
    let decoded = textutil::url_decode(t).unwrap_or_else(|| t.to_string());
    textutil::url_encode(&decoded)
}

fn sorted_keys(m: &Map<String, Value>) -> Vec<&String> {
    let mut keys: Vec<&String> = m.keys().collect();
    keys.sort();
    keys
}

fn rest_client(p: &mut Value) -> Res {
    // ----- checks, in the server's order
    let method_in = text(p, "httpMethod")
        .ok_or_else(|| FlowError::service("HTTP Method not provided/found."))?;
    let method = method_in.to_ascii_uppercase();
    if !METHODS.contains(&method.as_str()) {
        return Err(FlowError::service(format!(
            "java.lang.IllegalArgumentException: No enum constant com.wm.lang.ns.rsd.RESTOperationType.{method}"
        )));
    }
    let rad_name = text(p, "radName").unwrap_or_default();
    let rad = RADS
        .with(|r| r.borrow().get(&rad_name).cloned())
        .ok_or_else(|| FlowError::service("RAD not found."))?;
    let host = text(p, "host").unwrap_or_default();
    if host.is_empty() {
        return Err(missing("Hostname"));
    }
    let scheme_in = text(p, "scheme").unwrap_or_default();
    if scheme_in.is_empty() {
        return Err(FlowError::service("Scheme HTTP/HTTPS required."));
    }
    let mut path = text(p, "path")
        .filter(|t| !t.trim().is_empty())
        .unwrap_or_else(|| "/".to_string());
    let ops = rad
        .paths
        .iter()
        .find(|(k, _)| *k == path)
        .map(|(_, o)| o)
        .ok_or_else(|| FlowError::service(format!("Operations not found for path: {path}")))?;
    let op = ops.iter().find(|o| o.method == method).ok_or_else(|| {
        FlowError::service(format!("405 {method} Method Not Allowed for path: {path}"))
    })?;
    let scheme = scheme_in.to_ascii_lowercase();
    match scheme.as_str() {
        "http" | "https" => {}
        "ws" | "wss" => {
            return Err(FlowError::service(format!(
                "scheme {scheme} is not supported, pub.client:restClient speaks http and https"
            )))
        }
        _ => {
            return Err(FlowError::service(format!(
                "java.lang.IllegalArgumentException: No enum constant io.swagger.models.Scheme.{}",
                scheme_in.to_ascii_uppercase()
            )))
        }
    }

    // ----- path parameters
    let params = p.get("params").filter(|v| v.is_object()).cloned();
    let keys = template_keys(&path);
    match params
        .as_ref()
        .and_then(|d| d.get("path"))
        .and_then(Value::as_object)
    {
        Some(map) => {
            if map.len() >= keys.len() {
                for key in keys.iter().filter(|k| !k.is_empty()) {
                    let value = map
                        .get(key)
                        .filter(|v| !v.is_null())
                        .map(to_text)
                        .filter(|t| !t.is_empty())
                        .ok_or_else(|| missing(key))?;
                    path = path.replace(&format!("{{{key}}}"), &textutil::url_encode(value.trim()));
                }
            } else {
                for key in &keys {
                    if map.get(key).is_none_or(Value::is_null) {
                        return Err(missing(key));
                    }
                }
            }
        }
        None => {
            if let Some(key) = keys.first() {
                return Err(missing(key));
            }
        }
    }

    // ----- query, headers and form data
    let mut query: Option<String> = None;
    let mut headers: Vec<(String, String)> = Vec::new();
    let mut form: Option<String> = None;
    if let Some(par) = &params {
        if let Some(q) = par.get("query").and_then(Value::as_object) {
            let mut b = String::new();
            for key in sorted_keys(q) {
                match &q[key] {
                    Value::Null => {}
                    Value::Array(items) => {
                        for o in items {
                            if !b.is_empty() {
                                b.push('&');
                            }
                            if !o.is_null() {
                                b.push_str(&format!("{key}={}", query_value(o)));
                            }
                        }
                    }
                    v => {
                        if !b.is_empty() {
                            b.push('&');
                        }
                        b.push_str(&format!("{key}={}", query_value(v)));
                    }
                }
            }
            query = Some(b);
        }
        if let Some(h) = par.get("header").and_then(Value::as_object) {
            for key in sorted_keys(h) {
                let value = match &h[key] {
                    Value::Null => continue,
                    Value::Array(items) => items.iter().map(to_text).collect::<Vec<_>>().join(","),
                    v => to_text(v),
                };
                put(&mut headers, key, value.trim().to_string());
            }
        }
        if let Some(f) = par.get("formData").and_then(Value::as_object) {
            let mut b = String::new();
            for key in sorted_keys(f) {
                match &f[key] {
                    Value::Null => {}
                    Value::Array(items) => {
                        for o in items {
                            if !b.is_empty() {
                                b.push('&');
                            }
                            b.push_str(&format!("{key}={}", to_text(o).trim()));
                        }
                    }
                    v => {
                        if !b.is_empty() {
                            b.push('&');
                        }
                        b.push_str(&format!("{key}={}", to_text(v).trim()));
                    }
                }
            }
            form = Some(b);
        }
    }

    // ----- authentication
    let mut auth_doc: Option<Map<String, Value>> = None;
    if let Some(auth_in) = p.get("auth").filter(|a| a.is_object()) {
        let types = text(auth_in, "type").ok_or_else(|| missing("authtype"))?;
        let mut auth = Map::new();
        for kind in java_split(&types, "_&_") {
            if kind.is_empty() || kind.eq_ignore_ascii_case("NONE") {
                break;
            }
            if kind.eq_ignore_ascii_case("basic") {
                let (Some(user), Some(pass)) =
                    (text(auth_in, "username"), text(auth_in, "password"))
                else {
                    return Err(missing("Username/Password"));
                };
                auth.insert("user".into(), json!(user));
                auth.insert("pass".into(), json!(pass));
                auth.insert("type".into(), json!("basic"));
            } else if kind.eq_ignore_ascii_case("oauth2") {
                let token = text(auth_in, "token")
                    .filter(|t| !t.is_empty())
                    .ok_or_else(|| missing("OAuth token"))?;
                auth.insert("token".into(), json!(token));
                auth.insert("type".into(), json!("bearer"));
            } else if kind.eq_ignore_ascii_case("apiKey") {
                let key = auth_in.get("apiKey").filter(|k| k.is_object());
                let field = |n: &str| key.and_then(|k| text(k, n));
                let value = field("value")
                    .filter(|v| !v.is_empty())
                    .ok_or_else(|| missing("API key"))?;
                let name = field("name").ok_or_else(|| missing("API key"))?;
                match field("in").as_deref() {
                    Some("header") => put(&mut headers, &name, value),
                    Some("query") => {
                        if let Some(q) = query.as_mut() {
                            q.push_str(&format!("{name}={value}&"));
                        }
                    }
                    _ => {}
                }
                if !auth.contains_key("type") {
                    auth.insert("type".into(), json!("apiKey"));
                }
            } else {
                return Err(FlowError::service("Wrong Authentication type provided"));
            }
        }
        auth_doc = Some(auth);
    }

    // ----- body
    let content_type = text(p, "consumes")
        .filter(|t| !t.is_empty())
        .unwrap_or_else(|| "application/json".into());
    let accept = text(p, "produces")
        .filter(|t| !t.is_empty())
        .unwrap_or_else(|| "application/json".into());
    let has_body = matches!(method.as_str(), "POST" | "PUT" | "PATCH" | "DELETE");
    let mut body = String::new();
    if has_body {
        let given = p.get("body").filter(|b| !b.is_null());
        match content_type.as_str() {
            "application/json" => {
                if let Some(b) = given {
                    body = json_body(b, op, &rad)?;
                }
            }
            "application/xml" | "text/xml" => {
                if given.is_some() {
                    return Err(FlowError::service(
                        "XML request bodies are not supported by pub.client:restClient in this runtime",
                    ));
                }
            }
            "application/x-www-form-urlencoded" => {
                if let Some(f) = form {
                    body = f;
                }
            }
            _ => {}
        }
        if let Some((_, enc)) = headers
            .iter()
            .find(|(n, _)| n.eq_ignore_ascii_case("Content-Encoding"))
        {
            if !enc.trim().is_empty() && !enc.trim().eq_ignore_ascii_case("identity") {
                return Err(FlowError::service(
                    "compressing the request body (Content-Encoding) is not supported by pub.client:restClient in this runtime",
                ));
            }
        }
    }

    // ----- the call
    put(&mut headers, "Content-Type", content_type);
    put(&mut headers, "Accept", accept);
    let url = format!(
        "{scheme}://{}{}{}{}",
        host.trim(),
        text(p, "basePath").unwrap_or_default(),
        path,
        query.map_or(String::new(), |q| format!("?{q}"))
    );
    let mut header_doc = Map::new();
    for (n, v) in &headers {
        header_doc.insert(n.clone(), json!(v));
    }
    let mut call_pipe = json!({
        "url": url,
        "method": method,
        "headers": header_doc,
        "loadAs": "bytes",
        "compressionEnabled": "true",
    });
    if let Some(t) = text(p, "timeout").filter(|t| !t.is_empty()) {
        call_pipe["timeout"] = json!(t);
    }
    if let Some(a) = auth_doc {
        call_pipe["auth"] = Value::Object(a);
    }
    if has_body {
        call_pipe["data"] = json!({ "string": body });
    }
    http::call("pub.client:http", &mut call_pipe)?;

    // ----- the answer
    let reply = &call_pipe["header"];
    let status = to_text(&reply["status"]);
    let phrase = reply["statusMessage"].clone();
    let lines = reply["lines"].as_object();
    let line = |name: &str| -> Option<&Value> {
        lines.and_then(|m| {
            m.iter()
                .find(|(k, _)| k.eq_ignore_ascii_case(name))
                .map(|(_, v)| v)
        })
    };
    let bytes = textutil::value_to_bytes(&call_pipe["body"]["bytes"])?;
    let answer_type = line("Content-Type")
        .map(to_text)
        .map(|t| t.split(';').next().unwrap_or("").to_string());
    let resp = op.response(&status);
    let param = resp
        .and_then(|r| r.param.as_ref())
        .or_else(|| op.own_response_param());
    let response = match answer_type.as_deref() {
        Some("application/json") if !bytes.is_empty() => read_json(&bytes, param, &rad)?,
        Some("application/xml") | Some("text/xml") if param.is_some() => {
            return Err(FlowError::service(
                "XML responses are not supported by pub.client:restClient in this runtime",
            ))
        }
        Some("application/json") | Some("application/xml") | Some("text/xml") => Value::Null,
        _ => match op.own_response_param() {
            Some(f) if f.kind == Kind::File => textutil::bytes_to_value(&bytes),
            _ => Value::Null,
        },
    };
    let out_headers = match op.responses.iter().find(|(c, _)| *c == status) {
        Some((_, r)) if !r.headers.is_empty() => {
            let mut h = Map::new();
            for hp in &r.headers {
                h.insert(
                    hp.name.clone(),
                    line(&hp.name).cloned().unwrap_or(Value::Null),
                );
            }
            format_obj(&mut h, &r.headers, &rad)?;
            Some(Value::Object(h))
        }
        _ => None,
    };
    set(p, "code", json!(status))?;
    set(p, "phrase", phrase)?;
    if let Some(h) = out_headers {
        set(p, "headers", h)?;
    }
    set(p, "response", response)
}

// ----- request body -----------------------------------------------------------------------------

/// A JSON value that keeps the text of a number.
enum J {
    Null,
    Bool(bool),
    Raw(String),
    Str(String),
    Arr(Vec<J>),
    Obj(Vec<(String, J)>),
}

fn from_value(v: &Value) -> J {
    match v {
        Value::Null => J::Null,
        Value::Bool(b) => J::Bool(*b),
        Value::Number(_) => J::Raw(to_text(v)),
        Value::String(s) => J::Str(s.clone()),
        Value::Array(a) => J::Arr(a.iter().map(from_value).collect()),
        Value::Object(m) => J::Obj(m.iter().map(|(k, v)| (k.clone(), from_value(v))).collect()),
    }
}

fn write_str(s: &str, out: &mut String) {
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
}

fn write_j(j: &J, out: &mut String) {
    match j {
        J::Null => out.push_str("null"),
        J::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        J::Raw(t) => out.push_str(t),
        J::Str(s) => write_str(s, out),
        J::Arr(items) => {
            out.push('[');
            for (i, e) in items.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                write_j(e, out);
            }
            out.push(']');
        }
        J::Obj(fields) => {
            out.push('{');
            for (i, (k, v)) in fields.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                write_str(k, out);
                out.push(':');
                write_j(v, out);
            }
            out.push('}');
        }
    }
}

/// `body` as JSON text: documents and lists as they are (typed by the descriptor), anything else
/// in quotes.
fn json_body(body: &Value, op: &Operation, rad: &Descriptor) -> Result<String, FlowError> {
    let param = op.params.iter().find(|p| p.source == Source::Body);
    let j = convert_body(body, param, rad)?;
    let mut out = String::new();
    match &j {
        J::Obj(_) | J::Arr(_) => write_j(&j, &mut out),
        J::Raw(t) | J::Str(t) => out = format!("\"{t}\""),
        J::Bool(b) => out = format!("\"{b}\""),
        J::Null => {}
    }
    check_generated_size(out.len())?;
    Ok(out)
}

fn props_of<'a>(param: &'a Param, rad: &'a Descriptor) -> Option<&'a [Param]> {
    match param.kind {
        Kind::Ref => param
            .reference
            .as_ref()
            .and_then(|r| rad.defs.get(r))
            .map(Vec::as_slice),
        Kind::Object => Some(&param.nested),
        _ => None,
    }
}

fn convert_body(body: &Value, param: Option<&Param>, rad: &Descriptor) -> Result<J, FlowError> {
    let Some(props) = param.and_then(|p| props_of(p, rad)) else {
        return Ok(from_value(body));
    };
    match body {
        Value::Object(m) => conv_obj(m, props, rad),
        Value::Array(items) => items
            .iter()
            .map(|e| match e {
                Value::Object(m) => conv_obj(m, props, rad),
                other => Ok(from_value(other)),
            })
            .collect::<Result<_, _>>()
            .map(J::Arr),
        other => Ok(from_value(other)),
    }
}

fn conv_obj(m: &Map<String, Value>, props: &[Param], rad: &Descriptor) -> Result<J, FlowError> {
    let mut fields = Vec::with_capacity(m.len());
    for (k, v) in m {
        let j = match props.iter().find(|p| p.name == *k) {
            Some(p) => conv_field(v, p, rad)?,
            None => from_value(v),
        };
        fields.push((k.clone(), j));
    }
    Ok(J::Obj(fields))
}

fn nfe(message: String) -> FlowError {
    FlowError::service(format!("java.lang.NumberFormatException: {message}"))
}

fn conv_field(v: &Value, p: &Param, rad: &Descriptor) -> Result<J, FlowError> {
    match p.kind {
        Kind::Ref | Kind::Object => {
            let props = props_of(p, rad);
            Ok(match (v, props) {
                (Value::Null, _) => J::Null,
                (Value::Object(m), Some(props)) => conv_obj(m, props, rad)?,
                (Value::Array(items), Some(props)) => J::Arr(
                    items
                        .iter()
                        .map(|e| match e {
                            Value::Object(m) => conv_obj(m, props, rad),
                            other => Ok(from_value(other)),
                        })
                        .collect::<Result<_, _>>()?,
                ),
                (Value::Object(_) | Value::Array(_), None) => from_value(v),
                _ => J::Null,
            })
        }
        k if k.numeric() || k == Kind::Bool => {
            if p.array {
                return match v {
                    Value::Null => Ok(J::Null),
                    Value::Array(items) => items
                        .iter()
                        .map(|e| {
                            if e.is_null() {
                                Ok(J::Null)
                            } else {
                                req_element(trim_java(&req_text(e)), k)
                            }
                        })
                        .collect::<Result<_, _>>()
                        .map(J::Arr),
                    scalar => java_split(&req_text(scalar), p.sep)
                        .into_iter()
                        .map(|s| req_element(s.trim_matches(|c: char| c <= ' '), k))
                        .collect::<Result<_, _>>()
                        .map(J::Arr),
                };
            }
            match v {
                Value::Null => Ok(J::Null),
                Value::Array(_) | Value::Object(_) => {
                    Err(nfe(format!("For input string: \"{}\"", to_text(v))))
                }
                scalar => {
                    let t = req_text(scalar);
                    let t = trim_java(&t);
                    if t.is_empty() {
                        return Ok(J::Null);
                    }
                    req_element(t, k)
                }
            }
        }
        _ => Ok(from_value(v)),
    }
}

fn trim_java(t: &str) -> &str {
    t.trim_matches(|c: char| c <= ' ')
}

/// Text of a scalar the way Java's `toString()` shows it; a whole double counts as an integer.
fn req_text(v: &Value) -> String {
    match v {
        Value::Number(n) => match n.as_f64() {
            Some(f) if n.is_f64() && f.fract() == 0.0 && f.abs() < 1e15 => format!("{}", f as i64),
            _ => to_text(v),
        },
        other => to_text(other),
    }
}

/// One converted number or boolean (text already trimmed).
fn req_element(t: &str, kind: Kind) -> Result<J, FlowError> {
    if kind == Kind::Bool {
        return Ok(J::Bool(t.eq_ignore_ascii_case("true")));
    }
    match parse_kind(t, kind) {
        Some(Num::Int(s)) | Some(Num::Dec(s)) => Ok(J::Raw(s)),
        Some(Num::Dbl(f)) if f.is_finite() => Ok(J::Raw(java_double_string(f))),
        Some(Num::Dbl(f)) => Ok(J::Str(java_double_string(f))),
        Some(Num::Flt(f)) if f.is_finite() => Ok(J::Raw(java_float_string(f))),
        Some(Num::Flt(f)) => Ok(J::Str(java_float_string(f))),
        None => Err(nfe(number_message(t, kind))),
    }
}

/// The text of the `NumberFormatException` Java throws for `t`.
fn number_message(t: &str, kind: Kind) -> String {
    if t.is_empty() {
        return match kind {
            Kind::BigInt => "Zero length BigInteger".into(),
            Kind::Double | Kind::Float => "empty String".into(),
            Kind::Decimal => "Index 0 out of bounds for length 0".into(),
            _ => "For input string: \"\"".into(),
        };
    }
    if kind == Kind::Decimal {
        if let Some(c) = t
            .chars()
            .find(|c| !(c.is_ascii_digit() || matches!(c, '.' | '+' | '-' | 'e' | 'E')))
        {
            return format!(
                "Character {c} is neither a decimal digit number, decimal point, nor \"e\" notation exponential mark."
            );
        }
    }
    format!("For input string: \"{t}\"")
}

// ----- numbers ----------------------------------------------------------------------------------

enum Num {
    /// Digits of an integer, in the form Java prints.
    Int(String),
    Dbl(f64),
    Flt(f32),
    /// `BigDecimal.toString()`.
    Dec(String),
}

fn parse_kind(t: &str, kind: Kind) -> Option<Num> {
    match kind {
        Kind::Int32 => t.parse::<i32>().ok().map(|n| Num::Int(n.to_string())),
        Kind::Int64 => t.parse::<i64>().ok().map(|n| Num::Int(n.to_string())),
        Kind::BigInt => big_int(t).map(Num::Int),
        Kind::Double => parse_double(t).map(Num::Dbl),
        Kind::Float => parse_float(t).map(Num::Flt),
        Kind::Decimal => big_decimal(t).map(Num::Dec),
        _ => None,
    }
}

fn big_int(t: &str) -> Option<String> {
    let (neg, digits) = match t.as_bytes().first() {
        Some(b'-') => (true, &t[1..]),
        Some(b'+') => (false, &t[1..]),
        _ => (false, t),
    };
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let d = digits.trim_start_matches('0');
    Some(match (d.is_empty(), neg) {
        (true, _) => "0".to_string(),
        (false, true) => format!("-{d}"),
        (false, false) => d.to_string(),
    })
}

fn float_text_ok(t: &str) -> bool {
    !t.is_empty()
        && t.bytes()
            .all(|b| b.is_ascii_digit() || matches!(b, b'+' | b'-' | b'.' | b'e' | b'E'))
}

fn parse_double(t: &str) -> Option<f64> {
    match t {
        "NaN" => Some(f64::NAN),
        "Infinity" | "+Infinity" => Some(f64::INFINITY),
        "-Infinity" => Some(f64::NEG_INFINITY),
        _ if float_text_ok(t) => t.parse().ok(),
        _ => None,
    }
}

fn parse_float(t: &str) -> Option<f32> {
    match t {
        "NaN" => Some(f32::NAN),
        "Infinity" | "+Infinity" => Some(f32::INFINITY),
        "-Infinity" => Some(f32::NEG_INFINITY),
        _ if float_text_ok(t) => t.parse().ok(),
        _ => None,
    }
}

/// Like Java's `Float.toString`.
fn java_float_string(f: f32) -> String {
    if f.is_nan() {
        return "NaN".into();
    }
    if f.is_infinite() {
        return if f > 0.0 { "Infinity" } else { "-Infinity" }.into();
    }
    if f == 0.0 {
        return if f.is_sign_negative() { "-0.0" } else { "0.0" }.into();
    }
    if (1e-3..1e7).contains(&f.abs()) {
        let s = format!("{f}");
        return if s.contains('.') { s } else { format!("{s}.0") };
    }
    let s = format!("{f:e}");
    let (mantissa, exp) = s.split_once('e').unwrap_or((&s, "0"));
    let mantissa = if mantissa.contains('.') {
        mantissa.to_string()
    } else {
        format!("{mantissa}.0")
    };
    format!("{mantissa}E{exp}")
}

/// `new BigDecimal(t).toString()`.
fn big_decimal(t: &str) -> Option<String> {
    let (neg, rest) = match t.as_bytes().first() {
        Some(b'-') => (true, &t[1..]),
        Some(b'+') => (false, &t[1..]),
        _ => (false, t),
    };
    let (mantissa, exp) = match rest.find(['e', 'E']) {
        Some(i) => {
            let e = &rest[i + 1..];
            let digits = e.strip_prefix(['+', '-']).unwrap_or(e);
            if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            (&rest[..i], e.parse::<i64>().ok()?)
        }
        None => (rest, 0),
    };
    let (int, frac) = mantissa.split_once('.').unwrap_or((mantissa, ""));
    if int.len() + frac.len() == 0 || !int.bytes().chain(frac.bytes()).all(|b| b.is_ascii_digit()) {
        return None;
    }
    let all = format!("{int}{frac}");
    let coeff = match all.trim_start_matches('0') {
        "" => "0",
        c => c,
    };
    let scale = i64::try_from(frac.len()).ok()?.checked_sub(exp)?;
    if scale.unsigned_abs() > i32::MAX as u64 {
        return None;
    }
    let len = i64::try_from(coeff.len()).ok()?;
    let adjusted = len - 1 - scale;
    let sign = if neg && coeff != "0" { "-" } else { "" };
    let body = if scale == 0 {
        coeff.to_string()
    } else if scale > 0 && adjusted >= -6 {
        let scale = scale as usize;
        if coeff.len() > scale {
            let (a, b) = coeff.split_at(coeff.len() - scale);
            format!("{a}.{b}")
        } else {
            format!("0.{}{coeff}", "0".repeat(scale - coeff.len()))
        }
    } else {
        let (first, others) = coeff.split_at(1);
        let point = if others.is_empty() { "" } else { "." };
        let plus = if adjusted > 0 { "+" } else { "" };
        format!("{first}{point}{others}E{plus}{adjusted}")
    };
    Some(format!("{sign}{body}"))
}

// ----- dates ------------------------------------------------------------------------------------

fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

fn civil_from_days(z: i64) -> (i64, i64, i64) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (if m <= 2 { y + 1 } else { y }, m, d)
}

fn days_in_month(y: i64, m: i64) -> i64 {
    match m {
        2 if (y % 4 == 0 && y % 100 != 0) || y % 400 == 0 => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

/// `n` ASCII digits at `i`.
fn digits(b: &[u8], i: usize, n: usize) -> Option<i64> {
    let part = b.get(i..i + n)?;
    if !part.iter().all(u8::is_ascii_digit) {
        return None;
    }
    part.iter()
        .try_fold(0i64, |a, d| Some(a * 10 + i64::from(d - b'0')))
}

/// `YYYY-MM-DD` as days since 1970-01-01.
fn date_days(b: &[u8]) -> Option<i64> {
    if b.get(4) != Some(&b'-') || b.get(7) != Some(&b'-') {
        return None;
    }
    let (y, m, d) = (digits(b, 0, 4)?, digits(b, 5, 2)?, digits(b, 8, 2)?);
    ((1..=12).contains(&m) && (1..=days_in_month(y, m)).contains(&d))
        .then(|| days_from_civil(y, m, d))
}

/// A `date` value as seconds since the epoch (midnight UTC).
fn parse_date(t: &str) -> Option<i64> {
    let b = t.as_bytes();
    if b.len() != 10 {
        return None;
    }
    date_days(b).map(|d| d * 86_400)
}

/// A `date-time` value (ISO local date-time and a required offset) as seconds since the epoch.
fn parse_date_time(text: &str) -> Option<i64> {
    let text = text.replace(":59:60", ":59:59");
    let b = text.as_bytes();
    let days = date_days(b.get(..10)?)?;
    if !matches!(b.get(10), Some(b'T' | b't')) {
        return None;
    }
    let (h, m) = (digits(b, 11, 2)?, digits(b, 14, 2)?);
    if b.get(13) != Some(&b':') || h > 23 || m > 59 {
        return None;
    }
    let mut i = 16;
    let mut s = 0;
    if b.get(i) == Some(&b':') {
        s = digits(b, i + 1, 2)?;
        if s > 59 {
            return None;
        }
        i += 3;
        if b.get(i) == Some(&b'.') {
            let n = b[i + 1..].iter().take_while(|c| c.is_ascii_digit()).count();
            if !(1..=9).contains(&n) {
                return None;
            }
            i += 1 + n;
        }
    }
    let offset = match b.get(i)? {
        b'Z' if i + 1 == b.len() => 0,
        sign @ (b'+' | b'-') => {
            let hh = digits(b, i + 1, 2)?;
            let rest = &b[i + 3..];
            let mm = match rest {
                [] => 0,
                [b':', ..] if rest.len() == 3 => digits(rest, 1, 2)?,
                [_, _] => digits(rest, 0, 2)?,
                _ => return None,
            };
            if hh > 18 || mm > 59 || (hh == 18 && mm > 0) {
                return None;
            }
            let secs = hh * 3600 + mm * 60;
            if *sign == b'-' {
                -secs
            } else {
                secs
            }
        }
        _ => return None,
    };
    Some(days * 86_400 + h * 3600 + m * 60 + s - offset)
}

/// `Date.toString()` in GMT.
fn java_date_string(epoch: i64) -> String {
    const DAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let days = epoch.div_euclid(86_400);
    let secs = epoch.rem_euclid(86_400);
    let (y, m, d) = civil_from_days(days);
    format!(
        "{} {} {:02} {:02}:{:02}:{:02} GMT {}",
        DAYS[(days + 4).rem_euclid(7) as usize],
        MONTHS[(m - 1) as usize],
        d,
        secs / 3600,
        secs % 3600 / 60,
        secs % 60,
        y
    )
}

// ----- response ---------------------------------------------------------------------------------

/// Fails on a number the server's JSON coder refuses (beyond 64 bits).
fn check_longs(v: &Value, field: &str) -> Res {
    match v {
        Value::Number(n) if n.is_u64() && n.as_i64().is_none() => {
            let t = n.to_string();
            Err(FlowError::service(format!(
                "com.wm.util.coder.InvalidDatatypeException: [ISC.0076.9018] Numeric value ({t}) for field {field} is outside the range for long numbers. Long numbers must be within the range of -9223372036854775808 to 9223372036854775807. Error:java.lang.NumberFormatException: For input string: \"{t}\""
            )))
        }
        Value::Array(a) => a.iter().try_for_each(|e| check_longs(e, field)),
        Value::Object(m) => m.iter().try_for_each(|(k, e)| check_longs(e, k)),
        _ => Ok(()),
    }
}

/// The JSON answer as the server's JSON coder shows it, typed by `param`.
fn read_json(bytes: &[u8], param: Option<&Param>, rad: &Descriptor) -> Result<Value, FlowError> {
    let mut doc: Value = serde_json::from_slice(bytes).map_err(|e| {
        FlowError::service(format!(
            "com.fasterxml.jackson.core.JsonParseException: {e}"
        ))
    })?;
    check_longs(&doc, "$rootValue")?;
    let Some(param) = param else {
        return Ok(wrap_root(doc));
    };
    if let Some(props) = props_of(param, rad) {
        return Ok(match doc {
            Value::Object(ref mut m) => {
                format_obj(m, props, rad)?;
                doc
            }
            Value::Array(ref mut items) if items.iter().all(|e| e.is_null() || e.is_object()) => {
                for e in items.iter_mut() {
                    if let Value::Object(m) = e {
                        format_obj(m, props, rad)?;
                    }
                }
                doc
            }
            other => wrap_root(other),
        });
    }
    match doc {
        Value::Array(items) => items
            .iter()
            .map(|e| root_value(e, param.kind))
            .collect::<Result<_, _>>()
            .map(Value::Array),
        Value::Object(_) => Ok(doc),
        scalar => root_value(&scalar, param.kind),
    }
}

/// How the server's JSON coder shows a document that is not an object.
fn wrap_root(doc: Value) -> Value {
    match doc {
        Value::Object(_) => doc,
        Value::Array(_) => json!({ "$rootArray": doc }),
        scalar => json!({ "$rootValue": scalar }),
    }
}

/// A root value or root array element of a primitive schema.
fn root_value(v: &Value, kind: Kind) -> Result<Value, FlowError> {
    if v.is_null() || !(kind.numeric() || matches!(kind, Kind::Bool | Kind::Date | Kind::DateTime))
    {
        return Ok(v.clone());
    }
    let t = match v {
        Value::String(_) | Value::Number(_) | Value::Bool(_) => to_text(v),
        _ => return Ok(v.clone()),
    };
    let t = trim_java(&t);
    match kind {
        Kind::Bool => Ok(Value::Bool(t.eq_ignore_ascii_case("true"))),
        Kind::Date | Kind::DateTime => {
            if to_text(v).is_empty() {
                return Ok(Value::Null);
            }
            date_value(&to_text(v), kind)
                .ok_or_else(|| {
                    FlowError::service(format!(
                        "java.time.format.DateTimeParseException: Text '{}' could not be parsed at index 0",
                        to_text(v)
                    ))
                })
                .map(Value::String)
        }
        k => parse_kind(t, k)
            .map(num_value)
            .ok_or_else(|| nfe(number_message(t, k))),
    }
}

fn date_value(t: &str, kind: Kind) -> Option<String> {
    let secs = if kind == Kind::Date {
        parse_date(t)?
    } else {
        parse_date_time(t)?
    };
    Some(java_date_string(secs))
}

fn num_value(n: Num) -> Value {
    match n {
        Num::Int(s) => s
            .parse::<i64>()
            .map_or_else(|_| Value::String(s), Value::from),
        Num::Dec(s) => Value::String(s),
        Num::Dbl(f) => double_value(f),
        Num::Flt(f) if f.is_finite() => format!("{f}")
            .parse::<f64>()
            .map_or(Value::Null, double_value),
        Num::Flt(f) => Value::String(java_float_string(f)),
    }
}

fn double_value(f: f64) -> Value {
    serde_json::Number::from_f64(f)
        .map_or_else(|| Value::String(java_double_string(f)), Value::Number)
}

/// Types the fields of `obj` that `props` declares; the others stay as they are.
fn format_obj(obj: &mut Map<String, Value>, props: &[Param], rad: &Descriptor) -> Res {
    for p in props {
        if let Some(v) = obj.get_mut(&p.name) {
            format_field(v, p, rad)?;
        }
    }
    Ok(())
}

fn format_field(v: &mut Value, p: &Param, rad: &Descriptor) -> Res {
    match p.kind {
        Kind::Ref | Kind::Object => {
            let replace = p.kind == Kind::Ref;
            let Some(props) = props_of(p, rad) else {
                return Ok(());
            };
            match v {
                Value::Object(m) => format_obj(m, props, rad),
                Value::Array(items) if items.iter().all(|e| e.is_null() || e.is_object()) => {
                    for e in items.iter_mut() {
                        if let Value::Object(m) = e {
                            format_obj(m, props, rad)?;
                        }
                    }
                    Ok(())
                }
                _ => {
                    if replace {
                        *v = if p.array { json!([]) } else { Value::Null };
                    }
                    Ok(())
                }
            }
        }
        Kind::Any | Kind::File => Ok(()),
        _ => {
            if v.is_null() {
                return Ok(());
            }
            let converted = typed_field(v, p).ok_or_else(|| invalid_input(v, &p.name))?;
            *v = converted;
            Ok(())
        }
    }
}

/// The text of a scalar as Java would print its value.
fn scalar_text(v: &Value) -> Option<String> {
    match v {
        Value::String(_) | Value::Number(_) | Value::Bool(_) => Some(to_text(v)),
        _ => None,
    }
}

fn typed_field(v: &Value, p: &Param) -> Option<Value> {
    if p.array {
        return match v {
            Value::Array(items) => items
                .iter()
                .map(|e| {
                    if e.is_null() {
                        Some(Value::Null)
                    } else {
                        typed_element(&scalar_text(e)?, p.kind, false)
                    }
                })
                .collect::<Option<_>>()
                .map(Value::Array),
            other => java_split(&scalar_text(other)?, p.sep)
                .into_iter()
                .map(|s| typed_element(s, p.kind, true))
                .collect::<Option<_>>()
                .map(Value::Array),
        };
    }
    let t = scalar_text(v)?;
    if p.kind == Kind::Str {
        return Some(Value::String(t));
    }
    let t = trim_java(&t);
    if t.is_empty() {
        return Some(Value::Null);
    }
    typed_element(t, p.kind, false)
}

/// One element: `split` is on when the text comes from a split text (trimmed there).
fn typed_element(t: &str, kind: Kind, split: bool) -> Option<Value> {
    let trimmed = trim_java(t);
    match kind {
        Kind::Str => Some(Value::String(t.to_string())),
        Kind::Bool => Some(Value::Bool(trimmed.eq_ignore_ascii_case("true"))),
        Kind::Date | Kind::DateTime => {
            let t = if split { trimmed } else { t };
            if t.is_empty() {
                Some(Value::Null)
            } else {
                date_value(t, kind).map(Value::String)
            }
        }
        k => parse_kind(trimmed, k).map(num_value),
    }
}

fn invalid_input(v: &Value, name: &str) -> FlowError {
    let shown = match v {
        Value::Number(n) => match (n.as_i64(), n.as_u64()) {
            (Some(i), _) => group_digits(&i.to_string()),
            (None, Some(u)) => group_digits(&u.to_string()),
            _ => message_double(n.as_f64().unwrap_or(f64::NAN)),
        },
        other => to_text(other),
    };
    FlowError::service(format!(
        "com.wm.util.coder.InvalidDatatypeException: Invalid input \"{shown}\" for param \"{name}\""
    ))
}

/// Thousands separators in a number written with an optional sign.
fn group_digits(int: &str) -> String {
    let (sign, digits) = match int.strip_prefix('-') {
        Some(d) => ("-", d),
        None => ("", int),
    };
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    format!("{sign}{out}")
}

/// A double the way `MessageFormat` shows it: grouping, at most three decimals.
fn message_double(f: f64) -> String {
    if f.is_nan() {
        return "NaN".into();
    }
    if f.is_infinite() {
        return if f > 0.0 { "\u{221e}" } else { "-\u{221e}" }.into();
    }
    let s = format!("{:.3}", f.abs());
    let (int, frac) = s.split_once('.').unwrap_or((&s, ""));
    let frac = frac.trim_end_matches('0');
    let grouped = group_digits(int);
    let sign = if f < 0.0 && (int != "0" || !frac.is_empty()) {
        "-"
    } else {
        ""
    };
    if frac.is_empty() {
        format!("{sign}{grouped}")
    } else {
        format!("{sign}{grouped}.{frac}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell as Cell;

    type Seen = Rc<Cell<Vec<Value>>>;

    const SWAGGER: &str = r##"{
      "swagger": "2.0",
      "info": {"title": "t", "version": "1"},
      "paths": {
        "/pets/{id}": {
          "get": {
            "parameters": [{"name": "id", "in": "path", "required": true, "type": "string"}],
            "responses": {
              "200": {"description": "ok", "schema": {"$ref": "#/definitions/Pet"}},
              "404": {"description": "nf", "schema": {"$ref": "#/definitions/Err"},
                      "headers": {"X-Rate": {"type": "integer"}, "X-Flag": {"type": "boolean"}, "X-Missing": {"type": "string"}}},
              "default": {"description": "other", "schema": {"$ref": "#/definitions/Err"}}
            }
          }
        },
        "/pets": {
          "get": {
            "parameters": [
              {"name": "tags", "in": "query", "type": "array", "items": {"type": "string"}},
              {"name": "limit", "in": "query", "type": "integer"},
              {"name": "X-Trace", "in": "header", "type": "string"}
            ],
            "responses": {"200": {"description": "ok", "schema": {"type": "array", "items": {"$ref": "#/definitions/Pet"}}}}
          },
          "post": {
            "parameters": [{"name": "body", "in": "body", "schema": {"$ref": "#/definitions/Pet"}}],
            "responses": {"201": {"description": "created", "schema": {"$ref": "#/definitions/Pet"}}}
          }
        },
        "/count": {"get": {"responses": {"200": {"description": "ok", "schema": {"type": "integer"}}}}},
        "/names": {"get": {"responses": {"200": {"description": "ok", "schema": {"type": "array", "items": {"type": "integer"}}}}}},
        "/free": {"get": {"responses": {"200": {"description": "ok"}}}},
        "/form": {
          "post": {
            "consumes": ["application/x-www-form-urlencoded"],
            "parameters": [
              {"name": "a", "in": "formData", "type": "string"},
              {"name": "arr", "in": "formData", "type": "array", "items": {"type": "string"}}
            ],
            "responses": {"200": {"description": "ok"}}
          }
        }
      },
      "definitions": {
        "Err": {"type": "object", "properties": {"message": {"type": "string"}, "code": {"type": "integer", "format": "int32"}}},
        "Owner": {"type": "object", "properties": {"id": {"type": "integer", "format": "int32"}}},
        "Pet": {"type": "object", "properties": {
          "id": {"type": "integer", "format": "int64"},
          "name": {"type": "string"},
          "price": {"type": "number"},
          "weight": {"type": "number", "format": "double"},
          "alive": {"type": "boolean"},
          "born": {"type": "string", "format": "date-time"},
          "day": {"type": "string", "format": "date"},
          "tags": {"type": "array", "items": {"type": "string"}},
          "scores": {"type": "array", "items": {"type": "integer", "format": "int32"}},
          "owner": {"$ref": "#/definitions/Owner"},
          "friends": {"type": "array", "items": {"$ref": "#/definitions/Owner"}}
        }}
      }
    }"##;

    fn configured() {
        let doc: Value = serde_json::from_str(SWAGGER).unwrap();
        configure(&json!({"pets:api": doc})).unwrap();
    }

    fn b64(text: &str) -> String {
        textutil::base64_encode(text.as_bytes(), false)
    }

    /// Installs a host that answers with `(status, content type, body)` and records the requests.
    fn host_with(answer: impl Fn(&Value) -> (u64, Value, String) + 'static) -> Seen {
        let seen: Seen = Rc::default();
        let log = seen.clone();
        crate::host::set_http_hook(Some(Box::new(move |req| {
            let v: Value = serde_json::from_str(req).unwrap();
            log.borrow_mut().push(v.clone());
            let (status, headers, body) = answer(&v);
            Ok(json!({
                "status": status,
                "statusMessage": "M",
                "headers": headers,
                "body": b64(&body),
            })
            .to_string())
        })));
        seen
    }

    fn json_answer(status: u64, body: &str) -> (u64, Value, String) {
        (
            status,
            json!([["Content-Type", "application/json;charset=UTF-8"]]),
            body.to_string(),
        )
    }

    fn pipe(extra: Value) -> Value {
        let mut p = json!({"radName": "pets:api", "scheme": "http", "host": "h:1"});
        p.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        p
    }

    fn run(extra: Value) -> (Result<(), FlowError>, Value) {
        configured();
        let mut p = pipe(extra);
        let r = call("pub.client:restClient", &mut p);
        (r, p)
    }

    fn header<'a>(req: &'a Value, name: &str) -> Option<&'a str> {
        req["headers"].as_array().unwrap().iter().find_map(|h| {
            (h[0].as_str().unwrap().eq_ignore_ascii_case(name)).then(|| h[1].as_str().unwrap())
        })
    }

    fn body_of(req: &Value) -> String {
        match req["body"].as_str() {
            Some(b) => String::from_utf8(textutil::base64_decode(b)).unwrap(),
            None => String::new(),
        }
    }

    fn fails(extra: Value) -> String {
        run(extra).0.unwrap_err().message
    }

    #[test]
    fn checks_come_in_the_servers_order() {
        host_with(|_| json_answer(200, "{}"));
        let get = json!({"httpMethod": "GET", "path": "/count"});
        assert_eq!(fails(json!({})), "HTTP Method not provided/found.");
        assert_eq!(
            fails(json!({"httpMethod": "foo"})),
            "java.lang.IllegalArgumentException: No enum constant com.wm.lang.ns.rsd.RESTOperationType.FOO"
        );
        assert_eq!(
            fails(json!({"httpMethod": "get", "radName": "nope"})),
            "RAD not found."
        );
        assert_eq!(
            fails(json!({"httpMethod": "get", "radName": ""})),
            "RAD not found."
        );
        assert_eq!(
            fails(json!({"httpMethod": "get", "host": ""})),
            "[ISS.0086.9249] Missing Parameter: Hostname"
        );
        assert_eq!(
            fails(json!({"httpMethod": "get", "scheme": ""})),
            "Scheme HTTP/HTTPS required."
        );
        assert_eq!(
            fails(json!({"httpMethod": "get", "path": "/nope"})),
            "Operations not found for path: /nope"
        );
        assert_eq!(
            fails(json!({"httpMethod": "post", "path": "/count"})),
            "405 POST Method Not Allowed for path: /count"
        );
        let mut bad_scheme = get.clone();
        bad_scheme["scheme"] = json!("ftp");
        assert_eq!(
            fails(bad_scheme),
            "java.lang.IllegalArgumentException: No enum constant io.swagger.models.Scheme.FTP"
        );
        assert!(
            fails(json!({"httpMethod": "get", "path": "/count", "scheme": "wss"}))
                .contains("not supported")
        );
        assert_eq!(
            fails(json!({"httpMethod": "get", "path": "/pets/{id}"})),
            "[ISS.0086.9249] Missing Parameter: id"
        );
        assert_eq!(
            fails(
                json!({"httpMethod": "get", "path": "/pets/{id}", "params": {"path": {"id": ""}}})
            ),
            "[ISS.0086.9249] Missing Parameter: id"
        );
    }

    #[test]
    fn path_is_encoded_and_query_is_sorted_and_normalised() {
        let seen = host_with(|_| json_answer(200, "{}"));
        run(
            json!({"httpMethod": "get", "path": "/pets/{id}", "basePath": "/v1",
            "params": {"path": {"id": " a b/c "}}}),
        )
        .0
        .unwrap();
        run(json!({"httpMethod": "get", "path": "/pets",
            "params": {"query": {"tags": ["x y", null, "a,b"], "limit": 5, "zz": "%41", "skip": null},
                       "header": {"X-Trace": "t1", "Other": ["1", "2"]}}}))
        .0
        .unwrap();
        run(json!({"httpMethod": "get", "path": "/pets", "params": {"query": {"limit": null}}}))
            .0
            .unwrap();
        let seen = seen.borrow();
        assert_eq!(seen[0]["url"], "http://h:1/v1/pets/a+b%2Fc");
        assert_eq!(seen[0]["method"], "GET");
        assert_eq!(header(&seen[0], "Content-Type"), Some("application/json"));
        assert_eq!(header(&seen[0], "Accept"), Some("application/json"));
        assert!(seen[0]["body"].is_null());
        assert_eq!(
            seen[1]["url"],
            "http://h:1/pets?limit=5&tags=x+y&&tags=a%2Cb&zz=A"
        );
        assert_eq!(header(&seen[1], "X-Trace"), Some("t1"));
        assert_eq!(header(&seen[1], "Other"), Some("1,2"));
        assert_eq!(seen[2]["url"], "http://h:1/pets?");
    }

    #[test]
    fn consumes_and_produces_set_the_headers() {
        let seen = host_with(|_| json_answer(200, "{}"));
        run(
            json!({"httpMethod": "post", "path": "/pets", "consumes": "text/plain",
            "produces": "application/vnd.x", "body": {"id": 1}}),
        )
        .0
        .unwrap();
        let seen = seen.borrow();
        assert_eq!(header(&seen[0], "Content-Type"), Some("text/plain"));
        assert_eq!(header(&seen[0], "Accept"), Some("application/vnd.x"));
        assert_eq!(body_of(&seen[0]), "");
        assert_eq!(header(&seen[0], "Content-Length"), Some("0"));
    }

    #[test]
    fn body_is_typed_by_the_descriptor() {
        let seen = host_with(|_| json_answer(201, "{}"));
        run(json!({"httpMethod": "POST", "path": "/pets", "body": {
            "id": " 7 ", "name": 5, "price": "3.10", "weight": "7", "alive": "TRUE",
            "born": "not checked", "tags": "a,b", "scores": ["1", " 2"], "owner": {"id": "3"},
            "friends": [{"id": "4"}, null], "extra": {"a": [1, "x"]}, "none": null}}))
        .0
        .unwrap();
        run(json!({"httpMethod": "POST", "path": "/pets", "body": {
            "id": "", "alive": "maybe", "owner": "x", "scores": "5", "weight": "1e7"}}))
        .0
        .unwrap();
        let seen = seen.borrow();
        assert_eq!(
            body_of(&seen[0]),
            r#"{"id":7,"name":5,"price":3.10,"weight":7.0,"alive":true,"born":"not checked","tags":"a,b","scores":[1,2],"owner":{"id":3},"friends":[{"id":4},null],"extra":{"a":[1,"x"]},"none":null}"#
        );
        assert_eq!(
            body_of(&seen[1]),
            r#"{"id":null,"alive":false,"owner":null,"scores":[5],"weight":1.0E7}"#
        );
    }

    #[test]
    fn body_errors_and_scalars() {
        let seen = host_with(|_| json_answer(201, "{}"));
        for (body, text) in [
            (
                json!({"id": "x"}),
                "java.lang.NumberFormatException: For input string: \"x\"",
            ),
            (
                json!({"scores": "3000000000"}),
                "For input string: \"3000000000\"",
            ),
            (json!({"scores": ""}), "For input string: \"\""),
            (json!({"owner": {"id": "7.5"}}), "For input string: \"7.5\""),
        ] {
            let e = fails(json!({"httpMethod": "POST", "path": "/pets", "body": body}));
            assert!(e.contains(text), "{body}: {e}");
        }
        for body in [json!("q\"x"), json!(5), json!(true)] {
            run(json!({"httpMethod": "POST", "path": "/pets", "body": body}))
                .0
                .unwrap();
        }
        run(json!({"httpMethod": "POST", "path": "/pets", "body": [{"id": "1"}, {"id": 2}]}))
            .0
            .unwrap();
        let seen = seen.borrow();
        assert_eq!(body_of(&seen[0]), "\"q\"x\"");
        assert_eq!(body_of(&seen[1]), "\"5\"");
        assert_eq!(body_of(&seen[2]), "\"true\"");
        assert_eq!(body_of(&seen[3]), r#"[{"id":1},{"id":2}]"#);
    }

    #[test]
    fn xml_requests_and_a_content_encoding_header_are_refused() {
        host_with(|_| json_answer(200, "{}"));
        let e = fails(
            json!({"httpMethod": "POST", "path": "/pets", "consumes": "application/xml", "body": {"id": 1}}),
        );
        assert!(e.contains("XML request bodies"), "{e}");
        let e = fails(
            json!({"httpMethod": "POST", "path": "/pets", "body": {"id": 1},
            "params": {"header": {"Content-Encoding": "gzip"}}}),
        );
        assert!(e.contains("Content-Encoding"), "{e}");
    }

    #[test]
    fn form_data_is_sorted_and_not_encoded() {
        let seen = host_with(|_| json_answer(200, "{}"));
        run(json!({"httpMethod": "POST", "path": "/form", "consumes": "application/x-www-form-urlencoded",
            "params": {"formData": {"arr": ["p", "q"], "a": "x y", "n": 5}}, "body": {"ignored": 1}}))
        .0
        .unwrap();
        let seen = seen.borrow();
        assert_eq!(body_of(&seen[0]), "a=x y&arr=p&arr=q&n=5");
        assert_eq!(
            header(&seen[0], "Content-Type"),
            Some("application/x-www-form-urlencoded")
        );
    }

    #[test]
    fn auth_types() {
        let seen = host_with(|_| json_answer(200, "{}"));
        let get = |auth: Value, params: Value| {
            run(json!({"httpMethod": "get", "path": "/pets", "auth": auth, "params": params}))
        };
        get(
            json!({"type": "basic", "username": "u", "password": "p"}),
            json!({}),
        )
        .0
        .unwrap();
        get(json!({"type": "OAuth2", "token": "tk"}), json!({}))
            .0
            .unwrap();
        get(
            json!({"type": "apiKey", "apiKey": {"in": "header", "name": "X-Key", "value": "k1"}}),
            json!({}),
        )
        .0
        .unwrap();
        get(
            json!({"type": "apiKey", "apiKey": {"in": "query", "name": "key", "value": "k2"}}),
            json!({"query": {"limit": 1}}),
        )
        .0
        .unwrap();
        get(json!({"type": "NONE"}), json!({})).0.unwrap();
        get(
            json!({"type": "basic_&_apiKey", "username": "u", "password": "p",
            "apiKey": {"in": "header", "name": "X-Key", "value": "k"}}),
            json!({}),
        )
        .0
        .unwrap();
        {
            let seen = seen.borrow();
            assert_eq!(header(&seen[0], "Authorization"), Some("Basic dTpw"));
            assert_eq!(header(&seen[1], "Authorization"), Some("Bearer tk"));
            assert_eq!(header(&seen[2], "X-Key"), Some("k1"));
            // The real server appends "name=value&" without a separator; so does this runtime.
            assert_eq!(seen[3]["url"], "http://h:1/pets?limit=1key=k2&");
            assert_eq!(header(&seen[4], "Authorization"), None);
            assert_eq!(header(&seen[5], "Authorization"), Some("Basic dTpw"));
            assert_eq!(header(&seen[5], "X-Key"), Some("k"));
        }
        for (auth, text) in [
            (json!({"username": "u"}), "Missing Parameter: authtype"),
            (
                json!({"type": "basic", "username": "u"}),
                "Missing Parameter: Username/Password",
            ),
            (
                json!({"type": "oauth2", "token": ""}),
                "Missing Parameter: OAuth token",
            ),
            (
                json!({"type": "apiKey", "apiKey": {"in": "header", "name": "n", "value": ""}}),
                "Missing Parameter: API key",
            ),
            (
                json!({"type": "digest"}),
                "Wrong Authentication type provided",
            ),
        ] {
            let e = get(auth.clone(), json!({})).0.unwrap_err().message;
            assert!(e.ends_with(text), "{auth}: {e}");
        }
    }

    #[test]
    fn response_is_typed_by_the_descriptor() {
        host_with(|_| {
            json_answer(
                200,
                r#"{"id":9007199254740993,"name":5,"price":"3.10","weight":7,"alive":"yes","born":"2026-01-02T03:04:05+0530",
                    "day":"2026-12-31","tags":"a, b","scores":[1,null,3],"owner":{"id":"7","zz":1},"friends":null,
                    "extra":"e","code":"200"}"#,
            )
        });
        let (r, p) =
            run(json!({"httpMethod": "get", "path": "/pets/{id}", "params": {"path": {"id": 1}}}));
        r.unwrap();
        assert_eq!(p["code"], "200");
        assert_eq!(p["phrase"], "M");
        assert!(p.get("headers").is_none());
        assert!(p.get("header").is_none());
        let want = json!({"id": 9007199254740993_i64, "name": "5", "price": "3.10", "weight": 7.0,
            "alive": false, "born": "Thu Jan 01 21:34:05 GMT 2026", "day": "Thu Dec 31 00:00:00 GMT 2026",
            "tags": ["a", " b"], "scores": [1, null, 3], "owner": {"id": 7, "zz": 1}, "friends": [],
            "extra": "e", "code": "200"});
        assert_eq!(p["response"], want);
    }

    #[test]
    fn response_selection_headers_and_statuses() {
        host_with(|req| {
            let code: u64 = req["url"]
                .as_str()
                .unwrap()
                .rsplit('/')
                .next()
                .unwrap()
                .parse()
                .unwrap();
            (
                code,
                json!([
                    ["content-type", "application/json"],
                    ["X-Rate", "5"],
                    ["x-flag", "TRUE"]
                ]),
                format!(r#"{{"message":"m{code}","code":"{code}"}}"#),
            )
        });
        let at = |code: u32| {
            run(
                json!({"httpMethod": "get", "path": "/pets/{id}", "params": {"path": {"id": code}}}),
            )
        };
        let (r, p) = at(404);
        r.unwrap();
        assert_eq!(
            p["headers"],
            json!({"X-Rate": 5, "X-Flag": true, "X-Missing": null})
        );
        assert_eq!(p["response"], json!({"message": "m404", "code": 404}));
        let (r, p) = at(409);
        r.unwrap();
        assert!(p.get("headers").is_none());
        assert_eq!(p["response"], json!({"message": "m409", "code": 409}));
        assert!(at(401).0.unwrap_err().message.contains("[ISC.0064.9314]"));
        assert!(at(503).0.unwrap_err().message.contains("[ISC.0064.9324]"));
    }

    #[test]
    fn response_roots() {
        let answer = Rc::new(Cell::new(String::new()));
        let a = answer.clone();
        host_with(move |_| json_answer(200, &a.borrow()));
        let get = |path: &str, body: &str| {
            *answer.borrow_mut() = body.to_string();
            let (r, p) = run(json!({"httpMethod": "get", "path": path}));
            r.map(|_| p["response"].clone())
        };
        assert_eq!(
            get("/pets", r#"[{"id":"1"},null,{"id":2}]"#).unwrap(),
            json!([{"id": 1}, null, {"id": 2}])
        );
        assert_eq!(get("/pets", "[]").unwrap(), json!([]));
        assert_eq!(get("/pets", "5").unwrap(), json!({"$rootValue": 5}));
        assert_eq!(get("/count", " 42 ").unwrap(), json!(42));
        assert_eq!(get("/count", r#""7""#).unwrap(), json!(7));
        assert_eq!(get("/names", r#"[1,"2"]"#).unwrap(), json!([1, 2]));
        assert_eq!(get("/free", r#"{"a":1}"#).unwrap(), json!({"a": 1}));
        assert_eq!(get("/free", "[1]").unwrap(), json!({"$rootArray": [1]}));
        assert_eq!(get("/free", "null").unwrap(), json!({"$rootValue": null}));
        assert_eq!(get("/free", "").unwrap(), Value::Null);
        assert!(get("/count", r#""x""#)
            .unwrap_err()
            .message
            .contains("For input string: \"x\""));
        assert!(get("/free", "{oops")
            .unwrap_err()
            .message
            .contains("JsonParseException"));
        assert!(get("/free", r#"{"n":12345678901234567890}"#)
            .unwrap_err()
            .message
            .contains("[ISC.0076.9018]"));
    }

    #[test]
    fn only_application_json_is_read() {
        let kind = Rc::new(Cell::new(String::new()));
        let k = kind.clone();
        host_with(move |_| {
            let headers = match k.borrow().as_str() {
                "" => json!([]),
                t => json!([["Content-Type", t]]),
            };
            (200, headers, r#"{"id":"1"}"#.to_string())
        });
        for (ctype, read) in [
            ("application/json", true),
            ("application/json;charset=x", true),
            ("application/json ; charset=x", false),
            ("", false),
            ("text/plain", false),
            ("application/vnd.api+json", false),
            ("APPLICATION/JSON", false),
        ] {
            *kind.borrow_mut() = ctype.to_string();
            let (r, p) = run(
                json!({"httpMethod": "get", "path": "/pets/{id}", "params": {"path": {"id": 1}}}),
            );
            r.unwrap();
            assert_eq!(
                p["response"],
                if read { json!({"id": 1}) } else { Value::Null },
                "{ctype}"
            );
        }
        *kind.borrow_mut() = "application/xml".into();
        let e = fails(
            json!({"httpMethod": "get", "path": "/pets/{id}", "params": {"path": {"id": 1}}}),
        );
        assert!(e.contains("XML responses"), "{e}");
    }

    #[test]
    fn invalid_input_names_the_value_and_the_param() {
        host_with(|_| json_answer(200, r#"{"id":7.5,"scores":[3000000000]}"#));
        let e = fails(
            json!({"httpMethod": "get", "path": "/pets/{id}", "params": {"path": {"id": 1}}}),
        );
        assert_eq!(
            e,
            "com.wm.util.coder.InvalidDatatypeException: Invalid input \"7.5\" for param \"id\""
        );
        host_with(|_| json_answer(200, r#"{"scores":[3000000000]}"#));
        let e = fails(
            json!({"httpMethod": "get", "path": "/pets/{id}", "params": {"path": {"id": 1}}}),
        );
        assert!(e.contains("param \"scores\""), "{e}");
        assert_eq!(group_digits("-3000000000"), "-3,000,000,000");
        assert_eq!(message_double(7.0), "7");
        assert_eq!(message_double(1234567.8916), "1,234,567.892");
        assert_eq!(message_double(-0.0004), "0");
    }

    #[test]
    fn configure_checks_the_documents() {
        for (doc, text) in [
            (json!([]), "must be an object"),
            (json!({"a": {"openapi": "3.0.0", "paths": {}}}), "OpenAPI 3"),
            (
                json!({"a": {"swagger": "1.2", "paths": {}}}),
                "\"swagger\": \"2.0\"",
            ),
            (json!({"a": {"swagger": "2.0"}}), "no \"paths\""),
            (
                json!({"": {"swagger": "2.0", "paths": {}}}),
                "empty radName",
            ),
            (
                json!({"a": {"swagger": "2.0", "paths": {"/x": {"get": {"parameters": [{"name": "p", "in": "cookie"}]}}}}}),
                "unsupported \"in\"",
            ),
            (
                json!({"a": {"swagger": "2.0", "paths": {"/x": {"get": {"responses": {"200": {"schema": {"$ref": "http://x/y"}}}}}}}}),
                "only #/definitions/",
            ),
        ] {
            let e = configure(&doc).unwrap_err();
            assert!(e.message.contains(text), "{doc}: {}", e.message);
        }
        configure(&json!({})).unwrap();
        assert_eq!(fails_unconfigured(), "RAD not found.");
    }

    fn fails_unconfigured() -> String {
        let mut p = pipe(json!({"httpMethod": "get"}));
        call("pub.client:restClient", &mut p).unwrap_err().message
    }

    #[test]
    fn parameter_and_response_references_resolve() {
        let doc = json!({"swagger": "2.0",
            "parameters": {"Id": {"name": "id", "in": "path", "type": "integer"}},
            "responses": {"Ok": {"description": "ok", "schema": {"type": "integer"}}},
            "paths": {"/x/{id}": {"parameters": [{"$ref": "#/parameters/Id"}],
                "get": {"responses": {"200": {"$ref": "#/responses/Ok"}}}}}});
        configure(&json!({"r": doc})).unwrap();
        host_with(|_| json_answer(200, r#""12""#));
        let mut p = json!({"radName": "r", "scheme": "https", "host": "h", "httpMethod": "get",
            "path": "/x/{id}", "params": {"path": {"id": 4}}});
        call("pub.client:restClient", &mut p).unwrap();
        assert_eq!(p["response"], 12);
    }

    #[test]
    fn java_number_forms() {
        assert_eq!(big_decimal("3.10").as_deref(), Some("3.10"));
        assert_eq!(big_decimal("1e3").as_deref(), Some("1E+3"));
        assert_eq!(big_decimal("0.0000001").as_deref(), Some("1E-7"));
        assert_eq!(big_decimal("0.000001").as_deref(), Some("0.000001"));
        assert_eq!(big_decimal("-0.00").as_deref(), Some("0.00"));
        assert_eq!(big_decimal("12.5e1").as_deref(), Some("125"));
        assert_eq!(
            big_decimal("12345678901234567890.5").as_deref(),
            Some("12345678901234567890.5")
        );
        assert_eq!(big_decimal("+007").as_deref(), Some("7"));
        assert_eq!(big_decimal("1e"), None);
        assert_eq!(big_decimal("."), None);
        assert_eq!(big_int("-0").as_deref(), Some("0"));
        assert_eq!(big_int("+0012").as_deref(), Some("12"));
        assert_eq!(big_int("1.5"), None);
        assert_eq!(java_float_string(16_777_217.0), "1.6777216E7");
        assert_eq!(java_float_string(0.1), "0.1");
        assert_eq!(java_float_string(2.0), "2.0");
        assert!(parse_double("NaN").unwrap().is_nan());
        assert_eq!(parse_double("1e3"), Some(1000.0));
        assert_eq!(parse_double("inf"), None);
        assert_eq!(parse_double("0x10"), None);
        assert_eq!(java_split("1,2,,", ","), vec!["1", "2"]);
        assert_eq!(java_split("", ","), vec![""]);
        assert!(java_split(",", ",").is_empty());
    }

    #[test]
    fn dates_follow_java_time() {
        let t = |s: &str| parse_date_time(s).map(java_date_string);
        assert_eq!(
            t("2026-01-02T03:04:05Z").as_deref(),
            Some("Fri Jan 02 03:04:05 GMT 2026")
        );
        assert_eq!(
            t("2026-01-02T03:04:05.5+0530").as_deref(),
            Some("Thu Jan 01 21:34:05 GMT 2026")
        );
        assert_eq!(
            t("2026-01-02T03:04:05-05").as_deref(),
            Some("Fri Jan 02 08:04:05 GMT 2026")
        );
        assert_eq!(
            t("2026-01-02T03:04+01:00").as_deref(),
            Some("Fri Jan 02 02:04:00 GMT 2026")
        );
        assert_eq!(
            t("2026-01-02T23:59:60Z").as_deref(),
            Some("Fri Jan 02 23:59:59 GMT 2026")
        );
        assert_eq!(
            t("2026-01-02t03:04:05Z").as_deref(),
            Some("Fri Jan 02 03:04:05 GMT 2026")
        );
        for bad in [
            "2026-01-02T03:04:05",
            "2026-01-02 03:04:05Z",
            "2026-1-2T03:04:05Z",
            "2026-02-30T00:00:00Z",
            "2026-01-02T24:00:00Z",
            "2026-01-02T03:04:05z",
            "2026-01-02T03:04:05+19",
            "",
            "x",
        ] {
            assert!(t(bad).is_none(), "{bad}");
        }
        let d = |s: &str| parse_date(s).map(java_date_string);
        assert_eq!(
            d("2026-12-31").as_deref(),
            Some("Thu Dec 31 00:00:00 GMT 2026")
        );
        assert_eq!(
            d("2024-02-29").as_deref(),
            Some("Thu Feb 29 00:00:00 GMT 2024")
        );
        assert!(d("2026-02-29").is_none());
        assert!(d("2026-01-02T00:00:00Z").is_none());
        assert_eq!(java_date_string(0), "Thu Jan 01 00:00:00 GMT 1970");
        assert_eq!(java_date_string(-1), "Wed Dec 31 23:59:59 GMT 1969");
    }
}
