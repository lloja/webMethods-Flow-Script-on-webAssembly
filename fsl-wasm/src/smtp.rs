//! `pub.client:smtp`: one plain-text e-mail through the host.
//!
//! The interpreter cannot open a socket, so it builds the message the way Integration Server 11.1
//! does and hands it to `globalThis.__fslSmtpRequest` (see [`crate::host`]). In Node,
//! `smtp-client.cjs` installs it by default (disable with `FSL_SMTP_CLIENT=0`; a flow that can
//! call it can send mail); the browser playground has none and the service fails there.
//!
//! Host contract, both sides JSON text, one call per request:
//! - `{"op": "local"}` answers `{"user": "...", "ip": "..."}`: the operating-system user and the
//!   local IPv4 address (they make the default `From` and the `Message-ID`).
//! - `{"op": "send", "host", "port", "heloName", "from", "rcpt": [...], "message": base64}` talks
//!   SMTP to `host:port` (greeting, `EHLO heloName`, `MAIL FROM:<from>`, one `RCPT TO:<..>` for
//!   each address, `DATA`, the message with dot stuffing and a final `.`, `QUIT`) and answers
//!   `{"ok": true}` or `{"error": "text"}`. The text is what Java Mail would show: `Connection
//!   refused: connect`, `Couldn't connect to host, port: H, P; timeout -1`, the server's own
//!   reply (code and text, one line each, ended by a line feed) for a refused `MAIL FROM` or
//!   `DATA`, and `Invalid Addresses` when the server refused any `RCPT TO`.
//!
//! Behaviour was checked on Integration Server 11.1 (service `pub.client/smtp` against a local
//! Mailpit, about 95 calls, 2026-12-14), and is copied here:
//! - Errors are `ServiceException`s whose text is `Unable to send email. Verify the SMTP host,
//!   port, TLS settings, and authentication credentials. Original error: <text>`. Order of the
//!   checks: `mailhost` missing is `[ISC.0068.9110] Invalid MAILHOST field: null` (an empty one
//!   means the local machine); `mailhostPort` that is not an integer is `For input string:
//!   "abc"` (empty or negative means 25; 0 gives `Couldn't connect to host, port: H, 0; timeout
//!   -1`, above 65535 `port out of range:N`); `from` (one address, strict), then `to`, `cc` and
//!   `bcc` (lists, lenient); no recipient at all (blank lists too) is `[ISC.0068.9111] Invalid
//!   Message Recipient: null`. `cc` or `bcc` alone is enough.
//! - Address parsing follows Java Mail: `a, b` and `Name <a>` and `"Last, First" <a>` and
//!   `a (Name)` (the comment becomes the name) and a group `list: a, b;`; a `;` outside a group is
//!   `Illegal semicolon, not in group`; in `from` a space inside the address is `Local address
//!   contains control or whitespace` and a list is `Illegal address`. In `to` and `cc` words
//!   separated by spaces are separate addresses, which the server then usually refuses
//!   (`Invalid Addresses`). A missing or blank `from` is `<user@[ip]>`.
//! - Headers, in this order: `Date` (`Mon, 14 Dec 2026 18:05:36 +0000 (GMT)`, always UTC),
//!   `From`, `To`, `Cc` (only when not empty; there is no `Bcc` header), `Message-ID`
//!   (`<random.counter.millis@[ip]>`), `Subject` (only when not empty), `MIME-Version: 1.0`,
//!   `Content-Type: text/plain; charset=<charset as given, default utf-8>`,
//!   `Content-Transfer-Encoding`, `X-Mailer: sendmsg`. Address lists are folded at 76 columns
//!   (`,` then CRLF and a tab); an ASCII subject is folded at a space like Java Mail does, a
//!   subject with other characters is one or more RFC 2047 `=?cs?Q?...?=` words (`subjectCharset`
//!   as given, default utf-8; an unknown one is `Encoding error`), and a name with such characters
//!   in an address is a single encoded word.
//! - An ASCII body is sent as `7bit` (even a line of 2000 characters), with its line breaks (CR,
//!   LF or CRLF) turned into CRLF and ended by one. Anything else is sent as `base64`, in lines
//!   of 76 characters, encoded as typed (a lone CR stays one) with `charset` (`utf-8`,
//!   `ISO-8859-1`, `US-ASCII`; US-ASCII keeps
//!   the low 8 bits like the server does; any other name is `IOException while sending message`,
//!   here also raised before the connection is made). Output: `status` `Mail was sent
//!   successfully.`
//!
//! Differences and gaps: `auth`, `secure`, `attachments`, `mimeStream` and `$connectionAlias` are
//! refused when they carry a value (not tried against a server); `properties` is ignored (the server
//! also showed no effect); the connection waits 60 s at most; the message is built before the
//! connection, so a bad body charset is reported even when the host is unreachable; a
//! recipient that Java Mail would refuse itself but a server accepts goes through; the `Date` and
//! the counter in the `Message-ID` are this runtime's own (the server's counter is shared with its
//! other work).

use std::cell::Cell;

use serde_json::{json, Value};

use crate::datetime;
use crate::error::FlowError;
use crate::services::{check_generated_size, s, set, Res};
use crate::value::to_text;
use crate::{host, textutil};

/// Start of the error text when the host has no SMTP client (nothing was sent).
pub(crate) const NOT_AVAILABLE: &str = "pub.client:smtp is not available";

const WRAP: &str = "Unable to send email. Verify the SMTP host, port, TLS settings, and authentication credentials. Original error: ";
const UNSUPPORTED: [&str; 5] = [
    "auth",
    "secure",
    "attachments",
    "mimeStream",
    "$connectionAlias",
];

thread_local! {
    static MESSAGE_COUNTER: Cell<u32> = const { Cell::new(0) };
}

/// Runs `pub.client:smtp`.
pub fn call(name: &str, p: &mut Value) -> Res {
    match name {
        "pub.client:smtp" => smtp(p),
        _ => Err(FlowError::service(format!("unknown service {name}"))),
    }
}

fn fail(text: &str) -> FlowError {
    FlowError::service(format!("{WRAP}{text}"))
}

fn is_used(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::String(t) => !t.is_empty(),
        Value::Array(items) => items.iter().any(is_used),
        Value::Object(fields) => fields.values().any(is_used),
        _ => true,
    }
}

// ----- addresses ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
struct Mailbox {
    personal: Option<String>,
    address: String,
}

#[derive(Debug, Clone, PartialEq)]
enum Entry {
    Single(Mailbox),
    Group { text: String, members: Vec<Mailbox> },
}

/// Cuts an address list at its top-level commas. The flag tells that the part is a group.
fn split_list(text: &str) -> Result<Vec<(String, bool)>, String> {
    let mut parts = Vec::new();
    let mut cur = String::new();
    let (mut quote, mut escaped, mut angle, mut group) = (false, false, false, false);
    let mut paren = 0usize;
    let mut in_group = false;
    for c in text.chars() {
        if quote {
            cur.push(c);
            if escaped {
                escaped = false;
            } else if c == '\\' {
                escaped = true;
            } else if c == '"' {
                quote = false;
            }
            continue;
        }
        if paren > 0 {
            cur.push(c);
            match c {
                '(' => paren += 1,
                ')' => paren -= 1,
                _ => {}
            }
            continue;
        }
        match c {
            '"' => {
                quote = true;
                cur.push(c);
            }
            '(' => {
                paren = 1;
                cur.push(c);
            }
            '<' => {
                angle = true;
                cur.push(c);
            }
            '>' => {
                angle = false;
                cur.push(c);
            }
            ':' if !angle && !in_group => {
                in_group = true;
                group = true;
                cur.push(c);
            }
            ';' if in_group => {
                in_group = false;
                cur.push(c);
                parts.push((std::mem::take(&mut cur), group));
                group = false;
            }
            ';' if !angle => return Err("Illegal semicolon, not in group".to_string()),
            ',' if !angle && !in_group => {
                parts.push((std::mem::take(&mut cur), group));
                group = false;
            }
            _ => cur.push(c),
        }
    }
    if in_group {
        return Err("Missing ';' at end of group".to_string());
    }
    parts.push((cur, group));
    Ok(parts
        .into_iter()
        .map(|(t, g)| (t.trim().to_string(), g))
        .filter(|(t, _)| !t.is_empty())
        .collect())
}

/// Position of `target` outside double quotes.
fn find_outside_quotes(text: &str, target: char) -> Option<usize> {
    let (mut quote, mut escaped) = (false, false);
    for (i, c) in text.char_indices() {
        if quote {
            if escaped {
                escaped = false;
            } else if c == '\\' {
                escaped = true;
            } else if c == '"' {
                quote = false;
            }
        } else if c == '"' {
            quote = true;
        } else if c == target {
            return Some(i);
        }
    }
    None
}

fn unquote(text: &str) -> String {
    let t = text.trim();
    if t.len() >= 2 && t.starts_with('"') && t.ends_with('"') {
        let mut out = String::new();
        let mut escaped = false;
        for c in t[1..t.len() - 1].chars() {
            if !escaped && c == '\\' {
                escaped = true;
            } else {
                escaped = false;
                out.push(c);
            }
        }
        out
    } else {
        t.to_string()
    }
}

/// The text without its `( ... )` comments, and the text of the first comment.
fn strip_comments(text: &str) -> (String, Option<String>) {
    let mut rest = String::new();
    let mut first: Option<String> = None;
    let mut depth = 0usize;
    let mut cur = String::new();
    for c in text.chars() {
        match c {
            '(' => {
                if depth > 0 {
                    cur.push(c);
                }
                depth += 1;
            }
            ')' if depth > 0 => {
                depth -= 1;
                if depth == 0 {
                    if first.is_none() {
                        first = Some(cur.trim().to_string());
                    }
                    cur.clear();
                    rest.push(' ');
                } else {
                    cur.push(c);
                }
            }
            _ if depth > 0 => cur.push(c),
            _ => rest.push(c),
        }
    }
    (rest, first)
}

const WHITESPACE_ERROR: &str = "Local address contains control or whitespace";

fn check_strict(address: &str) -> Result<(), String> {
    if address.chars().any(|c| c.is_control() || c.is_whitespace()) {
        Err(WHITESPACE_ERROR.to_string())
    } else {
        Ok(())
    }
}

fn parse_mailboxes(raw: &str, strict: bool) -> Result<Vec<Mailbox>, String> {
    let raw = raw.trim();
    if let Some(lt) = find_outside_quotes(raw, '<') {
        let Some(gt) = raw[lt..].find('>').map(|i| lt + i) else {
            return Err("Missing '>'".to_string());
        };
        let personal = unquote(&raw[..lt]);
        let address = raw[lt + 1..gt].trim().to_string();
        if address.is_empty() {
            return Err("Illegal address".to_string());
        }
        if strict {
            check_strict(&address)?;
        }
        return Ok(vec![Mailbox {
            personal: (!personal.is_empty()).then_some(personal),
            address,
        }]);
    }
    let (rest, comment) = strip_comments(raw);
    let words: Vec<&str> = rest.split_whitespace().collect();
    if words.is_empty() {
        return if strict {
            Err("Illegal address".to_string())
        } else {
            Ok(Vec::new())
        };
    }
    if strict {
        if words.len() > 1 {
            return Err(WHITESPACE_ERROR.to_string());
        }
        check_strict(words[0])?;
    }
    let single = words.len() == 1;
    Ok(words
        .into_iter()
        .map(|w| Mailbox {
            personal: if single {
                comment.clone().filter(|c| !c.is_empty())
            } else {
                None
            },
            address: w.to_string(),
        })
        .collect())
}

fn parse_list(text: &str, strict: bool) -> Result<Vec<Entry>, String> {
    let mut out = Vec::new();
    for (part, is_group) in split_list(text)? {
        if is_group {
            let colon = part.find(':').unwrap_or(0);
            let inner = part[colon + 1..].trim_end_matches(';');
            let mut members = Vec::new();
            for (m, _) in split_list(inner)? {
                members.extend(parse_mailboxes(&m, false)?);
            }
            out.push(Entry::Group {
                text: part,
                members,
            });
        } else {
            out.extend(
                parse_mailboxes(&part, strict)?
                    .into_iter()
                    .map(Entry::Single),
            );
        }
    }
    Ok(out)
}

/// `from`: one address, or `None` when it is blank.
fn parse_from(text: &str) -> Result<Option<Mailbox>, String> {
    if text.trim().is_empty() {
        return Ok(None);
    }
    let mut entries = parse_list(text, true)?;
    match (entries.len(), entries.pop()) {
        (1, Some(Entry::Single(m))) => Ok(Some(m)),
        _ => Err("Illegal address".to_string()),
    }
}

fn addresses(entries: &[Entry]) -> Vec<String> {
    let mut out = Vec::new();
    for e in entries {
        match e {
            Entry::Single(m) => out.push(m.address.clone()),
            Entry::Group { members, .. } => out.extend(members.iter().map(|m| m.address.clone())),
        }
    }
    out
}

// ----- header text -------------------------------------------------------------------------

/// A character set this runtime can encode with.
#[derive(Clone, Copy, PartialEq)]
enum Charset {
    Utf8,
    Latin1,
    /// Java's `US-ASCII` writer kept the low 8 bits of a character on the server.
    Ascii,
}

fn charset_of(name: &str) -> Option<Charset> {
    match name.to_ascii_uppercase().as_str() {
        "UTF-8" | "UTF8" => Some(Charset::Utf8),
        "ISO-8859-1" | "ISO8859-1" | "ISO_8859-1" | "ISO_8859_1" | "LATIN1" => {
            Some(Charset::Latin1)
        }
        "US-ASCII" | "ASCII" => Some(Charset::Ascii),
        _ => None,
    }
}

fn encode_chars(text: &str, cs: Charset) -> Vec<u8> {
    match cs {
        Charset::Utf8 => text.as_bytes().to_vec(),
        Charset::Latin1 | Charset::Ascii => text
            .chars()
            .map(|c| if (c as u32) < 256 { c as u8 } else { b'?' })
            .collect(),
    }
}

const TEXT_SPECIALS: &str = "=_?";
const WORD_SPECIALS: &str = "=_?\"#$%&'(),.:;<>@[\\]^`{|}~";

fn q_plain(b: u8, word: bool) -> bool {
    let specials = if word { WORD_SPECIALS } else { TEXT_SPECIALS };
    b > b' ' && b < 0x7f && !specials.as_bytes().contains(&b)
}

fn q_length(bytes: &[u8], word: bool) -> usize {
    bytes
        .iter()
        .map(|&b| if b == b' ' || q_plain(b, word) { 1 } else { 3 })
        .sum()
}

fn q_encode(bytes: &[u8], word: bool) -> String {
    let mut out = String::new();
    for &b in bytes {
        if b == b' ' {
            out.push('_');
        } else if q_plain(b, word) {
            out.push(b as char);
        } else {
            out.push_str(&format!("={b:02X}"));
        }
    }
    out
}

/// Java Mail's `MimeUtility.doEncode`: halves the text until each piece fits `avail`.
#[allow(clippy::too_many_arguments)]
fn do_encode(
    chars: &[char],
    cs: Charset,
    avail: usize,
    prefix: &str,
    first: bool,
    word: bool,
    out: &mut String,
) {
    let text: String = chars.iter().collect();
    let bytes = encode_chars(&text, cs);
    if q_length(&bytes, word) > avail && chars.len() > 1 {
        let half = chars.len() / 2;
        do_encode(&chars[..half], cs, avail, prefix, first, word, out);
        do_encode(&chars[half..], cs, avail, prefix, false, word, out);
    } else {
        if !first {
            out.push_str("\r\n ");
        }
        out.push_str(prefix);
        out.push_str(&q_encode(&bytes, word));
        out.push_str("?=");
    }
}

/// RFC 2047 `Q` words for text with non-ASCII characters; `word` is the stricter set of
/// characters that a name needs.
fn encode_words(text: &str, charset_name: &str, cs: Charset, word: bool) -> String {
    let chars: Vec<char> = text.chars().collect();
    let prefix = format!("=?{charset_name}?Q?");
    let avail = 68usize.saturating_sub(charset_name.len());
    let mut out = String::new();
    do_encode(&chars, cs, avail, &prefix, true, word, &mut out);
    out
}

/// Java Mail's `MimeUtility.makesafe`: every line break is CRLF and is followed by a space or tab.
fn makesafe(chars: &[char]) -> String {
    if !chars.iter().any(|&c| c == '\r' || c == '\n') {
        return chars.iter().collect();
    }
    let mut out = String::new();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c == '\r' || c == '\n' {
            if c == '\r' && chars.get(i + 1) == Some(&'\n') {
                i += 1;
            }
            if let Some(&next) = chars.get(i + 1) {
                out.push_str("\r\n");
                if next != ' ' && next != '\t' {
                    out.push(' ');
                }
            }
        } else {
            out.push(c);
        }
        i += 1;
    }
    out
}

/// Java Mail's `MimeUtility.fold`: breaks a header value at spaces so lines stay within 76
/// columns; `used` is the width of the header name and colon already on the line.
fn fold(mut used: usize, text: &str) -> String {
    let mut s: Vec<char> = text.chars().collect();
    while matches!(s.last(), Some(' ' | '\t' | '\r' | '\n')) {
        s.pop();
    }
    if used + s.len() <= 76 {
        return makesafe(&s);
    }
    let mut out: Vec<char> = Vec::new();
    let mut lastc = '\0';
    while used + s.len() > 76 {
        let mut lastspace: Option<usize> = None;
        for (i, &c) in s.iter().enumerate() {
            if lastspace.is_some() && used + i > 76 {
                break;
            }
            if (c == ' ' || c == '\t') && lastc != ' ' && lastc != '\t' {
                lastspace = Some(i);
            }
            if c != '\r' && c != '\n' {
                lastc = c;
            }
        }
        let Some(at) = lastspace else {
            out.append(&mut s);
            break;
        };
        out.extend_from_slice(&s[..at]);
        s.drain(..at);
        out.push('\r');
        out.push('\n');
        lastc = s[0];
        out.push(lastc);
        s.remove(0);
        used = 1;
    }
    out.extend(s);
    makesafe(&out)
}

/// Quotes a name that has specials, as `InternetAddress.toString` does.
fn quote_name(name: &str) -> String {
    let mut out = String::new();
    let mut needs = false;
    for c in name.chars() {
        if c == '"' || c == '\\' || c == '\r' || c == '\n' {
            out.push('\\');
            out.push(c);
            needs = true;
        } else {
            if (c as u32) < 0x20 || (c as u32) >= 0x7f || "()<>,;:\\\"[]@.".contains(c) {
                needs = true;
            }
            out.push(c);
        }
    }
    if needs {
        format!("\"{out}\"")
    } else {
        out
    }
}

fn mailbox_text(m: &Mailbox) -> String {
    match &m.personal {
        None => m.address.clone(),
        Some(name) => {
            let shown = if name.is_ascii() {
                name.clone()
            } else {
                encode_words(name, "utf-8", Charset::Utf8, true)
            };
            format!("{} <{}>", quote_name(&shown), m.address)
        }
    }
}

fn entry_text(e: &Entry) -> String {
    match e {
        Entry::Single(m) => mailbox_text(m),
        Entry::Group { text, .. } => text.clone(),
    }
}

/// An address list as one header value, folded like `InternetAddress.toString(addresses, used)`.
fn address_header(items: &[String], mut used: usize) -> String {
    let mut out = String::new();
    for (i, item) in items.iter().enumerate() {
        if i != 0 {
            out.push_str(", ");
            used += 2;
        }
        let len = item.chars().count();
        if used + len > 76 {
            if out.ends_with(' ') {
                out.pop();
            }
            out.push_str("\r\n\t");
            used = 8;
        }
        out.push_str(item);
        used += len;
    }
    out
}

// ----- the message -------------------------------------------------------------------------

/// Java's `Integer.parseInt`, with its error text; a blank text is the default port 25.
fn parse_port(text: &str) -> Result<i64, String> {
    if text.is_empty() {
        return Ok(25);
    }
    let digits = text.strip_prefix(['+', '-']).unwrap_or(text);
    let n = (!digits.is_empty() && digits.chars().all(|c| c.is_ascii_digit()))
        .then(|| text.parse::<i32>().ok())
        .flatten();
    match n {
        Some(n) if n < 0 => Ok(25),
        Some(n) => Ok(i64::from(n)),
        None => Err(format!("For input string: \"{text}\"")),
    }
}

fn wrap_base64(bytes: &[u8]) -> String {
    let encoded = textutil::base64_encode(bytes, false);
    let mut out = String::with_capacity(encoded.len() + encoded.len() / 38 + 2);
    for line in encoded.as_bytes().chunks(76) {
        out.push_str(&String::from_utf8_lossy(line));
        out.push_str("\r\n");
    }
    out
}

/// The body with every line break as CRLF.
fn crlf(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 8);
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\r' => {
                if chars.peek() == Some(&'\n') {
                    chars.next();
                }
                out.push_str("\r\n");
            }
            '\n' => out.push_str("\r\n"),
            _ => out.push(c),
        }
    }
    out
}

/// Content-Transfer-Encoding and the encoded body. A 7bit body has its line breaks turned into
/// CRLF; a base64 one is encoded as typed (a lone CR stayed a lone CR on the server).
fn encode_body(body: &str, cs: Charset) -> (&'static str, String) {
    if body.is_ascii() {
        let mut out = crlf(body);
        if !out.is_empty() && !out.ends_with("\r\n") {
            out.push_str("\r\n");
        }
        ("7bit", out)
    } else {
        ("base64", wrap_base64(&encode_chars(body, cs)))
    }
}

struct Identity {
    user: String,
    ip: String,
}

fn local_identity() -> Result<Identity, FlowError> {
    let text = host::smtp_request(&json!({"op": "local"}).to_string())
        .map_err(|m| FlowError::service(format!("{NOT_AVAILABLE}: {m}")))?;
    let v: Value = serde_json::from_str(&text)
        .map_err(|_| FlowError::service("the SMTP host gave an answer that is not JSON"))?;
    let field = |name: &str, default: &str| {
        v.get(name)
            .map(to_text)
            .filter(|t| !t.is_empty())
            .unwrap_or_else(|| default.to_string())
    };
    Ok(Identity {
        user: field("user", "user"),
        ip: field("ip", "127.0.0.1"),
    })
}

fn message_id(ip: &str) -> String {
    let random = (host::random_f64() * 4_294_967_296.0) as i64 - 2_147_483_648;
    let counter = MESSAGE_COUNTER.with(|c| {
        c.set(c.get().wrapping_add(1));
        c.get()
    });
    format!("<{random}.{counter}.{}@[{ip}]>", host::now_millis())
}

fn date_header() -> Result<String, FlowError> {
    let text = datetime::format(host::now_millis(), 0, "EEE, d MMM yyyy HH:mm:ss")?;
    Ok(format!("{text} +0000 (GMT)"))
}

/// Everything the headers and body need, already checked.
struct Mail {
    from: Option<Mailbox>,
    to: Vec<Entry>,
    cc: Vec<Entry>,
    subject: String,
    subject_charset: String,
    charset: String,
    body: String,
}

fn build_message(mail: &Mail, who: &Identity) -> Result<(String, String), FlowError> {
    let default_from = format!("{}@[{}]", who.user, who.ip);
    let (from_header, envelope_from) = match &mail.from {
        Some(m) => (mailbox_text(m), m.address.clone()),
        None => (format!("<{default_from}>"), default_from),
    };
    // The subject is encoded first, as on the server (a bad `subjectCharset` fails before the
    // body is looked at).
    let subject = if mail.subject.is_empty() {
        None
    } else if mail.subject.is_ascii() {
        Some(fold(9, &mail.subject))
    } else {
        let name = if mail.subject_charset.is_empty() {
            "utf-8"
        } else {
            &mail.subject_charset
        };
        let cs = charset_of(name).ok_or_else(|| fail("Encoding error"))?;
        Some(encode_words(&mail.subject, name, cs, false))
    };
    let (charset_name, cs) = if mail.charset.is_empty() {
        ("utf-8", Charset::Utf8)
    } else {
        match charset_of(&mail.charset) {
            Some(cs) => (mail.charset.as_str(), cs),
            None => return Err(fail("IOException while sending message")),
        }
    };
    let (encoding, body) = encode_body(&mail.body, cs);

    let mut out = String::new();
    out.push_str(&format!("Date: {}\r\n", date_header()?));
    out.push_str(&format!("From: {}\r\n", fold(6, &from_header)));
    if !mail.to.is_empty() {
        let items: Vec<String> = mail.to.iter().map(entry_text).collect();
        out.push_str(&format!("To: {}\r\n", address_header(&items, 4)));
    }
    if !mail.cc.is_empty() {
        let items: Vec<String> = mail.cc.iter().map(entry_text).collect();
        out.push_str(&format!("Cc: {}\r\n", address_header(&items, 4)));
    }
    out.push_str(&format!("Message-ID: {}\r\n", message_id(&who.ip)));
    if let Some(subject) = subject {
        out.push_str(&format!("Subject: {subject}\r\n"));
    }
    out.push_str("MIME-Version: 1.0\r\n");
    out.push_str(&format!(
        "Content-Type: text/plain; charset={charset_name}\r\n"
    ));
    out.push_str(&format!("Content-Transfer-Encoding: {encoding}\r\n"));
    out.push_str("X-Mailer: sendmsg\r\n\r\n");
    out.push_str(&body);
    Ok((out, envelope_from))
}

fn smtp(p: &mut Value) -> Res {
    for name in UNSUPPORTED {
        if p.get(name).is_some_and(is_used) {
            return Err(FlowError::service(format!(
                "pub.client:smtp does not support {name} in this runtime"
            )));
        }
    }
    let mailhost = match p.get("mailhost").filter(|v| !v.is_null()) {
        None => return Err(fail("[ISC.0068.9110] Invalid MAILHOST field: null")),
        Some(v) => to_text(v),
    };
    let port = parse_port(&s(p, "mailhostPort")).map_err(|t| fail(&t))?;
    let from = parse_from(&s(p, "from")).map_err(|t| fail(&t))?;
    let to = parse_list(&s(p, "to"), false).map_err(|t| fail(&t))?;
    let cc = parse_list(&s(p, "cc"), false).map_err(|t| fail(&t))?;
    let bcc = parse_list(&s(p, "bcc"), false).map_err(|t| fail(&t))?;
    if to.is_empty() && cc.is_empty() && bcc.is_empty() {
        return Err(fail("[ISC.0068.9111] Invalid Message Recipient: null"));
    }
    let body = s(p, "body");
    check_generated_size(body.len())?;

    let who = local_identity()?;
    let mail = Mail {
        from,
        to,
        cc,
        subject: s(p, "subject"),
        subject_charset: s(p, "subjectCharset"),
        charset: s(p, "charset"),
        body,
    };
    let (message, envelope_from) = build_message(&mail, &who)?;
    check_generated_size(message.len())?;

    let host_name = if mailhost.is_empty() {
        "127.0.0.1".to_string()
    } else {
        mailhost
    };
    if port == 0 {
        return Err(fail(&format!(
            "Couldn't connect to host, port: {host_name}, 0; timeout -1"
        )));
    }
    if port > 65535 {
        return Err(fail(&format!("port out of range:{port}")));
    }
    let mut rcpt = addresses(&mail.to);
    rcpt.extend(addresses(&mail.cc));
    rcpt.extend(addresses(&bcc));
    let request = json!({
        "op": "send",
        "host": host_name,
        "port": port,
        "heloName": who.ip,
        "from": envelope_from,
        "rcpt": rcpt,
        "message": textutil::base64_encode(message.as_bytes(), false),
    });
    let answer = host::smtp_request(&request.to_string())
        .map_err(|m| FlowError::service(format!("{NOT_AVAILABLE}: {m}")))?;
    let v: Value = serde_json::from_str(&answer)
        .map_err(|_| FlowError::service("the SMTP host gave an answer that is not JSON"))?;
    if let Some(e) = v.get("error") {
        return Err(fail(&to_text(e)));
    }
    set(p, "status", json!("Mail was sent successfully."))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::rc::Rc;

    type Seen = Rc<RefCell<Vec<Value>>>;

    /// Installs a host that answers `send` with `reply` and records the `send` requests.
    fn host_with(reply: Value) -> Seen {
        let seen: Seen = Rc::default();
        let log = seen.clone();
        host::set_smtp_hook(Some(Box::new(move |req| {
            let v: Value = serde_json::from_str(req).unwrap();
            if v["op"] == "local" {
                return Ok(json!({"user": "tester", "ip": "10.0.0.5"}).to_string());
            }
            log.borrow_mut().push(v);
            Ok(reply.to_string())
        })));
        seen
    }

    fn run(mut pipe: Value) -> (Result<(), FlowError>, Value) {
        let r = call("pub.client:smtp", &mut pipe);
        (r, pipe)
    }

    fn base(extra: Value) -> Value {
        let mut p = json!({
            "mailhost": "127.0.0.1", "mailhostPort": "1025",
            "to": "a@example.org", "from": "b@example.org", "subject": "S", "body": "x",
        });
        for (k, v) in extra.as_object().unwrap() {
            p[k] = v.clone();
        }
        p
    }

    /// The message that reached the host, without its `Date` and `Message-ID` lines.
    fn sent(input: Value) -> String {
        let seen = host_with(json!({"ok": true}));
        let (r, p) = run(base(input));
        r.unwrap();
        host::set_smtp_hook(None);
        assert_eq!(p["status"], "Mail was sent successfully.");
        let req = seen.borrow()[0].clone();
        let raw =
            String::from_utf8(textutil::base64_decode(req["message"].as_str().unwrap())).unwrap();
        raw.split("\r\n")
            .filter(|l| !l.starts_with("Date: ") && !l.starts_with("Message-ID: "))
            .collect::<Vec<_>>()
            .join("\r\n")
    }

    fn error(input: Value) -> String {
        let _ = host_with(json!({"ok": true}));
        let (r, _) = run(base(input));
        host::set_smtp_hook(None);
        let m = r.unwrap_err().message;
        m.strip_prefix(WRAP).unwrap_or(&m).to_string()
    }

    const HEAD: &str = "From: b@example.org\r\nTo: a@example.org\r\n";
    const TAIL: &str = "MIME-Version: 1.0\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Transfer-Encoding: 7bit\r\nX-Mailer: sendmsg\r\n\r\n";

    #[test]
    fn a_plain_message_and_its_envelope() {
        let seen = host_with(json!({"ok": true}));
        let (r, _) = run(base(json!({"cc": "d@example.org", "bcc": "e@example.org"})));
        r.unwrap();
        host::set_smtp_hook(None);
        let req = seen.borrow()[0].clone();
        assert_eq!(req["host"], "127.0.0.1");
        assert_eq!(req["port"], 1025);
        assert_eq!(req["heloName"], "10.0.0.5");
        assert_eq!(req["from"], "b@example.org");
        assert_eq!(
            req["rcpt"],
            json!(["a@example.org", "d@example.org", "e@example.org"])
        );
        let m = sent(json!({}));
        assert_eq!(
            m,
            format!("{HEAD}Subject: S\r\n{TAIL}x\r\n"),
            "the message has no Bcc header"
        );
        assert!(!sent(json!({"bcc": "e@example.org"})).contains("Bcc"));
    }

    #[test]
    fn date_and_message_id_have_the_servers_shape() {
        let seen = host_with(json!({"ok": true}));
        run(base(json!({}))).0.unwrap();
        host::set_smtp_hook(None);
        let raw = String::from_utf8(textutil::base64_decode(
            seen.borrow()[0]["message"].as_str().unwrap(),
        ))
        .unwrap();
        let line = |name: &str| {
            raw.lines()
                .find(|l| l.starts_with(name))
                .unwrap()
                .to_string()
        };
        let date = line("Date: ");
        assert!(date.ends_with(" +0000 (GMT)"), "{date}");
        assert!(date.len() >= "Date: Mon, 1 Dec 2026 00:00:00 +0000 (GMT)".len());
        let id = line("Message-ID: ");
        assert!(
            id.starts_with("Message-ID: <") && id.ends_with("@[10.0.0.5]>"),
            "{id}"
        );
        let before_at = id.split('@').next().unwrap();
        assert_eq!(before_at.matches('.').count(), 2, "{id}");
    }

    #[test]
    fn a_missing_from_is_the_local_user() {
        let m = sent(json!({"from": ""}));
        assert!(
            m.starts_with("From: <tester@[10.0.0.5]>\r\nTo: a@example.org\r\n"),
            "{m}"
        );
    }

    #[test]
    fn bodies_are_7bit_or_base64() {
        // Observed on the server: caf\u{e9} + euro as UTF-8, ISO-8859-1, US-ASCII, line breaks.
        let m = sent(json!({"body": "caf\u{e9} \u{20ac}"}));
        assert!(
            m.ends_with(
                "Content-Transfer-Encoding: base64\r\nX-Mailer: sendmsg\r\n\r\nY2Fmw6kg4oKs\r\n"
            ),
            "{m}"
        );
        let m = sent(json!({"body": "caf\u{e9}", "charset": "ISO-8859-1"}));
        assert!(
            m.contains("charset=ISO-8859-1\r\n") && m.ends_with("\r\n\r\nY2Fm6Q==\r\n"),
            "{m}"
        );
        let m = sent(json!({"body": "caf\u{e9}", "charset": "US-ASCII"}));
        assert!(
            m.contains("charset=US-ASCII\r\n") && m.ends_with("\r\n\r\nY2Fm6Q==\r\n"),
            "{m}"
        );
        let m = sent(json!({"body": "abc", "charset": "ISO-8859-1"}));
        assert!(
            m.contains("charset=ISO-8859-1\r\nContent-Transfer-Encoding: 7bit")
                && m.ends_with("\r\n\r\nabc\r\n"),
            "{m}"
        );
        let m = sent(json!({"body": "caf\u{e9}", "charset": "UTF-8"}));
        assert!(
            m.contains("charset=UTF-8\r\n") && m.ends_with("\r\n\r\nY2Fmw6k=\r\n"),
            "{m}"
        );
        let m = sent(json!({"body": "caf\u{e9}", "charset": ""}));
        assert!(m.contains("charset=utf-8\r\n"), "{m}");
        let m = sent(json!({"body": "hello world this is long enough \u{e9}"}));
        assert!(
            m.ends_with("\r\n\r\naGVsbG8gd29ybGQgdGhpcyBpcyBsb25nIGVub3VnaCDDqQ==\r\n"),
            "{m}"
        );
    }

    #[test]
    fn line_breaks_and_the_last_line() {
        let body = |t: &str| {
            let m = sent(json!({"body": t}));
            m.split_once("\r\n\r\n").unwrap().1.to_string()
        };
        assert_eq!(body("x"), "x\r\n");
        assert_eq!(body("x\n"), "x\r\n");
        assert_eq!(body("x\n\n"), "x\r\n\r\n");
        assert_eq!(body("\n"), "\r\n");
        assert_eq!(body("\nx"), "\r\nx\r\n");
        assert_eq!(body("a\r\nb\rc\nd"), "a\r\nb\r\nc\r\nd\r\n");
        assert_eq!(body(""), "");
        assert_eq!(body("a\n.\n.b\nz"), "a\r\n.\r\n.b\r\nz\r\n");
        let long = "a".repeat(2000);
        assert_eq!(body(&long), format!("{long}\r\n"));
        assert_eq!(body("\u{e9}\rx"), "w6kNeA==\r\n");
        let m = body(&format!("\u{e9}{}", "a".repeat(58)));
        assert_eq!(
            m,
            "w6lhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFhYWFh\r\nYWFh\r\n"
        );
    }

    #[test]
    fn subjects() {
        let subject = |s: &str, extra: Value| {
            let mut input = json!({"subject": s});
            for (k, v) in extra.as_object().unwrap() {
                input[k] = v.clone();
            }
            let m = sent(input);
            let start = m.find("Subject: ");
            start.map(|i| {
                let rest = &m[i + 9..];
                rest[..rest.find("\r\nMIME-Version").unwrap()].to_string()
            })
        };
        let none = json!({});
        assert_eq!(subject("", none.clone()), None);
        assert_eq!(subject("a\tb", none.clone()).unwrap(), "a\tb");
        assert_eq!(subject("  hi there  ", none.clone()).unwrap(), "  hi there");
        assert_eq!(
            subject("caf\u{e9} \u{20ac}", none.clone()).unwrap(),
            "=?utf-8?Q?caf=C3=A9_=E2=82=AC?="
        );
        assert_eq!(
            subject("caf\u{e9}", json!({"subjectCharset": "ISO-8859-1"})).unwrap(),
            "=?ISO-8859-1?Q?caf=E9?="
        );
        assert_eq!(
            subject("caf\u{e9}", json!({"subjectCharset": "UTF-8"})).unwrap(),
            "=?UTF-8?Q?caf=C3=A9?="
        );
        assert_eq!(
            subject("abc", json!({"subjectCharset": "nope"})).unwrap(),
            "abc"
        );
        assert_eq!(
            subject("caf\u{e9} a=b_c?d", none.clone()).unwrap(),
            "=?utf-8?Q?caf=C3=A9_a=3Db=5Fc=3Fd?="
        );
        assert_eq!(
            subject("a\r\nX-Evil: 1", none.clone()).unwrap(),
            "a\r\n X-Evil: 1"
        );
        let words = "aaaa bbbb cccc dddd eeee ffff gggg hhhh iiii jjjj kkkk llll mmmm nnnn oooo pppp qqqq rrrr ssss tttt uuuu vvvv wwww xxxx yyyy zzzz";
        assert_eq!(
            subject(words, none.clone()).unwrap(),
            words.replace(" nnnn", "\r\n nnnn")
        );
        assert_eq!(
            subject(&format!("caf\u{e9} {words}"), none.clone()).unwrap(),
            "=?utf-8?Q?caf=C3=A9_aaaa_bbbb_cccc_dddd_eeee_fff?=\r\n =?utf-8?Q?f_gggg_hhhh_iiii_jjjj_kkkk_llll_mm?=\r\n =?utf-8?Q?mm_nnnn_oooo_pppp_qqqq_rrrr_ssss_?=\r\n =?utf-8?Q?tttt_uuuu_vvvv_wwww_xxxx_yyyy_zzzz?="
        );
        let hundred = "a".repeat(100);
        assert_eq!(subject(&hundred, none).unwrap(), hundred);
    }

    #[test]
    fn address_headers() {
        let to = |t: &str| {
            let m = sent(json!({"to": t}));
            let start = m.find("To: ").unwrap();
            let rest = &m[start + 4..];
            rest[..rest.find("\r\nSubject").unwrap()].to_string()
        };
        assert_eq!(
            to("a@example.org, c@example.org"),
            "a@example.org, c@example.org"
        );
        assert_eq!(
            to("Bob <a@example.org>, c@example.org"),
            "Bob <a@example.org>, c@example.org"
        );
        assert_eq!(to("<a@example.org>"), "a@example.org");
        assert_eq!(to("a@example.org (Bob)"), "Bob <a@example.org>");
        assert_eq!(
            to("\"Lee, Ann\" <a@example.org>"),
            "\"Lee, Ann\" <a@example.org>"
        );
        assert_eq!(to("a@example.org,"), "a@example.org");
        assert_eq!(
            to("a@example.org ,  c@example.org"),
            "a@example.org, c@example.org"
        );
        assert_eq!(to("A@Example.ORG"), "A@Example.ORG");
        assert_eq!(
            to("undisclosed: a@example.org, c@example.org;"),
            "undisclosed: a@example.org, c@example.org;"
        );
        assert_eq!(
            to("alice.longname@example.org, bob.longname@example.org, carol.longname@example.org, dave.longname@example.org, erin.longname@example.org, frank.longname@example.org"),
            "alice.longname@example.org, bob.longname@example.org,\r\n\tcarol.longname@example.org, dave.longname@example.org,\r\n\terin.longname@example.org, frank.longname@example.org"
        );
        assert_eq!(
            to("Alice Anderson <alice.longname@example.org>, Bob Brown <bob.longname@example.org>, Carol Clark <carol.longname@example.org>"),
            "Alice Anderson <alice.longname@example.org>,\r\n\tBob Brown <bob.longname@example.org>,\r\n\tCarol Clark <carol.longname@example.org>"
        );
        let m = sent(json!({"from": "Andr\u{e9} (x) <b@example.org>"}));
        assert!(
            m.contains("From: =?utf-8?Q?Andr=C3=A9_=28x=29?= <b@example.org>\r\n"),
            "{m}"
        );
        let m = sent(json!({"from": "Ann Lee <b@example.org>"}));
        assert!(m.contains("From: Ann Lee <b@example.org>\r\n"), "{m}");
        let m = sent(json!({"from": "  b@example.org  "}));
        assert!(m.contains("From: b@example.org\r\n"), "{m}");
    }

    #[test]
    fn the_envelope_uses_every_address() {
        let seen = host_with(json!({"ok": true}));
        let (r, _) = run(base(json!({
            "to": "a@example.org, Bob <c@example.org>, undisclosed: g@example.org, h@example.org;",
            "cc": "d@example.org (D)",
            "from": "Ann <b@example.org>",
        })));
        r.unwrap();
        host::set_smtp_hook(None);
        let req = seen.borrow()[0].clone();
        assert_eq!(req["from"], "b@example.org");
        assert_eq!(
            req["rcpt"],
            json!([
                "a@example.org",
                "c@example.org",
                "g@example.org",
                "h@example.org",
                "d@example.org"
            ])
        );
    }

    #[test]
    fn errors_come_in_the_servers_order() {
        // mailhost, then port, then from, then the recipients
        let no_host = {
            let _ = host_with(json!({"ok": true}));
            let mut p = base(json!({"to": ""}));
            p.as_object_mut().unwrap().remove("mailhost");
            p["mailhostPort"] = json!("abc");
            let (r, _) = run(p);
            host::set_smtp_hook(None);
            r.unwrap_err().message
        };
        assert_eq!(
            no_host,
            format!("{WRAP}[ISC.0068.9110] Invalid MAILHOST field: null")
        );
        assert_eq!(
            error(json!({"mailhostPort": "abc", "to": ""})),
            "For input string: \"abc\""
        );
        assert_eq!(
            error(json!({"mailhostPort": " 1025 "})),
            "For input string: \" 1025 \""
        );
        assert_eq!(
            error(json!({"from": "not an address", "to": ""})),
            "Local address contains control or whitespace"
        );
        assert_eq!(
            error(json!({"from": "b@example.org, c@example.org"})),
            "Illegal address"
        );
        assert_eq!(
            error(json!({"to": ""})),
            "[ISC.0068.9111] Invalid Message Recipient: null"
        );
        assert_eq!(
            error(json!({"to": "   "})),
            "[ISC.0068.9111] Invalid Message Recipient: null"
        );
        assert_eq!(
            error(json!({"to": "a@example.org;c@example.org"})),
            "Illegal semicolon, not in group"
        );
        assert_eq!(
            error(json!({"mailhostPort": "0"})),
            "Couldn't connect to host, port: 127.0.0.1, 0; timeout -1"
        );
        assert_eq!(
            error(json!({"mailhostPort": "99999"})),
            "port out of range:99999"
        );
        assert_eq!(
            error(json!({"subject": "caf\u{e9}", "subjectCharset": "nope"})),
            "Encoding error"
        );
        assert_eq!(
            error(json!({"charset": "nope"})),
            "IOException while sending message"
        );
    }

    #[test]
    fn ports() {
        assert_eq!(parse_port(""), Ok(25));
        assert_eq!(parse_port("-1"), Ok(25));
        assert_eq!(parse_port("+25"), Ok(25));
        assert_eq!(parse_port("1025"), Ok(1025));
        assert!(
            parse_port("a").is_err()
                && parse_port("-").is_err()
                && parse_port("99999999999").is_err()
        );
        let seen = host_with(json!({"ok": true}));
        run(base(json!({"mailhostPort": "", "mailhost": ""})))
            .0
            .unwrap();
        host::set_smtp_hook(None);
        assert_eq!(seen.borrow()[0]["port"], 25);
        assert_eq!(seen.borrow()[0]["host"], "127.0.0.1");
    }

    #[test]
    fn the_hosts_error_is_wrapped() {
        host::set_smtp_hook(Some(Box::new(|req| {
            if req.contains("\"local\"") {
                Ok(json!({"user": "u", "ip": "1.2.3.4"}).to_string())
            } else {
                Ok(json!({"error": "Connection refused: connect"}).to_string())
            }
        })));
        let (r, _) = run(base(json!({})));
        host::set_smtp_hook(None);
        assert_eq!(
            r.unwrap_err().message,
            format!("{WRAP}Connection refused: connect")
        );
    }

    #[test]
    fn without_a_host_the_service_says_so() {
        host::set_smtp_hook(None);
        let (r, _) = run(base(json!({})));
        assert!(r.unwrap_err().message.starts_with(NOT_AVAILABLE));
    }

    #[test]
    fn unsupported_inputs_are_refused() {
        let _ = host_with(json!({"ok": true}));
        for (name, value) in [
            ("auth", json!({"user": "u", "pass": "p"})),
            ("secure", json!({"type": "starttls"})),
            ("attachments", json!([{"name": "a.txt"}])),
            ("mimeStream", json!("x")),
            ("$connectionAlias", json!("alias")),
        ] {
            let (r, _) = run(base(json!({ name: value })));
            assert_eq!(
                r.unwrap_err().message,
                format!("pub.client:smtp does not support {name} in this runtime")
            );
        }
        // empty values and properties change nothing
        let (r, _) = run(base(
            json!({"auth": {}, "secure": {"type": ""}, "attachments": [], "properties": [{"name": "x", "value": "1"}]}),
        ));
        r.unwrap();
        host::set_smtp_hook(None);
    }
}
