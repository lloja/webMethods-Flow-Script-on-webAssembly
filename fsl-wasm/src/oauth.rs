//! `pub.client.oauth:getExternalAccessToken`: one token request through the HTTP host.
//!
//! The request is a `pub.client:http` `post` (see [`crate::http`]), so it needs the same host and
//! fails the same way in the browser. Behaviour was checked on Integration Server 11.1 against a
//! local token server (about 250 calls, 2026-12-14) and is copied here:
//! - Only `grant_type` `authorization_code` and `refresh_token` exist (exact, lower case);
//!   anything else, `client_credentials` and `password` too, is `Grant Type cannot be null`.
//!   A blank input (empty or only white space) counts as missing. Errors are
//!   `OAuthClientException`s, so the text is the whole message. Checks run in this order:
//!   `token_endpoint` missing, `token_endpoint` not a URL (`Invalid Access Token URL`), then for
//!   `authorization_code` `code`, `client_id`, `client_secret`, `scope`, `redirect_uri` missing,
//!   `redirect_uri` not `http(s)://<host>/WmRoot/security-oauth-get-authcode.dsp`; for
//!   `refresh_token` `client_id` (`Invalid Client ID cannot be null`), `client_secret`,
//!   `refresh_token`.
//! - A `token_endpoint` must start with `http://` or `https://` (lower case) and go on with
//!   unreserved characters, `! $ & ' ( ) * + , ; = : @ ? /` and `%` plus two hex digits; space,
//!   `# [ ] { } | < > ^ \ " `` ` ``, controls and non-ASCII characters are refused.
//! - The body is not URL encoded: `client_id=..&grant_type=..&client_secret=..&refresh_token=..`,
//!   and for `authorization_code` `client_id`, `grant_type`, `client_secret`, `redirect_uri`,
//!   `scope`, `code`. `scope` and `redirect_uri` are not sent with `refresh_token`; no
//!   `Authorization` header.
//! - Then `client_secret` in the pipeline becomes `*****` (the server does it, not the REST layer).
//! - 404 sets `InvalidURL` to the endpoint and nothing else. Every other failure of the request
//!   (including the 401 and 501 to 599 errors of `pub.client:http`) does not fail the service: the
//!   exception text goes to `Bad Request`. A body that is blank is an error
//!   (`[ISC.0076.9012]`); one that is not JSON is `Bad Request` too; a JSON value that is not an
//!   object (`null`, `123`, `[1]`) sets nothing. Text after the first JSON value and a BOM are ignored.
//! - A response with an `error` key (even null) sets `error` and `error_description` (null when
//!   missing) and nothing else. Otherwise each of `token_type`, `access_token`, `refresh_token`,
//!   `scope` that is present is set (a JSON null stays null), and `expires_in` is set to the time
//!   it ends, `yyyy-MM-dd HH:mm:ss GMT`: now plus the whole seconds that `Integer.parseInt` reads
//!   from it, else now. Other keys are ignored. Values come as Java text: numbers as `3600` or
//!   `1.5`, `true`, a document as ` >>>a=1, b=x<<< `, an array as `[Ljava.lang.String;@1b2c3d`.
//!
//! Differences: the zone of `expires_in` is always GMT; the `Bad Request` text for a body that is
//! not JSON names `JsonParseException` and carries the message of this parser, not Jackson's; a
//! repeated key keeps the last value (the server keeps the first); an array has a random hash like
//! the server's, and its element type is only guessed for strings, integers, decimals and booleans;
//! the redirect check accepts any host and port; a number above 2^63 is refused only at the top
//! level of the response.

use serde_json::Value;

use crate::error::FlowError;
use crate::services::{s, set, Res};
use crate::value::to_text;
use crate::{datetime, host, http};

const AUTHCODE_PATH: &str = "/WmRoot/security-oauth-get-authcode.dsp";
const REDIRECT_TEXT: &str = "Invalid Redirect URL . If you are accessing Integration Server locally, redirect URLs must be http://localhost:{port}/WmRoot/security-oauth-get-authcode.dsp or https://localhost:{port}/WmRoot/security-oauth-get-authcode.dsp \u{2022} If you are accessing Integration Server remotely, use https://{ISHostName}:{port}/WmRoot/security-oauth-get-authcode.dsp";
const EMPTY_BODY: &str = "[ISC.0076.9012] JSON input stream does not start with the  \"{\" character or the input stream is not a valid json scalar value at root level.";

/// Runs `pub.client.oauth:getExternalAccessToken`.
pub fn call(name: &str, p: &mut Value) -> Res {
    match name {
        "pub.client.oauth:getExternalAccessToken" => get_external_access_token(p),
        _ => Err(FlowError::service(format!("unknown service {name}"))),
    }
}

/// The input as text when it is not blank.
fn given(p: &Value, name: &str) -> Option<String> {
    let t = s(p, name);
    (!t.trim().is_empty()).then_some(t)
}

fn need(p: &Value, name: &str, message: &str) -> Result<String, FlowError> {
    given(p, name).ok_or_else(|| FlowError::service(message))
}

fn get_external_access_token(p: &mut Value) -> Res {
    // ----- inputs, checked in the server's order
    let grant = s(p, "grant_type");
    let code_grant = match grant.as_str() {
        "authorization_code" => true,
        "refresh_token" => false,
        _ => return Err(FlowError::service("Grant Type cannot be null")),
    };
    let endpoint = need(p, "token_endpoint", "Access Token EndPoint cannot be null")?;
    if !valid_endpoint(&endpoint) {
        return Err(FlowError::service("Invalid Access Token URL"));
    }
    let form = if code_grant {
        let code = need(
            p,
            "code",
            "Authorization code cannot be null for Authorization code grant type",
        )?;
        let id = need(p, "client_id", "Client ID cannot be null")?;
        let secret = need(p, "client_secret", "Client Secret cannot be null")?;
        let scope = need(
            p,
            "scope",
            "Scope cannot be null for Authorization code grant type",
        )?;
        let redirect = need(p, "redirect_uri", "Redirect URL cannot be null.")?;
        if !valid_redirect(&redirect) {
            return Err(FlowError::service(REDIRECT_TEXT));
        }
        format!(
            "client_id={id}&grant_type={grant}&client_secret={secret}&redirect_uri={redirect}&scope={scope}&code={code}"
        )
    } else {
        let id = need(p, "client_id", "Invalid Client ID cannot be null")?;
        let secret = need(p, "client_secret", "Client Secret cannot be null")?;
        let token = need(
            p,
            "refresh_token",
            "Refresh Token cannot be null for refresh token grant type",
        )?;
        format!("client_id={id}&grant_type={grant}&client_secret={secret}&refresh_token={token}")
    };
    set(p, "client_secret", Value::String("*****".into()))?;

    // ----- request
    let reply = match http::post_form(&endpoint, &form) {
        Ok(r) => r,
        Err(e) if e.message.starts_with(http::NOT_AVAILABLE) => return Err(e),
        Err(e) => return set(p, "Bad Request", Value::String(e.message)),
    };
    if reply.status == 404 {
        return set(p, "InvalidURL", Value::String(endpoint));
    }

    // ----- answer
    let text = String::from_utf8_lossy(&reply.body);
    let text = text.trim_start_matches('\u{feff}');
    if text.trim().is_empty() {
        return Err(FlowError::service(EMPTY_BODY));
    }
    let doc = match serde_json::Deserializer::from_str(text)
        .into_iter::<Value>()
        .next()
    {
        Some(Ok(v)) => v,
        Some(Err(e)) => {
            let message = format!("com.fasterxml.jackson.core.JsonParseException: {e}");
            return set(p, "Bad Request", Value::String(message));
        }
        None => return Ok(()),
    };
    let Value::Object(fields) = doc else {
        return Ok(());
    };
    for (key, v) in &fields {
        if v.as_u64().is_some() && v.as_i64().is_none() {
            let n = to_text(v);
            return Err(FlowError::service(format!("[ISC.0076.9018] Numeric value ({n}) for field {key} is outside the range for long numbers. Long numbers must be within the range of -9223372036854775808 to 9223372036854775807. Error:java.lang.NumberFormatException: For input string: \"{n}\"")));
        }
    }
    if let Some(error) = fields.get("error") {
        set(p, "error", java_text(error))?;
        let description = fields.get("error_description");
        return set(
            p,
            "error_description",
            description.map_or(Value::Null, java_text),
        );
    }
    for key in ["token_type", "access_token", "refresh_token", "scope"] {
        if let Some(v) = fields.get(key) {
            set(p, key, java_text(v))?;
        }
    }
    if let Some(v) = fields.get("expires_in") {
        let seconds = java_parse_int(&to_text(v)).unwrap_or(0);
        let now = host::now_millis().div_euclid(1000);
        let ends = datetime::format((now + seconds) * 1000, 0, "yyyy-MM-dd HH:mm:ss 'GMT'")?;
        set(p, "expires_in", Value::String(ends))?;
    }
    Ok(())
}

/// What a `token_endpoint` has to look like (see the header).
fn valid_endpoint(url: &str) -> bool {
    let Some(rest) = url
        .strip_prefix("http://")
        .or_else(|| url.strip_prefix("https://"))
    else {
        return false;
    };
    if rest.is_empty() {
        return false;
    }
    let bytes = rest.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let c = bytes[i];
        if c == b'%' {
            let hex = i + 2 < bytes.len()
                && bytes[i + 1].is_ascii_hexdigit()
                && bytes[i + 2].is_ascii_hexdigit();
            if !hex {
                return false;
            }
            i += 3;
            continue;
        }
        if !(c.is_ascii_alphanumeric() || b"-_.~!$&'()*+,;=:@?/".contains(&c)) {
            return false;
        }
        i += 1;
    }
    true
}

/// `http(s)://<host>/WmRoot/security-oauth-get-authcode.dsp`.
fn valid_redirect(url: &str) -> bool {
    let Some(rest) = url
        .strip_prefix("http://")
        .or_else(|| url.strip_prefix("https://"))
    else {
        return false;
    };
    rest.strip_suffix(AUTHCODE_PATH)
        .is_some_and(|host| !host.is_empty() && !host.contains('/'))
}

/// `Integer.parseInt`: an optional sign and digits that fit 32 bits.
fn java_parse_int(text: &str) -> Option<i64> {
    let digits = text.strip_prefix(['+', '-']).unwrap_or(text);
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    text.strip_prefix('+')
        .unwrap_or(text)
        .parse::<i32>()
        .ok()
        .map(i64::from)
}

/// A response value as the server's String variable shows it.
fn java_text(v: &Value) -> Value {
    match v {
        Value::Null => Value::Null,
        Value::Object(_) | Value::Array(_) => Value::String(describe(v)),
        other => Value::String(to_text(other)),
    }
}

/// `toString` of a Java document (`IData`) or array.
fn describe(v: &Value) -> String {
    match v {
        Value::Object(m) => {
            let entries: Vec<String> = m
                .iter()
                .map(|(k, v)| {
                    let text = if v.is_null() {
                        "null".to_string()
                    } else {
                        describe(v)
                    };
                    format!("{k}={text}")
                })
                .collect();
            format!(" >>>{}<<< ", entries.join(", "))
        }
        Value::Array(items) => {
            let class = if items.is_empty() {
                "Object"
            } else if items.iter().all(Value::is_string) {
                "String"
            } else if items.iter().all(|i| i.is_i64() || i.is_u64()) {
                "Long"
            } else if items.iter().all(Value::is_f64) {
                "Double"
            } else if items.iter().all(Value::is_boolean) {
                "Boolean"
            } else {
                "Object"
            };
            let hash = u32::from_le_bytes(host::random_bytes(4).try_into().unwrap_or([0; 4]));
            format!("[Ljava.lang.{class};@{hash:x}")
        }
        other => to_text(other),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::cell::RefCell;
    use std::rc::Rc;

    type Seen = Rc<RefCell<Vec<Value>>>;

    /// A host that answers every request with `status` and a JSON `body`, and records them.
    fn host_with(status: u64, body: &'static str) -> Seen {
        let seen: Seen = Rc::default();
        let log = seen.clone();
        host::set_http_hook(Some(Box::new(move |req| {
            let v: Value = serde_json::from_str(req).unwrap();
            log.borrow_mut().push(v);
            Ok(json!({
                "status": status,
                "statusMessage": "X",
                "headers": [["Content-Type", "application/json"]],
                "body": crate::textutil::base64_encode(body.as_bytes(), false),
            })
            .to_string())
        })));
        seen
    }

    fn refresh() -> Value {
        json!({
            "grant_type": "refresh_token",
            "token_endpoint": "http://h/token",
            "client_id": "cid",
            "client_secret": "sec",
            "scope": "s1",
            "redirect_uri": "http://x/cb",
            "refresh_token": "RT0",
        })
    }

    fn code() -> Value {
        json!({
            "grant_type": "authorization_code",
            "token_endpoint": "http://h/token",
            "client_id": "cid",
            "client_secret": "sec",
            "scope": "s1",
            "redirect_uri": "http://localhost:5555/WmRoot/security-oauth-get-authcode.dsp",
            "code": "C1",
        })
    }

    fn run(mut pipe: Value) -> (Result<(), FlowError>, Value) {
        let r = call("pub.client.oauth:getExternalAccessToken", &mut pipe);
        (r, pipe)
    }

    fn failure(pipe: Value) -> String {
        run(pipe).0.unwrap_err().message
    }

    fn form(seen: &Seen) -> String {
        let body = seen.borrow()[0]["body"].as_str().unwrap().to_string();
        String::from_utf8(crate::textutil::base64_decode(&body)).unwrap()
    }

    #[test]
    fn only_two_grant_types_exist() {
        for grant in [
            json!("client_credentials"),
            json!("password"),
            json!("REFRESH_TOKEN"),
            json!(" refresh_token "),
            json!(""),
            Value::Null,
        ] {
            let mut pipe = refresh();
            pipe["grant_type"] = grant;
            assert_eq!(failure(pipe), "Grant Type cannot be null");
        }
        let mut pipe = refresh();
        pipe.as_object_mut().unwrap().remove("grant_type");
        assert_eq!(failure(pipe), "Grant Type cannot be null");
    }

    #[test]
    fn inputs_are_checked_in_the_servers_order() {
        let cases = [
            (
                refresh(),
                vec![
                    "token_endpoint",
                    "client_id",
                    "client_secret",
                    "refresh_token",
                ],
                vec![
                    "Access Token EndPoint cannot be null",
                    "Invalid Client ID cannot be null",
                    "Client Secret cannot be null",
                    "Refresh Token cannot be null for refresh token grant type",
                ],
            ),
            (
                code(),
                vec![
                    "token_endpoint",
                    "code",
                    "client_id",
                    "client_secret",
                    "scope",
                    "redirect_uri",
                ],
                vec![
                    "Access Token EndPoint cannot be null",
                    "Authorization code cannot be null for Authorization code grant type",
                    "Client ID cannot be null",
                    "Client Secret cannot be null",
                    "Scope cannot be null for Authorization code grant type",
                    "Redirect URL cannot be null.",
                ],
            ),
        ];
        for (base, names, messages) in cases {
            // Dropping from the first name on: the first name still present is reported.
            for (i, message) in messages.iter().enumerate() {
                let mut pipe = base.clone();
                for name in &names[i..] {
                    pipe[*name] = json!("   ");
                }
                assert_eq!(&failure(pipe), message);
            }
        }
        // A bad URL beats the rest; a blank scope is fine for refresh_token.
        let mut pipe = refresh();
        pipe["token_endpoint"] = json!("notaurl");
        pipe["client_id"] = json!("");
        assert_eq!(failure(pipe), "Invalid Access Token URL");
        host::set_http_hook(None);
        let mut pipe = refresh();
        pipe["scope"] = json!("");
        assert!(failure(pipe).starts_with(http::NOT_AVAILABLE));
    }

    #[test]
    fn endpoints_and_redirects_are_checked() {
        for url in [
            "http://h/x",
            "https://h:8/x?a=b&c=%41",
            "http://u:p@h/x",
            "http:///x",
            "http://:3/x",
        ] {
            assert!(valid_endpoint(url), "{url}");
        }
        for url in [
            "HTTP://h/x",
            "ftp://h/x",
            "h/x",
            "https://",
            "http://h/a b",
            "http://h/a#f",
            "http://h/[::1]",
            "http://h/a%4",
            "http://h/a%zz",
            "http://h/\u{e9}",
            "http://h/x\n",
            "http://h/a|b",
        ] {
            assert!(!valid_endpoint(url), "{url}");
        }
        assert!(valid_redirect(
            "http://localhost:5555/WmRoot/security-oauth-get-authcode.dsp"
        ));
        assert!(valid_redirect(
            "https://myhost/WmRoot/security-oauth-get-authcode.dsp"
        ));
        for url in [
            "http://h/WmRoot/security-oauth-get-authcode.dsp?x=1",
            "HTTP://h/WmRoot/security-oauth-get-authcode.dsp",
            "http://h/other",
            "http:///WmRoot/security-oauth-get-authcode.dsp",
            "h/WmRoot/security-oauth-get-authcode.dsp",
        ] {
            assert!(!valid_redirect(url), "{url}");
        }
        let mut pipe = code();
        pipe["redirect_uri"] = json!("http://x/cb");
        assert_eq!(failure(pipe), REDIRECT_TEXT);
    }

    #[test]
    fn refresh_request_and_answer() {
        let seen = host_with(
            200,
            r#"{"access_token":"AT","token_type":"Bearer","expires_in":3600,"refresh_token":"RT2","scope":"a b","extra":1}"#,
        );
        let (r, p) = run(refresh());
        r.unwrap();
        assert_eq!(
            form(&seen),
            "client_id=cid&grant_type=refresh_token&client_secret=sec&refresh_token=RT0" // HashiCorpIgnore
        );
        let req = &seen.borrow()[0];
        assert_eq!(req["method"], "POST");
        assert_eq!(req["url"], "http://h/token");
        assert!(req["headers"]
            .as_array()
            .unwrap()
            .iter()
            .any(|h| h[0] == "Content-Type" && h[1] == "application/x-www-form-urlencoded"));
        assert!(!req["headers"]
            .as_array()
            .unwrap()
            .iter()
            .any(|h| h[0] == "Authorization"));
        assert_eq!(p["access_token"], "AT");
        assert_eq!(p["token_type"], "Bearer");
        assert_eq!(p["refresh_token"], "RT2");
        assert_eq!(p["scope"], "a b");
        assert_eq!(p["client_secret"], "*****");
        assert!(p.get("extra").is_none());
        let ends = p["expires_in"].as_str().unwrap();
        assert!(ends.ends_with(" GMT") && ends.len() == 23, "{ends}");
    }

    #[test]
    fn authorization_code_request_is_not_url_encoded() {
        let seen = host_with(200, r#"{"access_token":"AT"}"#);
        let mut pipe = code();
        pipe["code"] = json!("C 1&x=y");
        pipe["client_secret"] = json!("s+e=");
        run(pipe).0.unwrap();
        assert_eq!(
            form(&seen),
            "client_id=cid&grant_type=authorization_code&client_secret=s+e=&redirect_uri=http://localhost:5555/WmRoot/security-oauth-get-authcode.dsp&scope=s1&code=C 1&x=y" // HashiCorpIgnore
        );
    }

    #[test]
    fn expires_in_reads_an_integer_or_means_now() {
        let now = host::now_millis() / 1000;
        for (json_value, offset) in [
            ("3600", Some(3600)),
            ("\"+60\"", Some(60)),
            ("\"060\"", Some(60)),
            ("-5", Some(-5)),
            ("0", Some(0)),
            ("2147483647", Some(2_147_483_647)),
            ("2147483648", Some(0)),
            ("60.0", Some(0)),
            ("\" 60\"", Some(0)),
            ("\"abc\"", Some(0)),
            ("null", Some(0)),
            ("true", Some(0)),
            ("[60]", Some(0)),
        ] {
            let body: &'static str =
                Box::leak(format!(r#"{{"expires_in":{json_value}}}"#).into_boxed_str());
            host_with(200, body);
            let (r, p) = run(refresh());
            r.unwrap();
            let text = p["expires_in"].as_str().unwrap().to_string();
            let got = datetime::parse(&text, "yyyy-MM-dd HH:mm:ss 'GMT'", 0).unwrap() / 1000;
            let want = now + offset.unwrap();
            assert!((got - want).abs() <= 2, "{json_value}: {text}");
        }
        host_with(200, "{}");
        assert!(run(refresh()).1.get("expires_in").is_none());
    }

    #[test]
    fn an_error_key_wins_over_the_tokens() {
        host_with(
            400,
            r#"{"error":"invalid_grant","error_description":"bad code","access_token":"x","expires_in":5}"#,
        );
        let (r, p) = run(refresh());
        r.unwrap();
        assert_eq!(p["error"], "invalid_grant");
        assert_eq!(p["error_description"], "bad code");
        assert!(p.get("access_token").is_none());
        assert!(p.get("expires_in").is_none());
        host_with(200, r#"{"error":null,"access_token":"x"}"#);
        let (_, p) = run(refresh());
        assert!(p["error"].is_null() && p["error_description"].is_null());
        assert!(p.get("access_token").is_none());
        host_with(200, r#"{"error_description":"d","access_token":"x"}"#);
        let (_, p) = run(refresh());
        assert_eq!(p["access_token"], "x");
        assert!(p.get("error_description").is_none());
    }

    #[test]
    fn values_come_as_java_text() {
        host_with(
            200,
            r#"{"access_token":1.50,"token_type":null,"refresh_token":{"a":1,"b":"x"},"scope":true}"#,
        );
        let (r, p) = run(refresh());
        r.unwrap();
        assert_eq!(p["access_token"], "1.5");
        assert!(p["token_type"].is_null());
        assert_eq!(p["refresh_token"], " >>>a=1, b=x<<< ");
        assert_eq!(p["scope"], "true");
        host_with(
            200,
            r#"{"access_token":["x","y"],"scope":[],"token_type":[1,2]}"#,
        );
        let (_, p) = run(refresh());
        let text = |k: &str| p[k].as_str().unwrap().to_string();
        assert!(text("access_token").starts_with("[Ljava.lang.String;@"));
        assert!(text("scope").starts_with("[Ljava.lang.Object;@"));
        assert!(text("token_type").starts_with("[Ljava.lang.Long;@"));
    }

    #[test]
    fn answers_that_are_not_tokens() {
        for body in ["null", "123", "true", "[1]", "{}", "\"x\""] {
            host_with(200, body);
            let (r, p) = run(refresh());
            r.unwrap();
            assert!(p.get("access_token").is_none(), "{body}");
        }
        host_with(200, "\u{feff}{\"access_token\":\"bom\"} trailing");
        assert_eq!(run(refresh()).1["access_token"], "bom");
        for body in ["", "  \n"] {
            host_with(200, body);
            assert_eq!(failure(refresh()), EMPTY_BODY);
        }
        host_with(204, "");
        assert_eq!(failure(refresh()), EMPTY_BODY);
        host_with(200, "{nope");
        let (r, p) = run(refresh());
        r.unwrap();
        assert!(p["Bad Request"]
            .as_str()
            .unwrap()
            .starts_with("com.fasterxml.jackson.core.JsonParseException: "));
        host_with(200, r#"{"access_token":12345678901234567890}"#);
        assert!(failure(refresh()).starts_with(
            "[ISC.0076.9018] Numeric value (12345678901234567890) for field access_token"
        ));
    }

    #[test]
    fn request_failures_go_to_bad_request() {
        host_with(404, "nf");
        let (r, p) = run(refresh());
        r.unwrap();
        assert_eq!(p["InvalidURL"], "http://h/token");
        assert!(p.get("Bad Request").is_none());
        host_with(401, "{}");
        assert_eq!(
            run(refresh()).1["Bad Request"],
            "com.wm.net.NetException: [ISC.0064.9314] Authorization Required: X"
        );
        host_with(503, "{}");
        assert_eq!(
            run(refresh()).1["Bad Request"],
            "com.wm.net.NetException: [ISC.0064.9324] Server Error: 503 X"
        );
        host::set_http_hook(Some(Box::new(|_| {
            Ok(json!({"error": {"class": "java.net.ConnectException", "message": "Connection refused: connect"}}).to_string())
        })));
        let (r, p) = run(refresh());
        r.unwrap();
        assert_eq!(
            p["Bad Request"],
            "java.net.ConnectException: Connection refused: connect"
        );
        assert_eq!(p["client_secret"], "*****");
    }

    #[test]
    fn java_parse_int_matches_java() {
        assert_eq!(java_parse_int("42"), Some(42));
        assert_eq!(java_parse_int("+42"), Some(42));
        assert_eq!(java_parse_int("-0"), Some(0));
        assert_eq!(java_parse_int("-2147483648"), Some(-2_147_483_648));
        for bad in [
            "",
            "+",
            "-",
            " 1",
            "1 ",
            "1.0",
            "1e2",
            "2147483648",
            "0x1",
            "١٢",
        ] {
            assert_eq!(java_parse_int(bad), None, "{bad:?}");
        }
    }
}
