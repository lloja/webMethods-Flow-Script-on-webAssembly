//! `pub.client:http`: one HTTP request through the host.
//!
//! The interpreter cannot open a socket, so it builds the request the way Integration Server 11.1
//! does and hands each hop to `globalThis.__fslHttpRequest` (see [`crate::host`]). In Node,
//! `http-client.cjs` installs it by default (disable with `FSL_HTTP_CLIENT=0`); the browser
//! playground has none and the service fails there.
//!
//! Host contract, one hop per call, both sides JSON text:
//! - request `{"method": "GET", "url", "headers": [[name, value], ...], "body": base64 | null,
//!   "timeoutMs": n | null, "connectTimeoutMs": n | null, "decompress": bool, "maxBytes": n}`.
//!   The host must not follow redirects, add headers other than `Host`, or check the status.
//! - answer `{"status", "statusMessage", "headers": [[name, value], ...], "body": base64}` or
//!   `{"error": {"class": "java.net.ConnectException", "message": "..."}}`.
//!
//! Behaviour was checked on Integration Server 11.1 (service `pub.client/http` against a local
//! echo server, about 90 calls, 2026-12-14), and is copied here:
//! - `url` missing is `[ISS.0086.9004]`, not starting with `http:` or `https:` (empty too) is
//!   `[ISS.0086.9005]`; `method` missing is `[ISS.0086.9006]`, anything but `get`, `post`, `put`,
//!   `delete`, `head`, `options`, `patch` (any case) is `[ISS.0086.9010]`. The URL is checked first.
//! - The request carries `User-Agent: Mozilla/4.0 [en] (WinNT; I)` and `Connection: close` unless
//!   `headers` sets them (names in any case; `Host` too). A `headers` entry named `Authorization`
//!   beats `auth`. `auth.type` `basic` (any case, and also the default when `type` is missing)
//!   sends `Basic base64(user:pass)` in UTF-8, nothing without `user`, and `null` for a missing
//!   `pass`; `bearer` sends `Bearer <token>`, nothing without `token`; any other type sends nothing.
//! - `data.args` is form encoded (`a=1&b=x+y`), then `&` and `data.string`. With `get` that text is
//!   appended to the URL after a `?`, even when the URL already has a query. With the other
//!   methods it is the body (UTF-8 whatever the charset), `Content-Type` is
//!   `application/x-www-form-urlencoded` unless `headers` sets one (`args` always forces it), and
//!   `Content-Length` is sent for `post`, `put`, `patch` and `delete` (also 0); `head` and
//!   `options` send the content type but no length.
//! - `followRedirect` (default true) follows 301, 302 and 303 with a body-less `get`, 307 and 308
//!   with the same method and body, at most 5 times (`[ISC.0064.9316]`); `encodedURL` is the URL of
//!   the last hop. The fragment of a URL is kept in `encodedURL` and not sent; user info in the URL is
//!   ignored.
//! - 401 raises `[ISC.0064.9314]` and 501 to 599 raise `[ISC.0064.9324]` (the codes are
//!   `com.wm.net.NetException`s) unless `throwExceptionOnHttp401` / `throwExceptionOnHttp501-599`
//!   is `false`. Other statuses, 404 and 500 included, are returned.
//! - `compressionEnabled` `true` decodes a gzip, deflate or brotli body (no `Accept-Encoding` is
//!   sent); otherwise the body stays compressed.
//! - Network failures are `ServiceException`s whose text starts with the Java class name
//!   (`java.net.ConnectException: Connection refused: getsockopt`, `java.net.SocketTimeoutException:
//!   Read timed out`, `Connect timed out`, `java.net.UnknownHostException: <host>`).
//! - Outputs: `encodedURL`; `header` with `lines` (a document of the response headers; a repeated
//!   field keeps the last value), `status` and `statusMessage` as Strings; `body` with `bytes`
//!   (default, and `loadAs` `bytes` in any case) or `stream` (any other `loadAs`, an empty one too).
//!
//! Differences and gaps: `timeout` (read) and `connectTimeout` are milliseconds, a value that is
//! not a positive number is ignored and the host default (60 s) applies; the connection, TLS, proxy
//! and keep-alive settings (`$connectionAlias`, `trustStore`, `hostNameVerification`, `proxyAlias`,
//! ...) are ignored, TLS is checked by the host as usual; a non-String `headers` value is written as
//! text (the server fails with a `ClassCastException`); an `Authorization` header is dropped when a
//! redirect goes to another host; `data.bytes` and `data.stream` are sent as the body (they win over
//! `string` / `args`; not checked, and with `get` also not checked); the URL check for characters
//! `java.net.URI` refuses covers space, controls and `" < > \ ^ ` { | }`; response bodies are limited
//! to 64 MB.

use serde_json::{json, Map, Value};

use crate::error::FlowError;
use crate::services::{flag, s, set, Res};
use crate::value::to_text;
use crate::{host, iostreams, textutil};

const METHODS: [&str; 7] = ["get", "post", "put", "delete", "head", "options", "patch"];
const MAX_REDIRECTS: usize = 5;
const MAX_BODY: usize = 64 * 1024 * 1024;
const USER_AGENT: &str = "Mozilla/4.0 [en] (WinNT; I)";
const FORM: &str = "application/x-www-form-urlencoded";

/// Runs `pub.client:http`.
pub fn call(name: &str, p: &mut Value) -> Res {
    match name {
        "pub.client:http" => http(p),
        _ => Err(FlowError::service(format!("unknown service {name}"))),
    }
}

/// Start of the error text when the host has no HTTP client (the request was never sent).
pub(crate) const NOT_AVAILABLE: &str = "pub.client:http is not available";

/// What [`post_form`] got back from the last hop.
pub(crate) struct Posted {
    pub status: u16,
    pub body: Vec<u8>,
}

/// A `post` of `form` as it is, with the defaults of `pub.client:http` (form content type,
/// redirects, the 401 and 501 to 599 errors). For the services that call `pub.client:http` inside.
pub(crate) fn post_form(url: &str, form: &str) -> Result<Posted, FlowError> {
    let mut pipe = json!({"url": url, "method": "post", "data": {"string": form}});
    http(&mut pipe)?;
    let status = s(&pipe["header"], "status").parse().unwrap_or(0);
    let body = textutil::value_to_bytes(&pipe["body"]["bytes"])?;
    Ok(Posted { status, body })
}

fn iss(code: u32, text: &str) -> FlowError {
    FlowError::service(format!("[ISS.0086.{code}] {text}"))
}

fn net(text: String) -> FlowError {
    FlowError::service(format!("com.wm.net.NetException: {text}"))
}

fn present<'a>(p: &'a Value, name: &str) -> Option<&'a Value> {
    p.get(name).filter(|v| !v.is_null())
}

fn has_header(headers: &[(String, String)], name: &str) -> bool {
    headers.iter().any(|(n, _)| n.eq_ignore_ascii_case(name))
}

/// What one hop answered.
struct Reply {
    status: u16,
    message: String,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl Reply {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(n, _)| n.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }
}

/// A positive number of milliseconds, or `None` (the host default applies).
fn millis(p: &Value, name: &str) -> Option<i64> {
    s(p, name).trim().parse::<i64>().ok().filter(|&n| n > 0)
}

fn http(p: &mut Value) -> Res {
    // ----- inputs
    let mut url = match present(p, "url") {
        None => return Err(iss(9004, "URL is null")),
        Some(v) => to_text(v),
    };
    let lower = url.to_ascii_lowercase();
    if !(lower.starts_with("http:") || lower.starts_with("https:")) {
        return Err(iss(9005, "URL must begin with \"http:\" or \"https:\""));
    }
    let method_text = match present(p, "method") {
        None => return Err(iss(9006, "HTTP method is null")),
        Some(v) => to_text(v),
    };
    let mut method = method_text.to_ascii_lowercase();
    if !METHODS.contains(&method.as_str()) {
        return Err(iss(9010, &format!("invalid HTTP method: {method_text}")));
    }

    // ----- body
    let data = p.get("data").filter(|d| d.is_object()).cloned();
    let field = |name: &str| data.as_ref().and_then(|d| present(d, name)).cloned();
    let args = match field("args") {
        Some(Value::Object(m)) => Some(
            m.iter()
                .map(|(k, v)| {
                    format!(
                        "{}={}",
                        textutil::url_encode(k),
                        textutil::url_encode(&to_text(v))
                    )
                })
                .collect::<Vec<_>>()
                .join("&"),
        ),
        _ => None,
    };
    let string = field("string").map(|v| to_text(&v));
    let text = match (&args, &string) {
        (Some(a), Some(t)) => Some(format!("{a}&{t}")),
        (Some(a), None) => Some(a.clone()),
        (None, Some(t)) => Some(t.clone()),
        (None, None) => None,
    };
    let raw = match field("bytes") {
        Some(b) => Some(textutil::value_to_bytes(&b)?),
        None => iostreams::take_rest(data.as_ref().and_then(|d| d.get("stream")))?,
    };
    let mut body: Vec<u8> = Vec::new();
    if let Some(bytes) = raw {
        body = bytes;
    } else if let Some(t) = text {
        if method == "get" {
            url = format!("{url}?{t}");
        } else {
            body = t.into_bytes();
        }
    }

    // ----- headers
    let mut headers: Vec<(String, String)> = Vec::new();
    if let Some(Value::Object(m)) = p.get("headers") {
        for (k, v) in m {
            if !v.is_null() {
                headers.push((k.clone(), to_text(v)));
            }
        }
    }
    if !has_header(&headers, "User-Agent") {
        headers.insert(0, ("User-Agent".into(), USER_AGENT.into()));
    }
    if !has_header(&headers, "Connection") {
        headers.push(("Connection".into(), "close".into()));
    }
    if !has_header(&headers, "Authorization") {
        if let Some(value) = authorization(p) {
            headers.push(("Authorization".into(), value));
        }
    }
    if method != "get" {
        if args.is_some() {
            headers.retain(|(n, _)| !n.eq_ignore_ascii_case("Content-Type"));
        }
        if !has_header(&headers, "Content-Type") {
            headers.push(("Content-Type".into(), FORM.into()));
        }
    }

    // ----- send, following redirects
    let follow = !s(p, "followRedirect").trim().eq_ignore_ascii_case("false");
    let decompress = flag(p, "compressionEnabled");
    let (read_ms, connect_ms) = (millis(p, "timeout"), millis(p, "connectTimeout"));
    let mut hops = 0;
    let mut send_length = matches!(method.as_str(), "post" | "put" | "patch" | "delete");
    let reply = loop {
        check_uri(&url)?;
        let mut sent = headers.clone();
        if send_length || !body.is_empty() {
            sent.push(("Content-Length".into(), body.len().to_string()));
        }
        let request = json!({
            "method": method.to_ascii_uppercase(),
            "url": url,
            "headers": sent.iter().map(|(n, v)| json!([n, v])).collect::<Vec<_>>(),
            "body": if body.is_empty() { Value::Null } else { json!(textutil::base64_encode(&body, false)) },
            "timeoutMs": read_ms,
            "connectTimeoutMs": connect_ms,
            "decompress": decompress,
            "maxBytes": MAX_BODY,
        });
        let reply = exchange(&request)?;
        let location = reply.header("Location").map(str::to_string);
        let redirect = matches!(reply.status, 301 | 302 | 303 | 307 | 308);
        let (true, true, Some(location)) = (follow, redirect, location) else {
            break reply;
        };
        if hops == MAX_REDIRECTS {
            return Err(net(format!(
                "[ISC.0064.9316] Maximum redirects reached: {MAX_REDIRECTS}"
            )));
        }
        hops += 1;
        let next = resolve(&url, &location);
        if authority(&next) != authority(&url) {
            headers.retain(|(n, _)| !n.eq_ignore_ascii_case("Authorization"));
        }
        url = next;
        if (301..=303).contains(&reply.status) && method != "head" {
            method = "get".into();
            body = Vec::new();
            send_length = false;
        }
    };

    // ----- status checks
    let phrase = if reply.message.is_empty() {
        "unknown"
    } else {
        reply.message.as_str()
    };
    if reply.status == 401
        && !s(p, "throwExceptionOnHttp401")
            .trim()
            .eq_ignore_ascii_case("false")
    {
        return Err(net(format!(
            "[ISC.0064.9314] Authorization Required: {phrase}"
        )));
    }
    if (501..=599).contains(&reply.status)
        && !s(p, "throwExceptionOnHttp501-599")
            .trim()
            .eq_ignore_ascii_case("false")
    {
        return Err(net(format!(
            "[ISC.0064.9324] Server Error: {} {phrase}",
            reply.status
        )));
    }

    // ----- outputs
    let mut lines = Map::new();
    for (n, v) in &reply.headers {
        lines.insert(n.clone(), Value::String(v.clone()));
    }
    let as_bytes = match present(p, "loadAs") {
        None => true,
        Some(v) => to_text(v).eq_ignore_ascii_case("bytes"),
    };
    let body_doc = if as_bytes {
        json!({ "bytes": textutil::bytes_to_value(&reply.body) })
    } else {
        json!({ "stream": iostreams::new_stream(reply.body)? })
    };
    set(p, "encodedURL", Value::String(url))?;
    set(
        p,
        "header",
        json!({
            "lines": lines,
            "status": reply.status.to_string(),
            "statusMessage": reply.message,
        }),
    )?;
    set(p, "body", body_doc)
}

/// The `Authorization` value `auth` asks for, if any.
fn authorization(p: &Value) -> Option<String> {
    let auth = p.get("auth").filter(|a| a.is_object())?;
    let kind =
        present(auth, "type").map_or("basic".to_string(), |t| to_text(t).to_ascii_lowercase());
    match kind.as_str() {
        "basic" => {
            let user = to_text(present(auth, "user")?);
            let pass = present(auth, "pass").map_or("null".to_string(), to_text);
            let raw = format!("{user}:{pass}");
            Some(format!(
                "Basic {}",
                textutil::base64_encode(raw.as_bytes(), false)
            ))
        }
        "bearer" => Some(format!("Bearer {}", to_text(present(auth, "token")?))),
        _ => None,
    }
}

/// Sends one hop to the host and reads its answer.
fn exchange(request: &Value) -> Result<Reply, FlowError> {
    let text = host::http_request(&request.to_string())
        .map_err(|m| FlowError::service(format!("{NOT_AVAILABLE}: {m}")))?;
    let v: Value = serde_json::from_str(&text)
        .map_err(|_| FlowError::service("the HTTP host gave an answer that is not JSON"))?;
    if let Some(e) = v.get("error") {
        let class = e.get("class").map_or("java.io.IOException".into(), to_text);
        let message = e.get("message").map(to_text).unwrap_or_default();
        return Err(FlowError::service(format!("{class}: {message}")));
    }
    let status = v
        .get("status")
        .and_then(Value::as_u64)
        .and_then(|n| u16::try_from(n).ok())
        .ok_or_else(|| FlowError::service("the HTTP host gave no status"))?;
    let headers = match v.get("headers") {
        Some(Value::Array(pairs)) => pairs
            .iter()
            .filter_map(|pair| {
                let pair = pair.as_array()?;
                Some((to_text(pair.first()?), to_text(pair.get(1)?)))
            })
            .collect(),
        _ => Vec::new(),
    };
    let body = textutil::base64_decode(&v.get("body").map(to_text).unwrap_or_default());
    Ok(Reply {
        status,
        message: v.get("statusMessage").map(to_text).unwrap_or_default(),
        headers,
        body,
    })
}

/// `scheme://authority` of a URL without its user info, in lower case.
fn authority(url: &str) -> String {
    let (scheme, rest) = url.split_once("://").unwrap_or(("", url));
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let host = &rest[..end];
    let host = host.rsplit_once('@').map_or(host, |(_, h)| h);
    format!("{scheme}://{host}").to_ascii_lowercase()
}

/// A `Location` value resolved against the URL it came from (dot segments are left to the host).
fn resolve(base: &str, location: &str) -> String {
    let lower = location.to_ascii_lowercase();
    if lower.starts_with("http://") || lower.starts_with("https://") {
        return location.to_string();
    }
    let base = base.split('#').next().unwrap_or(base);
    let scheme_end = base.find("://").map_or(0, |i| i + 3);
    if let Some(rest) = location.strip_prefix("//") {
        return format!("{}//{rest}", &base[..scheme_end - 2]);
    }
    let origin_end = base[scheme_end..]
        .find(['/', '?'])
        .map_or(base.len(), |i| scheme_end + i);
    let (origin, rest) = base.split_at(origin_end);
    let path = rest.split('?').next().unwrap_or("");
    if location.starts_with('/') {
        format!("{origin}{location}")
    } else if location.starts_with('?') {
        format!("{origin}{path}{location}")
    } else if location.starts_with('#') {
        format!("{base}{location}")
    } else {
        let dir = &path[..path.rfind('/').map_or(0, |i| i + 1)];
        let dir = if dir.is_empty() { "/" } else { dir };
        format!("{origin}{dir}{location}")
    }
}

/// Refuses the characters `java.net.URI` refuses, with its message.
fn check_uri(url: &str) -> Res {
    let Some(start) = url.find("://") else {
        return Ok(());
    };
    let mut index = url[..start + 3].encode_utf16().count();
    let mut section = "authority";
    let mut hex_left = 0;
    for c in url[start + 3..].chars() {
        if hex_left > 0 {
            if !c.is_ascii_hexdigit() {
                return Err(malformed(index, url));
            }
            hex_left -= 1;
        } else if c == '%' {
            hex_left = 2;
        } else {
            match c {
                '/' if section == "authority" => section = "path",
                '?' if section == "authority" || section == "path" => section = "query",
                '#' if section != "fragment" => section = "fragment",
                ' ' | '"' | '<' | '>' | '\\' | '^' | '`' | '{' | '|' | '}' => {
                    return Err(illegal(section, index, url))
                }
                c if (c as u32) < 0x20 || c as u32 == 0x7f => {
                    return Err(illegal(section, index, url))
                }
                _ => {}
            }
        }
        index += c.len_utf16();
    }
    if hex_left > 0 {
        return Err(malformed(index.saturating_sub(1), url));
    }
    Ok(())
}

fn illegal(section: &str, index: usize, url: &str) -> FlowError {
    FlowError::service(format!(
        "java.io.IOException: Illegal character in {section} at index {index}: {url}"
    ))
}

fn malformed(index: usize, url: &str) -> FlowError {
    FlowError::service(format!(
        "java.io.IOException: Malformed escape pair at index {index}: {url}"
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::rc::Rc;

    type Seen = Rc<RefCell<Vec<Value>>>;

    /// Installs a host that answers each request with `answer(request)` and records them.
    fn host_with(answer: impl Fn(&Value) -> Value + 'static) -> Seen {
        let seen: Seen = Rc::default();
        let log = seen.clone();
        host::set_http_hook(Some(Box::new(move |req| {
            let v: Value = serde_json::from_str(req).unwrap();
            log.borrow_mut().push(v.clone());
            Ok(answer(&v).to_string())
        })));
        seen
    }

    fn ok(status: u64, message: &str, headers: Value, body: &str) -> Value {
        json!({
            "status": status,
            "statusMessage": message,
            "headers": headers,
            "body": textutil::base64_encode(body.as_bytes(), false),
        })
    }

    fn run(mut pipe: Value) -> (Result<(), FlowError>, Value) {
        let r = call("pub.client:http", &mut pipe);
        (r, pipe)
    }

    fn header<'a>(req: &'a Value, name: &str) -> Option<&'a str> {
        req["headers"].as_array().unwrap().iter().find_map(|h| {
            (h[0].as_str().unwrap().eq_ignore_ascii_case(name)).then(|| h[1].as_str().unwrap())
        })
    }

    #[test]
    fn get_sets_outputs_and_default_headers() {
        let seen = host_with(|_| {
            ok(
                200,
                "OK",
                json!([
                    ["Content-Type", "text/plain"],
                    ["Set-Cookie", "a=1"],
                    ["Set-Cookie", "b=2"]
                ]),
                "hi",
            )
        });
        let (r, p) = run(json!({"url": "http://h/x?a=1", "method": "get"}));
        r.unwrap();
        assert_eq!(p["encodedURL"], "http://h/x?a=1");
        assert_eq!(p["header"]["status"], "200");
        assert_eq!(p["header"]["statusMessage"], "OK");
        assert_eq!(p["header"]["lines"]["Set-Cookie"], "b=2");
        assert_eq!(p["body"]["bytes"], json!([104, 105]));
        let req = &seen.borrow()[0];
        assert_eq!(req["method"], "GET");
        assert_eq!(
            header(req, "User-Agent"),
            Some("Mozilla/4.0 [en] (WinNT; I)")
        );
        assert_eq!(header(req, "Connection"), Some("close"));
        assert_eq!(header(req, "Content-Type"), None);
        assert_eq!(header(req, "Content-Length"), None);
        assert!(req["body"].is_null());
    }

    #[test]
    fn input_errors_come_in_the_servers_order() {
        let cases = [
            (json!({}), "[ISS.0086.9004] URL is null"),
            (json!({"url": ""}), "[ISS.0086.9005]"),
            (
                json!({"url": "ftp://x", "method": "get"}),
                "[ISS.0086.9005]",
            ),
            (
                json!({"url": "http://x"}),
                "[ISS.0086.9006] HTTP method is null",
            ),
            (
                json!({"url": "http://x", "method": "foo"}),
                "[ISS.0086.9010] invalid HTTP method: foo",
            ),
            (json!({"url": "http://x", "method": ""}), "[ISS.0086.9010]"),
        ];
        for (pipe, text) in cases {
            let (r, _) = run(pipe.clone());
            let e = r.unwrap_err();
            assert!(e.message.starts_with(text), "{pipe}: {}", e.message);
        }
    }

    #[test]
    fn post_string_defaults_to_form_content_type_and_length() {
        let seen = host_with(|_| ok(200, "OK", json!([]), ""));
        run(json!({"url": "http://h/", "method": "POST", "data": {"string": "hello"}}))
            .0
            .unwrap();
        let req = &seen.borrow()[0];
        assert_eq!(header(req, "Content-Type"), Some(FORM));
        assert_eq!(header(req, "Content-Length"), Some("5"));
        assert_eq!(req["body"], textutil::base64_encode(b"hello", false));
    }

    #[test]
    fn user_content_type_wins_over_the_default_but_not_over_args() {
        let seen = host_with(|_| ok(200, "OK", json!([]), ""));
        let h = json!({"content-type": "text/plain"});
        run(json!({"url": "http://h/", "method": "post", "headers": h, "data": {"string": "x"}}))
            .0
            .unwrap();
        run(json!({"url": "http://h/", "method": "post", "headers": h, "data": {"args": {"a": "1"}}}))
            .0
            .unwrap();
        let seen = seen.borrow();
        assert_eq!(header(&seen[0], "Content-Type"), Some("text/plain"));
        assert_eq!(header(&seen[1], "Content-Type"), Some(FORM));
    }

    #[test]
    fn args_are_form_encoded_and_string_follows() {
        let seen = host_with(|_| ok(200, "OK", json!([]), ""));
        let data = json!({"args": {"a": "1", "b": "x y"}, "string": "S"});
        run(json!({"url": "http://h/", "method": "post", "data": data}))
            .0
            .unwrap();
        let body = textutil::base64_decode(seen.borrow()[0]["body"].as_str().unwrap());
        assert_eq!(String::from_utf8(body).unwrap(), "a=1&b=x+y&S");
    }

    #[test]
    fn get_appends_data_after_a_question_mark_even_with_a_query() {
        let seen = host_with(|_| ok(200, "OK", json!([]), ""));
        let (r, p) = run(
            json!({"url": "http://h/e?z=9", "method": "get", "data": {"args": {"a": "1"}, "string": "S"}}),
        );
        r.unwrap();
        assert_eq!(p["encodedURL"], "http://h/e?z=9?a=1&S");
        assert_eq!(seen.borrow()[0]["url"], "http://h/e?z=9?a=1&S");
        assert_eq!(header(&seen.borrow()[0], "Content-Type"), None);
    }

    #[test]
    fn content_length_rules_by_method() {
        let seen = host_with(|_| ok(200, "OK", json!([]), ""));
        for m in ["put", "patch", "delete", "options", "head"] {
            run(json!({"url": "http://h/", "method": m})).0.unwrap();
        }
        let seen = seen.borrow();
        for (i, len) in [Some("0"), Some("0"), Some("0"), None, None]
            .into_iter()
            .enumerate()
        {
            assert_eq!(header(&seen[i], "Content-Length"), len, "request {i}");
            assert_eq!(header(&seen[i], "Content-Type"), Some(FORM), "request {i}");
        }
    }

    #[test]
    fn auth_basic_bearer_and_overrides() {
        let seen = host_with(|_| ok(200, "OK", json!([]), ""));
        let url = "http://h/";
        for auth in [
            json!({"type": "basic", "user": "u", "pass": "p"}),
            json!({"user": "u", "pass": "p"}),
            json!({"type": "BASIC", "user": "caf\u{e9}", "pass": "p"}),
            json!({"type": "basic", "user": "u"}),
            json!({"type": "basic", "pass": "p"}),
            json!({"type": "Bearer", "token": "tok"}),
            json!({"type": "bearer"}),
            json!({"type": "zzz", "user": "u", "pass": "p"}),
        ] {
            run(json!({"url": url, "method": "get", "auth": auth}))
                .0
                .unwrap();
        }
        run(json!({"url": url, "method": "get", "auth": {"user": "u", "pass": "p"}, "headers": {"authorization": "Bearer x"}}))
            .0
            .unwrap();
        let got: Vec<Option<String>> = seen
            .borrow()
            .iter()
            .map(|r| header(r, "Authorization").map(str::to_string))
            .collect();
        let want = [
            Some("Basic dTpw"),
            Some("Basic dTpw"),
            Some("Basic Y2Fmw6k6cA=="),
            Some("Basic dTpudWxs"),
            None,
            Some("Bearer tok"),
            None,
            None,
            Some("Bearer x"),
        ];
        assert_eq!(got, want.map(|w| w.map(str::to_string)));
    }

    #[test]
    fn caller_headers_replace_the_defaults() {
        let seen = host_with(|_| ok(200, "OK", json!([]), ""));
        let h = json!({"user-agent": "mine", "Host": "other", "X-N": ""});
        run(json!({"url": "http://h/", "method": "get", "headers": h}))
            .0
            .unwrap();
        let req = &seen.borrow()[0];
        assert_eq!(header(req, "User-Agent"), Some("mine"));
        assert_eq!(header(req, "Host"), Some("other"));
        assert_eq!(header(req, "X-N"), Some(""));
        assert_eq!(
            req["headers"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|h| h[0].as_str().unwrap().eq_ignore_ascii_case("user-agent"))
                .count(),
            1
        );
    }

    #[test]
    fn statuses_that_throw_and_statuses_that_do_not() {
        host_with(|req| {
            let code: u64 = req["url"]
                .as_str()
                .unwrap()
                .rsplit('/')
                .next()
                .unwrap()
                .parse()
                .unwrap();
            let message = match code {
                401 => "Unauthorized",
                404 => "Not Found",
                501 => "Not Implemented",
                599 => "unknown",
                _ => "X",
            };
            ok(code, message, json!([]), "b")
        });
        let call_status = |code: u32, extra: Value| {
            let mut pipe = json!({"url": format!("http://h/{code}"), "method": "get"});
            pipe.as_object_mut()
                .unwrap()
                .extend(extra.as_object().unwrap().clone());
            run(pipe)
        };
        let e = call_status(401, json!({})).0.unwrap_err();
        assert_eq!(
            e.message,
            "com.wm.net.NetException: [ISC.0064.9314] Authorization Required: Unauthorized"
        );
        assert!(
            call_status(401, json!({"throwExceptionOnHttp401": "false"}))
                .0
                .is_ok()
        );
        let e = call_status(501, json!({"throwExceptionOnHttp501-599": "true"}))
            .0
            .unwrap_err();
        assert_eq!(
            e.message,
            "com.wm.net.NetException: [ISC.0064.9324] Server Error: 501 Not Implemented"
        );
        let e = call_status(599, json!({})).0.unwrap_err();
        assert!(e.message.ends_with("Server Error: 599 unknown"));
        assert!(
            call_status(501, json!({"throwExceptionOnHttp501-599": "false"}))
                .0
                .is_ok()
        );
        for code in [404, 500] {
            let (r, p) = call_status(code, json!({}));
            r.unwrap();
            assert_eq!(p["header"]["status"], code.to_string());
        }
    }

    #[test]
    fn redirects_follow_the_servers_rules() {
        let seen = host_with(|req| {
            let url = req["url"].as_str().unwrap();
            match url {
                "http://h/r302" => ok(302, "Found", json!([["Location", "/echo?x=1"]]), ""),
                "http://h/r307" => ok(
                    307,
                    "Temporary Redirect",
                    json!([["location", "dir/next"]]),
                    "",
                ),
                "http://h/loop" => ok(302, "Found", json!([["Location", "/loop"]]), ""),
                _ => ok(200, "OK", json!([]), "end"),
            }
        });
        let post = |url: &str, extra: Value| {
            let mut pipe = json!({"url": url, "method": "post", "data": {"string": "zz"}});
            pipe.as_object_mut()
                .unwrap()
                .extend(extra.as_object().unwrap().clone());
            run(pipe)
        };
        let (r, p) = post("http://h/r302", json!({}));
        r.unwrap();
        assert_eq!(p["encodedURL"], "http://h/echo?x=1");
        {
            let seen = seen.borrow();
            assert_eq!(seen[1]["method"], "GET");
            assert!(seen[1]["body"].is_null());
            assert_eq!(header(&seen[1], "Content-Length"), None);
            assert_eq!(header(&seen[1], "Content-Type"), Some(FORM));
        }
        seen.borrow_mut().clear();
        let (r, p) = post("http://h/r307", json!({}));
        r.unwrap();
        assert_eq!(p["encodedURL"], "http://h/dir/next");
        assert_eq!(seen.borrow()[1]["method"], "POST");
        assert_eq!(header(&seen.borrow()[1], "Content-Length"), Some("2"));
        let (r, p) = post("http://h/r302", json!({"followRedirect": "false"}));
        r.unwrap();
        assert_eq!(p["header"]["status"], "302");
        assert_eq!(p["encodedURL"], "http://h/r302");
        let e = post("http://h/loop", json!({})).0.unwrap_err();
        assert_eq!(
            e.message,
            "com.wm.net.NetException: [ISC.0064.9316] Maximum redirects reached: 5"
        );
    }

    #[test]
    fn authorization_is_not_sent_to_another_host_after_a_redirect() {
        let seen = host_with(|req| match req["url"].as_str().unwrap() {
            "http://a/x" => ok(302, "Found", json!([["Location", "http://b/y"]]), ""),
            _ => ok(200, "OK", json!([]), ""),
        });
        run(
            json!({"url": "http://a/x", "method": "get", "auth": {"type": "bearer", "token": "t"}}),
        )
        .0
        .unwrap();
        assert_eq!(header(&seen.borrow()[0], "Authorization"), Some("Bearer t"));
        assert_eq!(header(&seen.borrow()[1], "Authorization"), None);
    }

    #[test]
    fn resolves_locations() {
        assert_eq!(resolve("http://h:1/a/b?q#f", "/c"), "http://h:1/c");
        assert_eq!(resolve("http://h/a/b?q", "c"), "http://h/a/c");
        assert_eq!(resolve("http://h", "c"), "http://h/c");
        assert_eq!(resolve("https://h/a", "//o/p"), "https://o/p");
        assert_eq!(resolve("http://h/a?q", "?z=1"), "http://h/a?z=1");
        assert_eq!(resolve("http://h/a", "https://o/"), "https://o/");
    }

    #[test]
    fn load_as_picks_bytes_or_stream() {
        host_with(|_| ok(200, "OK", json!([]), "abc"));
        for (load_as, bytes) in [
            (None, true),
            (Some("BYTES"), true),
            (Some("stream"), false),
            (Some("zzz"), false),
            (Some(""), false),
        ] {
            let mut pipe = json!({"url": "http://h/", "method": "get"});
            if let Some(l) = load_as {
                pipe["loadAs"] = json!(l);
            }
            let (r, p) = run(pipe);
            r.unwrap();
            assert_eq!(p["body"].get("bytes").is_some(), bytes, "{load_as:?}");
            assert_eq!(p["body"].get("stream").is_some(), !bytes, "{load_as:?}");
        }
    }

    #[test]
    fn a_stream_body_reads_back_the_bytes() {
        host_with(|_| ok(200, "OK", json!([]), "abc"));
        let (r, mut p) = run(json!({"url": "http://h/", "method": "get", "loadAs": "stream"}));
        r.unwrap();
        let rest = iostreams::take_rest(p["body"].get("stream"))
            .unwrap()
            .unwrap();
        assert_eq!(rest, b"abc");
        p["x"] = json!(1);
    }

    #[test]
    fn bad_uris_are_refused_like_java() {
        let e = check_uri("http://localhost:3999/echo?x=a b").unwrap_err();
        assert_eq!(
            e.message,
            "java.io.IOException: Illegal character in query at index 30: http://localhost:3999/echo?x=a b"
        );
        assert!(check_uri("http://h/a b")
            .unwrap_err()
            .message
            .contains("in path at index 10"));
        assert!(check_uri("http://h/a#x y")
            .unwrap_err()
            .message
            .contains("in fragment"));
        assert!(check_uri("http://h/%zz")
            .unwrap_err()
            .message
            .contains("Malformed escape pair"));
        assert!(check_uri("http://h/%4")
            .unwrap_err()
            .message
            .contains("Malformed escape pair"));
        check_uri("http://h/p%20q?x=a%20b&y=%C3%A9#frag").unwrap();
        check_uri("http://h/caf\u{e9}?x=\u{20ac}").unwrap();
    }

    #[test]
    fn host_failures_become_service_errors() {
        host::set_http_hook(Some(Box::new(|_| {
            Ok(json!({"error": {"class": "java.net.ConnectException", "message": "Connection refused: getsockopt"}}).to_string())
        })));
        let e = run(json!({"url": "http://h/", "method": "get"}))
            .0
            .unwrap_err();
        assert_eq!(e.name, "ServiceException");
        assert_eq!(
            e.message,
            "java.net.ConnectException: Connection refused: getsockopt"
        );
        host::set_http_hook(None);
        let e = run(json!({"url": "http://h/", "method": "get"}))
            .0
            .unwrap_err();
        assert!(
            e.message.starts_with("pub.client:http is not available"),
            "{}",
            e.message
        );
    }

    #[test]
    fn timeouts_pass_only_when_positive() {
        let seen = host_with(|_| ok(200, "OK", json!([]), ""));
        run(
            json!({"url": "http://h/", "method": "get", "timeout": "500", "connectTimeout": "abc"}),
        )
        .0
        .unwrap();
        run(json!({"url": "http://h/", "method": "get", "timeout": "0", "connectTimeout": "-5"}))
            .0
            .unwrap();
        let seen = seen.borrow();
        assert_eq!(seen[0]["timeoutMs"], 500);
        assert!(seen[0]["connectTimeoutMs"].is_null());
        assert!(seen[1]["timeoutMs"].is_null());
        assert!(seen[1]["connectTimeoutMs"].is_null());
    }
}
