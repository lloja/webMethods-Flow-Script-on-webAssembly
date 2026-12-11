//! The HTTP response services of `pub.flow`: `setHTTPResponse` and the deprecated `setResponse`,
//! `setResponse2`, `setResponseCode`, `setResponseHeader` and `setResponseHeaders`.
//!
//! On Integration Server they change the response of the HTTP request that runs the service.
//! This runtime has no connection, so they record the response for the host: [`take`] returns it
//! after a run, and `run()` adds it to its result as `"response"`. `server.cjs` applies it to the
//! HTTP reply (status line, headers and, when a body was set, the body instead of the JSON result).
//!
//! Behaviour was checked on Integration Server 11.1 by calling the services directly and reading
//! the HTTP reply. What the server does, and this module copies:
//! - A body (`responseString`, else `responseBytes`, else `responseStream`) replaces the whole
//!   reply; without `contentType` the reply keeps its own `Content-Type`. `contentType` with
//!   `encoding` gives `<contentType>; charset=<encoding>`, and the text is encoded with it.
//! - `setResponse` also reads the old names `string`, `response` and `bytes`.
//! - `responseCode` must be a number; a code the server has no phrase for (anything outside its
//!   list of 36) needs a `reasonPhrase` in `setHTTPResponse` and none in `setResponseCode`.
//! - `Allow`, `Connection`, `Content-Length`, `WWW-Authenticate` and `Upgrade` cannot be set.
//!   Setting a header again replaces the earlier value. A header without name or value is
//!   skipped. `setResponseHeaders` and `setHTTPResponse` take `headers` as a list of
//!   `fieldName` / `fieldValue` documents; anything else is ignored.
//! - `setHTTPResponse` refuses `Content-Type` in `headers` together with `contentType`, and
//!   `contentType` or `encoding` without a body.
//!
//! Differences: the status code must be 200 to 599 (a code outside it breaks the status line on
//! the server or cannot be sent by Node); header names and values are checked for characters an
//! HTTP header cannot hold; at most 100 headers; a body is limited like generated text;
//! `responseStreamTransferEncoding` is accepted and ignored; the `Content-Length` of the reply is
//! always set by the host. A service call that fails changes nothing.

use std::cell::RefCell;

use serde_json::{json, Map, Value};

use crate::error::FlowError;
use crate::services::{check_generated_size, list, s, Res};
use crate::textutil;

/// Most header fields a run can set.
const MAX_HEADERS: usize = 100;

/// Header fields an application cannot set.
const FORBIDDEN: [&str; 5] = [
    "allow",
    "connection",
    "content-length",
    "www-authenticate",
    "upgrade",
];

/// The reason phrases Integration Server knows. A code in this list needs no `reasonPhrase`.
const PHRASES: [(u16, &str); 36] = [
    (200, "OK"),
    (201, "Created"),
    (202, "Accepted"),
    (203, "Non-Authoritative Information"),
    (204, "No Content"),
    (205, "Reset Content"),
    (206, "Partial Content"),
    (300, "Multiple Choices"),
    (301, "Moved Permanently"),
    (302, "Found"),
    (303, "See Other"),
    (304, "Not Modified"),
    (305, "Use Proxy"),
    (307, "Temporary Redirect"),
    (400, "Bad Request"),
    (401, "Unauthorized"),
    (402, "Payment Required"),
    (403, "Forbidden"),
    (404, "Not Found"),
    (405, "Method Not Allowed"),
    (406, "Not Acceptable"),
    (407, "Proxy Authentication Required"),
    (408, "Request Time-out"),
    (409, "Conflict"),
    (410, "Gone"),
    (411, "Length Required"),
    (412, "Precondition Failed"),
    (413, "Request Entity Too Large"),
    (414, "Request-URI Too Large"),
    (415, "Unsupported Media Type"),
    (416, "Requested range not satisfiable"),
    (417, "Expectation Failed"),
    (500, "Internal Server Error"),
    (501, "Not Implemented"),
    (502, "Bad Gateway"),
    (503, "Service Unavailable"),
];

/// What the services have set so far in this run.
#[derive(Clone, Default)]
struct Response {
    used: bool,
    code: Option<u16>,
    reason: Option<String>,
    /// Header fields except `Content-Type`, in the order they were first set.
    headers: Vec<(String, String)>,
    content_type: Option<String>,
    body: Option<Vec<u8>>,
}

thread_local! {
    static STATE: RefCell<Response> = RefCell::new(Response::default());
}

/// Forgets the response of the previous run.
pub fn reset() {
    STATE.with(|st| *st.borrow_mut() = Response::default());
}

/// The response the services set during this run, or `None` when none was set:
/// `{"statusCode", "reasonPhrase", "headers": {name: value}, "contentType", "body"}`, where
/// `body` is base64 and every key is present only when it was set.
pub fn take() -> Option<Value> {
    let r = STATE.with(|st| std::mem::take(&mut *st.borrow_mut()));
    if !r.used {
        return None;
    }
    let mut out = Map::new();
    if let Some(code) = r.code {
        out.insert("statusCode".into(), json!(code));
    }
    if let Some(reason) = r.reason {
        out.insert("reasonPhrase".into(), json!(reason));
    }
    let mut headers = Map::new();
    for (name, value) in r.headers {
        headers.insert(name, Value::String(value));
    }
    if !headers.is_empty() {
        out.insert("headers".into(), Value::Object(headers));
    }
    if let Some(ct) = r.content_type {
        out.insert("contentType".into(), json!(ct));
    }
    if let Some(body) = r.body {
        out.insert("body".into(), json!(textutil::base64_encode(&body, false)));
    }
    Some(Value::Object(out))
}

/// Runs a service on a copy of the response and keeps the copy only when the service succeeds.
fn update(f: impl FnOnce(&mut Response) -> Res) -> Res {
    STATE.with(|st| {
        let mut staged = st.borrow().clone();
        f(&mut staged)?;
        staged.used = true;
        *st.borrow_mut() = staged;
        Ok(())
    })
}

/// Dispatches the response services.
pub fn call(name: &str, p: &mut Value) -> Res {
    match name {
        "pub.flow:setResponseCode" => update(|r| {
            let code = s(p, "responseCode");
            if code.is_empty() {
                return Err(missing_code());
            }
            let n = parse_code(&code)?;
            r.code = Some(n);
            r.reason = Some(reason_for(n, &s(p, "reasonPhrase"))?);
            Ok(())
        }),
        "pub.flow:setResponseHeader" => {
            update(|r| set_header(r, &s(p, "fieldName"), &s(p, "fieldValue")))
        }
        "pub.flow:setResponseHeaders" => update(|r| set_headers(r, &list(p, "headers"))),
        "pub.flow:setResponse" => update(|r| {
            let text = first_text(p, &["responseString", "string", "response"]);
            let bytes = first_present(p, &["responseBytes", "bytes"]);
            if text.is_none() && bytes.is_none() {
                return Err(FlowError::service(
                    "[ISS.0086.9288] Either \"responseString\" or \"responseBytes\" must be supplied",
                ));
            }
            let body = body_bytes(text, bytes, None, &s(p, "encoding"))?;
            set_body(r, body, &s(p, "contentType"), &s(p, "encoding"))
        }),
        "pub.flow:setResponse2" => update(|r| {
            let body = body_of(p)?.ok_or_else(missing_body)?;
            set_body(r, body, &s(p, "contentType"), &s(p, "encoding"))
        }),
        "pub.flow:setHTTPResponse" => match p.get("httpResponse") {
            Some(h) if h.is_object() => update(|r| set_http_response(r, h)),
            // The server ignores a call without the document.
            _ => Ok(()),
        },
        other => Err(FlowError::service(format!("{other} has no implementation"))),
    }
}

fn missing_code() -> FlowError {
    FlowError::service("[ISS.0086.9026] Missing required parameter: responseCode")
}

fn missing_body() -> FlowError {
    FlowError::service(
        "[ISS.0086.9333] \"responseString\" or \"responseBytes\" or \"responseStream\" must be supplied",
    )
}

/// The status code in `text`, as `Integer.parseInt` would read it, within what can be sent.
fn parse_code(text: &str) -> Result<u16, FlowError> {
    let n: i64 = text
        .parse()
        .map_err(|_| FlowError::service(format!("For input string: \"{text}\"")))?;
    if !(200..=599).contains(&n) {
        return Err(FlowError::service(format!(
            "Unsupported HTTP status code {n}: it must be from 200 to 599"
        )));
    }
    Ok(n as u16)
}

/// The reason phrase to send: the one given, else the standard one. A code without a standard
/// phrase gets an empty one.
fn reason_for(code: u16, given: &str) -> Result<String, FlowError> {
    if !given.is_empty() {
        if given.chars().any(|c| c.is_control()) {
            return Err(FlowError::service(
                "The reason phrase holds a control character",
            ));
        }
        return Ok(given.to_string());
    }
    Ok(PHRASES
        .iter()
        .find(|(c, _)| *c == code)
        .map_or(String::new(), |(_, phrase)| (*phrase).to_string()))
}

/// Sets one header field. A field without name or value is skipped.
fn set_header(r: &mut Response, name: &str, value: &str) -> Res {
    if name.is_empty() || value.is_empty() {
        return Ok(());
    }
    if FORBIDDEN.contains(&name.to_ascii_lowercase().as_str()) {
        return Err(FlowError::service(format!(
            "[ISS.0086.9287] Applications cannot set the \"{name}\" field in the HTTP response header."
        )));
    }
    let valid_name = name
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || "!#$%&'*+-.^_`|~".contains(c));
    if !valid_name || value.chars().any(|c| c.is_control() && c != '\t') {
        return Err(FlowError::service(format!(
            "Invalid HTTP header field: \"{name}\""
        )));
    }
    if name.eq_ignore_ascii_case("content-type") {
        r.content_type = Some(value.to_string());
        return Ok(());
    }
    let entry = (name.to_string(), value.to_string());
    if let Some(existing) = r
        .headers
        .iter_mut()
        .find(|(n, _)| n.eq_ignore_ascii_case(name))
    {
        *existing = entry;
    } else if r.headers.len() >= MAX_HEADERS {
        return Err(FlowError::service(format!(
            "at most {MAX_HEADERS} header fields can be set"
        )));
    } else {
        r.headers.push(entry);
    }
    Ok(())
}

/// Sets the header fields of a list of `fieldName` / `fieldValue` documents.
fn set_headers(r: &mut Response, headers: &[Value]) -> Res {
    for h in headers {
        set_header(r, &s(h, "fieldName"), &s(h, "fieldValue"))?;
    }
    Ok(())
}

/// The first of `names` that holds a value, as text.
fn first_text(p: &Value, names: &[&str]) -> Option<String> {
    first_present(p, names).map(crate::value::to_text)
}

fn first_present<'a>(p: &'a Value, names: &[&str]) -> Option<&'a Value> {
    names
        .iter()
        .find_map(|n| p.get(*n).filter(|v| !v.is_null()))
}

/// The body: text (encoded with `encoding`), else bytes, else the rest of a stream.
fn body_bytes(
    text: Option<String>,
    bytes: Option<&Value>,
    stream: Option<&Value>,
    encoding: &str,
) -> Result<Vec<u8>, FlowError> {
    let body = if let Some(text) = text {
        textutil::encode_text(&text, encoding)?
    } else if let Some(b) = bytes {
        if !b.is_array() {
            return Err(FlowError::service(
                "[ISS.0086.9616] Invalid Input type for responseBytes; byte[] is expected.",
            ));
        }
        textutil::value_to_bytes(b)?
    } else if let Some(s) = stream {
        crate::iostreams::take_rest(Some(s))?
            .ok_or_else(|| FlowError::service("responseStream is not an input stream"))?
    } else {
        Vec::new()
    };
    check_generated_size(body.len())?;
    Ok(body)
}

/// The body in the inputs `responseString`, `responseBytes` or `responseStream`, if there is one.
fn body_of(p: &Value) -> Result<Option<Vec<u8>>, FlowError> {
    let text = first_text(p, &["responseString"]);
    let bytes = first_present(p, &["responseBytes"]);
    let stream = first_present(p, &["responseStream"]);
    if text.is_none() && bytes.is_none() && stream.is_none() {
        return Ok(None);
    }
    body_bytes(text, bytes, stream, &s(p, "encoding")).map(Some)
}

/// Sets the body and, when `content_type` is given, the `Content-Type` (with the charset).
fn set_body(r: &mut Response, body: Vec<u8>, content_type: &str, encoding: &str) -> Res {
    r.body = Some(body);
    if !content_type.is_empty() {
        r.content_type = Some(with_charset(content_type, encoding)?);
    }
    Ok(())
}

fn with_charset(content_type: &str, encoding: &str) -> Result<String, FlowError> {
    let ct = if encoding.is_empty() {
        content_type.to_string()
    } else {
        format!("{content_type}; charset={encoding}")
    };
    if ct.chars().any(|c| c.is_control() && c != '\t') {
        return Err(FlowError::service(
            "The content type holds a control character",
        ));
    }
    Ok(ct)
}

/// `setHTTPResponse`: everything is in the document `h`, the input `httpResponse`.
fn set_http_response(r: &mut Response, h: &Value) -> Res {
    let code = s(h, "responseCode");
    let phrase = s(h, "reasonPhrase");
    if code.is_empty() && !phrase.is_empty() {
        return Err(missing_code());
    }
    if !code.is_empty() {
        // Any code the server has no phrase for, a number or not, needs a `reasonPhrase`; with
        // one, it must still be a number.
        let known = code
            .parse::<u16>()
            .ok()
            .filter(|n| PHRASES.iter().any(|(c, _)| c == n));
        let n =
            match known {
                Some(n) => n,
                None if phrase.is_empty() => return Err(FlowError::service(
                    "[ISS.0086.9614] A custom response code is specified without a reason phrase.",
                )),
                None => parse_code(&code)?,
            };
        r.code = Some(n);
        r.reason = Some(reason_for(n, &phrase)?);
    }
    let had_content_type = r.content_type.clone();
    let header_list = list(h, "headers");
    set_headers(r, &header_list)?;
    let content_type = s(h, "contentType");
    let encoding = s(h, "encoding");
    let header_sets_type = header_list.iter().any(|f| {
        s(f, "fieldName").eq_ignore_ascii_case("content-type") && !s(f, "fieldValue").is_empty()
    });
    if header_sets_type && !content_type.is_empty() {
        r.content_type = had_content_type;
        return Err(FlowError::service(
            "[ISS.0086.9615] The Content-Type header is specified more than once.",
        ));
    }
    match body_of(h)? {
        Some(body) => set_body(r, body, &content_type, &encoding)?,
        None if !content_type.is_empty() || !encoding.is_empty() => return Err(missing_body()),
        None => {}
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::services;

    fn run(name: &str, mut p: Value) -> Result<Value, FlowError> {
        let mut logs = Vec::new();
        services::call(name, &mut p, None, &mut logs).expect("supported")?;
        Ok(p)
    }

    fn fail(name: &str, p: Value) -> String {
        run(name, p).unwrap_err().message
    }

    fn body_text(r: &Value) -> String {
        let b = r["body"].as_str().unwrap();
        String::from_utf8(textutil::base64_decode(b)).unwrap()
    }

    #[test]
    fn nothing_set_means_no_response() {
        reset();
        run("pub.math:addInts", json!({"num1": "1", "num2": "2"})).unwrap();
        assert!(take().is_none());
        // The server ignores setHTTPResponse without the document.
        run("pub.flow:setHTTPResponse", json!({})).unwrap();
        assert!(take().is_none());
    }

    #[test]
    fn response_code_uses_the_standard_phrase_or_none() {
        reset();
        run("pub.flow:setResponseCode", json!({"responseCode": "404"})).unwrap();
        let r = take().unwrap();
        assert_eq!(r["statusCode"], 404);
        assert_eq!(r["reasonPhrase"], "Not Found");
        run("pub.flow:setResponseCode", json!({"responseCode": "299"})).unwrap();
        assert_eq!(take().unwrap()["reasonPhrase"], "");
        run(
            "pub.flow:setResponseCode",
            json!({"responseCode": "201", "reasonPhrase": "Made"}),
        )
        .unwrap();
        assert_eq!(take().unwrap()["reasonPhrase"], "Made");
    }

    #[test]
    fn response_code_errors() {
        reset();
        assert_eq!(
            fail("pub.flow:setResponseCode", json!({})),
            "[ISS.0086.9026] Missing required parameter: responseCode"
        );
        assert_eq!(
            fail("pub.flow:setResponseCode", json!({"responseCode": "abc"})),
            "For input string: \"abc\""
        );
        assert!(
            fail("pub.flow:setResponseCode", json!({"responseCode": "99"})).contains("200 to 599")
        );
        assert!(take().is_none());
    }

    #[test]
    fn headers_replace_and_skip_incomplete_fields() {
        reset();
        run(
            "pub.flow:setResponseHeader",
            json!({"fieldName": "X-A", "fieldValue": "1"}),
        )
        .unwrap();
        run(
            "pub.flow:setResponseHeader",
            json!({"fieldName": "x-a", "fieldValue": "2"}),
        )
        .unwrap();
        run("pub.flow:setResponseHeader", json!({"fieldName": "X-B"})).unwrap();
        run(
            "pub.flow:setResponseHeaders",
            json!({"headers": [
                {"fieldName": "X-D", "fieldValue": "1"},
                {"fieldName": "X-D", "fieldValue": "2"},
                {"fieldName": "X-E"}
            ]}),
        )
        .unwrap();
        // A plain document is not a list of fields: ignored.
        run(
            "pub.flow:setResponseHeaders",
            json!({"headers": {"X-F": "1"}}),
        )
        .unwrap();
        run(
            "pub.flow:setResponseHeader",
            json!({"fieldName": "Content-Type", "fieldValue": "text/x-q"}),
        )
        .unwrap();
        let r = take().unwrap();
        assert_eq!(r["headers"], json!({"x-a": "2", "X-D": "2"}));
        assert_eq!(r["contentType"], "text/x-q");
    }

    #[test]
    fn forbidden_and_invalid_headers() {
        reset();
        for name in [
            "Allow",
            "connection",
            "Content-Length",
            "WWW-Authenticate",
            "Upgrade",
        ] {
            let msg = fail(
                "pub.flow:setResponseHeader",
                json!({"fieldName": name, "fieldValue": "x"}),
            );
            assert_eq!(
                msg,
                format!(
                    "[ISS.0086.9287] Applications cannot set the \"{name}\" field in the HTTP response header."
                )
            );
        }
        assert!(fail(
            "pub.flow:setResponseHeader",
            json!({"fieldName": "X-A", "fieldValue": "a\r\nSet-Cookie: x=1"})
        )
        .contains("Invalid HTTP header"));
        assert!(fail(
            "pub.flow:setResponseHeader",
            json!({"fieldName": "X A", "fieldValue": "a"})
        )
        .contains("Invalid HTTP header"));
        assert!(take().is_none());
    }

    #[test]
    fn at_most_100_headers() {
        reset();
        for i in 0..MAX_HEADERS {
            run(
                "pub.flow:setResponseHeader",
                json!({"fieldName": format!("X-{i}"), "fieldValue": "v"}),
            )
            .unwrap();
        }
        assert!(fail(
            "pub.flow:setResponseHeader",
            json!({"fieldName": "X-new", "fieldValue": "v"})
        )
        .contains("at most 100"));
        // Replacing an existing field is fine.
        run(
            "pub.flow:setResponseHeader",
            json!({"fieldName": "X-0", "fieldValue": "w"}),
        )
        .unwrap();
        reset();
    }

    #[test]
    fn set_response_sets_a_body_and_a_content_type() {
        reset();
        run(
            "pub.flow:setResponse",
            json!({"responseString": "hi", "contentType": "text/plain"}),
        )
        .unwrap();
        let r = take().unwrap();
        assert_eq!(body_text(&r), "hi");
        assert_eq!(r["contentType"], "text/plain");
        // Old names, and the string wins over the bytes.
        run(
            "pub.flow:setResponse",
            json!({"string": "old", "bytes": [66]}),
        )
        .unwrap();
        let r = take().unwrap();
        assert_eq!(body_text(&r), "old");
        assert!(r.get("contentType").is_none());
        // Bytes alone; an encoding is used for the text and added to the content type.
        run("pub.flow:setResponse", json!({"responseBytes": [104, 105]})).unwrap();
        assert_eq!(body_text(&take().unwrap()), "hi");
        run(
            "pub.flow:setResponse",
            json!({"responseString": "h\u{e9}", "contentType": "text/plain", "encoding": "ISO-8859-1"}),
        )
        .unwrap();
        let r = take().unwrap();
        assert_eq!(r["body"], "aOk=");
        assert_eq!(r["contentType"], "text/plain; charset=ISO-8859-1");
        // An empty string is still a body.
        run("pub.flow:setResponse", json!({"responseString": ""})).unwrap();
        assert_eq!(take().unwrap()["body"], "");
    }

    #[test]
    fn set_response_needs_a_body() {
        reset();
        assert_eq!(
            fail("pub.flow:setResponse", json!({})),
            "[ISS.0086.9288] Either \"responseString\" or \"responseBytes\" must be supplied"
        );
        assert_eq!(
            fail("pub.flow:setResponse2", json!({})),
            "[ISS.0086.9333] \"responseString\" or \"responseBytes\" or \"responseStream\" must be supplied"
        );
        assert!(fail(
            "pub.flow:setResponse",
            json!({"responseString": "x", "encoding": "BOGUS"})
        )
        .contains("BOGUS"));
        assert!(take().is_none());
    }

    #[test]
    fn set_response2_reads_a_stream() {
        reset();
        let stream =
            run("pub.io:bytesToStream", json!({"bytes": [104, 105]})).unwrap()["stream"].clone();
        run(
            "pub.flow:setResponse2",
            json!({"responseStream": stream, "responseStreamTransferEncoding": "chunked"}),
        )
        .unwrap();
        assert_eq!(body_text(&take().unwrap()), "hi");
        assert!(
            fail("pub.flow:setResponse2", json!({"responseStream": "text"}))
                .contains("not an input stream")
        );
        reset();
    }

    #[test]
    fn set_http_response_sets_everything() {
        reset();
        run(
            "pub.flow:setHTTPResponse",
            json!({"httpResponse": {
                "responseCode": "202", "reasonPhrase": "Taken",
                "headers": [{"fieldName": "X-H", "fieldValue": "v"}],
                "responseString": "body", "contentType": "text/plain", "encoding": "UTF-8"
            }}),
        )
        .unwrap();
        let r = take().unwrap();
        assert_eq!(r["statusCode"], 202);
        assert_eq!(r["reasonPhrase"], "Taken");
        assert_eq!(r["headers"], json!({"X-H": "v"}));
        assert_eq!(r["contentType"], "text/plain; charset=UTF-8");
        assert_eq!(body_text(&r), "body");
        // Content-Type through the headers; code only.
        run(
            "pub.flow:setHTTPResponse",
            json!({"httpResponse": {
                "responseString": "b",
                "headers": [{"fieldName": "Content-Type", "fieldValue": "text/x-h"}]
            }}),
        )
        .unwrap();
        assert_eq!(take().unwrap()["contentType"], "text/x-h");
        run(
            "pub.flow:setHTTPResponse",
            json!({"httpResponse": {"responseCode": "404"}}),
        )
        .unwrap();
        let r = take().unwrap();
        assert_eq!(r["reasonPhrase"], "Not Found");
        assert!(r.get("body").is_none());
    }

    #[test]
    fn set_http_response_errors() {
        reset();
        let doc = |d: Value| json!({"httpResponse": d});
        assert_eq!(
            fail(
                "pub.flow:setHTTPResponse",
                doc(json!({"responseCode": "299"}))
            ),
            "[ISS.0086.9614] A custom response code is specified without a reason phrase."
        );
        assert_eq!(
            fail(
                "pub.flow:setHTTPResponse",
                doc(json!({"responseCode": "abc"}))
            ),
            "[ISS.0086.9614] A custom response code is specified without a reason phrase."
        );
        assert_eq!(
            fail(
                "pub.flow:setHTTPResponse",
                doc(json!({"responseCode": "abc", "reasonPhrase": "x"}))
            ),
            "For input string: \"abc\""
        );
        assert_eq!(
            fail(
                "pub.flow:setHTTPResponse",
                doc(json!({"reasonPhrase": "Only"}))
            ),
            "[ISS.0086.9026] Missing required parameter: responseCode"
        );
        assert_eq!(
            fail(
                "pub.flow:setHTTPResponse",
                doc(json!({"responseString": "b", "contentType": "text/plain",
                    "headers": [{"fieldName": "Content-Type", "fieldValue": "text/x-h"}]}))
            ),
            "[ISS.0086.9615] The Content-Type header is specified more than once."
        );
        assert_eq!(
            fail("pub.flow:setHTTPResponse", doc(json!({"contentType": "text/plain"}))),
            "[ISS.0086.9333] \"responseString\" or \"responseBytes\" or \"responseStream\" must be supplied"
        );
        assert_eq!(
            fail(
                "pub.flow:setHTTPResponse",
                doc(json!({"responseBytes": "text"}))
            ),
            "[ISS.0086.9616] Invalid Input type for responseBytes; byte[] is expected."
        );
        assert!(fail(
            "pub.flow:setHTTPResponse",
            doc(json!({"headers": [{"fieldName": "Connection", "fieldValue": "close"}]}))
        )
        .contains("9287"));
        // A custom code with a phrase is fine; nothing above changed the response.
        assert!(take().is_none());
        run(
            "pub.flow:setHTTPResponse",
            doc(json!({"responseCode": "299", "reasonPhrase": "Odd"})),
        )
        .unwrap();
        assert_eq!(take().unwrap()["statusCode"], 299);
    }

    #[test]
    fn a_failed_call_changes_nothing_and_a_run_starts_clean() {
        reset();
        run("pub.flow:setResponseCode", json!({"responseCode": "201"})).unwrap();
        assert!(fail(
            "pub.flow:setHTTPResponse",
            json!({"httpResponse": {"responseCode": "404", "headers": [{"fieldName": "Allow", "fieldValue": "x"}]}})
        )
        .contains("9287"));
        assert_eq!(take().unwrap()["statusCode"], 201);
        run("pub.flow:setResponseCode", json!({"responseCode": "201"})).unwrap();
        reset();
        assert!(take().is_none());
    }
}
