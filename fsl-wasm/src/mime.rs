//! `pub.mime`: MIME messages held in a `mimeData` Document.
//!
//! Checked on a real Integration Server 11.1 (2026-12-09 and 10, deployed flow `Sandbox/testMime`):
//! - On the server `mimeData` is an `IData` `{headers, part, part, ...}` with a repeated `part` key.
//!   A JSON object cannot repeat a key, so `part` is an array here (an object with a single part
//!   is read too). A part is `{headers, content}`, and a part read from a message also has
//!   `smime: "false"`. `content` is an input stream handle. Header names repeat on the server
//!   (`addMimeHeader` appends); here a repeated name replaces the earlier value.
//! - `createMimeData` with an input stream reads a multipart message. It keeps the header names and
//!   their order, adds `content-transfer-encoding: 7bit` (lower case) to the message and to every
//!   part that has none, and stores part content as it was read (still transfer-encoded). It also
//!   returns `encrypted`, `signed` and `certsOnly` as `"false"`. Without a stream the result is
//!   `{headers}` from `mimeHeader`. `subType` and `decodeHeaders` show no effect.
//! - `addBodyPart` keeps plain content. The part headers are the `mimeHeader` entries, then
//!   `content-type`, `content-description` (when given) and `content-transfer-encoding` (`encoding`,
//!   default `7bit`, not checked until the envelope is written). `multipart` is `yes` (default,
//!   append) or anything else (one part: with `replace` `no` it fails with `[ISS.0086.9034]`,
//!   otherwise the part is replaced). `isEnvStream` `true` has no effect.
//! - `getBodyPartContent` and `getBodyPartHeader` select a part by `contentID` (the whole
//!   `Content-ID` value, with `<>`) or by `index` (default 0). Content of a part read from a message
//!   is decoded (base64 and quoted-printable); content of an added part is returned as stored. An
//!   unknown part gives `content: null` and no header output. `decodeHeaders` `true` decodes
//!   RFC 2047 words in the copy it returns.
//! - `getContentType` is the root `Content-Type` without parameters, `text/plain` when there is
//!   none (also when the only part is `text/html`). `getNumParts` is a string.
//! - `getEnvelopeStream` writes CRLF lines. A part envelope is `Content-Type`, then
//!   `content-transfer-encoding`, then the other headers (names compared without case, first
//!   spelling and last value kept), a blank line and the body, without a final CRLF. The body of an
//!   added part is encoded as its `content-transfer-encoding` says (base64, quoted-printable,
//!   uuencode; 7bit, 8bit and binary as they are; anything else fails with `Unknown encoding: X`).
//!   The whole message starts with `Date`, `Message-ID`, the other root headers, `MIME-Version`,
//!   `Content-Type` and `content-transfer-encoding`. Two or more added parts give
//!   `multipart/mixed; boundary="----=_Part_N_R.T"`; exactly one added part gives a single-part
//!   message with that part's type and encoding; a message read with `createMimeData` keeps its own
//!   `Content-Type`. `suppressHeaders` removes headers from the root and all parts (not from a part
//!   envelope). A `contentID`, or an `index` with no part, fails with a Java NullPointerException
//!   text. `createMultipart` and `returnMimeMessage` have no visible effect.
//! - `mergeHeaderAndBody` writes `Name: value` lines, a blank line and `body.bytes`.
//!   `releaseBodyPartReferenceInTSpace` fails with `[ISC.0064.18999] {0}` for a part with no Tspace
//!   reference (the only case checked).
//!
//! Not checked on the server, so refused (a clear error) or an assumption:
//! - Refused: `createMimeData` from a message that is not `multipart/*` with a `boundary`, or with
//!   both `input` and `mimeHeader`; `addBodyPart` with `content` that is not a stream, with
//!   `isEnvStream` other than `true`, `false` or `no`, with no content type, with `multipart` `no`
//!   on a message of several parts, or with `replace` other than `yes` and `no`; the whole envelope
//!   of a message with no parts, or built with `addBodyPart` on top of root headers, or of a single
//!   part that has headers other than type and encoding; `suppressHeaders` naming `Content-Type`,
//!   `content-transfer-encoding`, `MIME-Version`, `Date` or `Message-ID`; `mergeHeaderAndBody` with
//!   `body.stream` or `body.string`.
//! - Assumed: lower case header names are found without regard to case; a message with no root
//!   `Content-Type` has the type `text/plain`; a part wins over a stream only by `contentID`; a
//!   `Date`, `Message-ID` or `MIME-Version` header of a message read from a stream is kept;
//!   base64 lines are 76 characters long; the `Message-ID` host is `[127.0.0.1]`; a folded header
//!   keeps its line breaks; a header that is repeated in the message keeps its last value.
//!
//! Not supported: `getEnvelopeStream` with `returnMimeMessage` (no `mimeMessage` is returned).

use std::cell::{Cell, RefCell};
use std::collections::HashSet;

use serde_json::{json, Map, Value};

use crate::error::FlowError;
use crate::iostreams;
use crate::services::{check_generated_size, list, set, Res};
use crate::textutil;
use crate::value::to_text;

type Obj = Map<String, Value>;

/// Most parts one message may have, and the most headers one part may have.
const MAX_PARTS: usize = 1000;
const MAX_HEADERS: usize = 1000;

const NPE: &str = "Cannot invoke \"com.wm.net.mime.MimeDataUtil$InputStreamDataSource.getBytes()\" because \"is\" is null";

thread_local! {
    /// Ids of the streams that hold transfer-encoded content (parts read from a message).
    static ENCODED: RefCell<HashSet<u64>> = RefCell::new(HashSet::new());
    static COUNTER: Cell<u64> = const { Cell::new(0) };
}

/// Forgets which streams hold encoded content. Called at the start of a run.
pub fn reset() {
    ENCODED.with(|e| e.borrow_mut().clear());
}

fn is_encoded(content: Option<&Value>) -> bool {
    iostreams::stream_id(content).is_some_and(|id| ENCODED.with(|e| e.borrow().contains(&id)))
}

fn next_count() -> u64 {
    COUNTER.with(|c| {
        c.set(c.get() + 1);
        c.get()
    })
}

/// Dispatches a `pub.mime:*` service call.
pub fn call(name: &str, p: &mut Value) -> Res {
    match name {
        "pub.mime:createMimeData" => create_mime_data(p),
        "pub.mime:addMimeHeader" => add_mime_header(p),
        "pub.mime:addBodyPart" => add_body_part(p),
        "pub.mime:getMimeHeader" => get_mime_header(p),
        "pub.mime:getNumParts" => get_num_parts(p),
        "pub.mime:getContentType" => {
            let t = content_type(p)?;
            set(p, "contentType", Value::String(t))
        }
        "pub.mime:getPrimaryContentType" => {
            let t = content_type(p)?;
            let primary = t.split('/').next().unwrap_or("").trim().to_string();
            set(p, "primContentType", Value::String(primary))
        }
        "pub.mime:getSubContentType" => {
            let t = content_type(p)?;
            let sub = t.split_once('/').map_or("", |(_, s)| s).trim().to_string();
            set(p, "subContentType", Value::String(sub))
        }
        "pub.mime:getBodyPartContent" => get_body_part_content(p),
        "pub.mime:getBodyPartHeader" => get_body_part_header(p),
        "pub.mime:getEnvelopeStream" => get_envelope_stream(p),
        "pub.mime:mergeHeaderAndBody" => merge_header_and_body(p),
        "pub.mime:releaseBodyPartReferenceInTSpace" => {
            doc(p)?;
            Err(FlowError::service("[ISC.0064.18999] {0}"))
        }
        other => Err(FlowError::service(format!("{other} is not supported"))),
    }
}

// ----- errors and input access -------------------------------------------------------------

fn missing(name: &str) -> FlowError {
    FlowError::service(format!("[ISS.0086.9249] Missing Parameter: {name}"))
}

fn unchecked(what: &str) -> FlowError {
    FlowError::service(format!(
        "{what} was not checked on a real Integration Server, so it is not supported"
    ))
}

fn doc(p: &Value) -> Result<&Obj, FlowError> {
    match p.get("mimeData") {
        None | Some(Value::Null) => Err(missing("mimeData")),
        Some(Value::Object(m)) => Ok(m),
        Some(_) => Err(FlowError::service("mimeData is not a MIME document")),
    }
}

fn doc_mut(p: &mut Value) -> Result<&mut Obj, FlowError> {
    match p.get_mut("mimeData") {
        None | Some(Value::Null) => Err(missing("mimeData")),
        Some(Value::Object(m)) => Ok(m),
        Some(_) => Err(FlowError::service("mimeData is not a MIME document")),
    }
}

/// Input as text; `None` when it is missing, null or empty.
fn text_in(p: &Value, name: &str) -> Option<String> {
    p.get(name)
        .filter(|v| !v.is_null())
        .map(to_text)
        .filter(|t| !t.is_empty())
}

fn parts_of(d: &Obj) -> Vec<&Obj> {
    match d.get("part") {
        Some(Value::Array(a)) => a.iter().filter_map(Value::as_object).collect(),
        Some(Value::Object(o)) => vec![o],
        _ => Vec::new(),
    }
}

/// The parts as an array that can be changed (a single part object becomes an array).
fn parts_mut(d: &mut Obj) -> &mut Vec<Value> {
    let current = d.remove("part");
    let items = match current {
        Some(Value::Array(a)) => a,
        Some(v @ Value::Object(_)) => vec![v],
        _ => Vec::new(),
    };
    d.insert("part".into(), Value::Array(items));
    match d.get_mut("part") {
        Some(Value::Array(a)) => a,
        _ => unreachable!("part was just set to an array"),
    }
}

fn headers_of(o: &Obj) -> Option<&Obj> {
    o.get("headers").and_then(Value::as_object)
}

/// The last value of the header called `lower` (compared without case).
fn header(h: Option<&Obj>, lower: &str) -> Option<String> {
    h?.iter()
        .rev()
        .find(|(k, _)| k.eq_ignore_ascii_case(lower))
        .map(|(_, v)| to_text(v))
}

/// Headers as `(name, value)` in order, a name that repeats (without case) keeping its first
/// spelling and position and its last value.
fn merged(h: Option<&Obj>) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    for (k, v) in h.into_iter().flatten() {
        let t = to_text(v);
        match out.iter_mut().find(|(n, _)| n.eq_ignore_ascii_case(k)) {
            Some(e) => e.1 = t,
            None => out.push((k.clone(), t)),
        }
    }
    out
}

fn is_named(name: &str, lower: &str) -> bool {
    name.eq_ignore_ascii_case(lower)
}

/// The stored bytes of a part and whether they are still transfer-encoded.
fn part_bytes(part: &Obj) -> Result<(Vec<u8>, bool), FlowError> {
    let content = part.get("content");
    let bytes = iostreams::all_bytes(content)?.unwrap_or_default();
    Ok((bytes, is_encoded(content)))
}

// ----- transfer encodings ------------------------------------------------------------------

fn encode_base64(bytes: &[u8]) -> Vec<u8> {
    let text = textutil::base64_encode(bytes, false);
    let mut out = Vec::with_capacity(text.len() + text.len() / 38);
    for (i, line) in text.as_bytes().chunks(76).enumerate() {
        if i > 0 {
            out.extend_from_slice(b"\r\n");
        }
        out.extend_from_slice(line);
    }
    out
}

fn hex(n: u8) -> u8 {
    b"0123456789ABCDEF"[(n & 15) as usize]
}

/// Quoted-printable: line breaks stay as they are, lines are cut with `=` before column 76.
fn encode_qp(bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(bytes.len() + bytes.len() / 8);
    let mut col = 0usize;
    let mut i = 0usize;
    while i < bytes.len() {
        let b = bytes[i];
        if b == b'\r' && bytes.get(i + 1) == Some(&b'\n') {
            out.extend_from_slice(b"\r\n");
            col = 0;
            i += 2;
            continue;
        }
        if b == b'\n' {
            out.push(b'\n');
            col = 0;
            i += 1;
            continue;
        }
        let at_line_end = matches!(bytes.get(i + 1), None | Some(b'\r') | Some(b'\n'));
        let encode = b == b'='
            || b == b'\r'
            || (b < 32 && b != b'\t')
            || b >= 127
            || ((b == b' ' || b == b'\t') && at_line_end);
        let width = if encode { 3 } else { 1 };
        if col + width > 75 {
            out.extend_from_slice(b"=\r\n");
            col = 0;
        }
        if encode {
            out.extend_from_slice(&[b'=', hex(b >> 4), hex(b)]);
        } else {
            out.push(b);
        }
        col += width;
        i += 1;
    }
    out
}

fn unhex(b: u8) -> Option<u8> {
    (b as char).to_digit(16).map(|d| d as u8)
}

fn decode_qp(bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] != b'=' {
            out.push(bytes[i]);
            i += 1;
            continue;
        }
        if bytes.get(i + 1) == Some(&b'\n') {
            i += 2;
        } else if bytes.get(i + 1) == Some(&b'\r') && bytes.get(i + 2) == Some(&b'\n') {
            i += 3;
        } else if let (Some(h), Some(l)) = (
            bytes.get(i + 1).and_then(|b| unhex(*b)),
            bytes.get(i + 2).and_then(|b| unhex(*b)),
        ) {
            out.push(h << 4 | l);
            i += 3;
        } else {
            out.push(b'=');
            i += 1;
        }
    }
    out
}

/// uuencode as Integration Server writes it: 45 bytes per line, a missing byte of the last group
/// counts as 1, then a line of one space and `end`.
fn encode_uu(bytes: &[u8]) -> Vec<u8> {
    let mut out = b"begin 644 encoder.buf\r\n".to_vec();
    for chunk in bytes.chunks(45) {
        out.push((chunk.len() as u8 & 0x3f) + b' ');
        let mut i = 0;
        while i < chunk.len() {
            let a = chunk[i];
            let b = chunk.get(i + 1).copied().unwrap_or(1);
            let c = chunk.get(i + 2).copied().unwrap_or(1);
            i += 3;
            for v in [
                a >> 2 & 0x3f,
                (a << 4 & 0x30) | (b >> 4 & 0xf),
                (b << 2 & 0x3c) | (c >> 6 & 0x3),
                c & 0x3f,
            ] {
                out.push(v + b' ');
            }
        }
        out.push(b'\n');
    }
    out.extend_from_slice(b" \nend\r\n");
    out
}

/// Encodes the stored content of an added part as its `content-transfer-encoding` says.
fn encode_body(bytes: &[u8], encoding: &str) -> Result<Vec<u8>, FlowError> {
    match encoding.trim().to_ascii_lowercase().as_str() {
        "7bit" | "8bit" | "binary" => Ok(bytes.to_vec()),
        "base64" => Ok(encode_base64(bytes)),
        "quoted-printable" => Ok(encode_qp(bytes)),
        "uuencode" | "x-uuencode" | "x-uue" | "uue" => Ok(encode_uu(bytes)),
        _ => Err(FlowError::service(format!("Unknown encoding: {encoding}"))),
    }
}

/// Decodes the content of a part read from a message.
fn decode_body(bytes: &[u8], encoding: &str) -> Vec<u8> {
    match encoding.trim().to_ascii_lowercase().as_str() {
        "base64" => textutil::base64_decode(&String::from_utf8_lossy(bytes)),
        "quoted-printable" => decode_qp(bytes),
        _ => bytes.to_vec(),
    }
}

/// Decodes the RFC 2047 words (`=?utf-8?Q?caf=C3=A9?=`) of a header value. White space between two
/// words is dropped; a word with an unknown charset or a bad payload stays as it is.
fn decode_words(text: &str) -> String {
    enum Seg {
        Lit(String),
        Word(String),
    }
    let mut segs: Vec<Seg> = Vec::new();
    let mut rest = text;
    while !rest.is_empty() {
        let Some(start) = rest.find("=?") else {
            segs.push(Seg::Lit(rest.to_string()));
            break;
        };
        let (before, tail) = rest.split_at(start);
        let decoded = decode_word(tail);
        match decoded {
            Some((word, used)) => {
                if !before.is_empty() {
                    segs.push(Seg::Lit(before.to_string()));
                }
                segs.push(Seg::Word(word));
                rest = &tail[used..];
            }
            None => {
                segs.push(Seg::Lit(format!("{before}=?")));
                rest = &tail[2..];
            }
        }
    }
    let mut out = String::new();
    for (i, seg) in segs.iter().enumerate() {
        match seg {
            Seg::Word(w) => out.push_str(w),
            Seg::Lit(l) => {
                let between = i > 0
                    && i + 1 < segs.len()
                    && matches!(segs[i - 1], Seg::Word(_))
                    && matches!(segs[i + 1], Seg::Word(_))
                    && l.chars().all(char::is_whitespace);
                if !between {
                    out.push_str(l);
                }
            }
        }
    }
    out
}

/// One encoded word at the start of `s`: the decoded text and the bytes it used.
fn decode_word(s: &str) -> Option<(String, usize)> {
    let body = s.strip_prefix("=?")?;
    let (charset, body) = body.split_once('?')?;
    let (enc, body) = body.split_once('?')?;
    let (payload, _) = body.split_once("?=")?;
    if payload.contains(char::is_whitespace) || charset.is_empty() {
        return None;
    }
    let used = 2 + charset.len() + 1 + enc.len() + 1 + payload.len() + 2;
    let bytes = match enc {
        "B" | "b" => textutil::base64_decode(payload),
        "Q" | "q" => decode_qp(payload.replace('_', " ").as_bytes()),
        _ => return None,
    };
    let charset = charset.split('*').next().unwrap_or(charset);
    let text = textutil::decode_bytes(&bytes, charset).ok()?;
    Some((text, used))
}

// ----- reading a message -------------------------------------------------------------------

/// Splits `bytes` at the first blank line: the header block and the body.
fn split_head(bytes: &[u8]) -> (&[u8], &[u8]) {
    if let Some(rest) = bytes.strip_prefix(b"\r\n") {
        return (&[], rest);
    }
    if let Some(rest) = bytes.strip_prefix(b"\n") {
        return (&[], rest);
    }
    for i in 0..bytes.len() {
        if bytes[i] != b'\n' {
            continue;
        }
        if bytes.get(i + 1) == Some(&b'\n') {
            return (&bytes[..i], &bytes[i + 2..]);
        }
        if bytes.get(i + 1) == Some(&b'\r') && bytes.get(i + 2) == Some(&b'\n') {
            return (&bytes[..i], &bytes[i + 3..]);
        }
    }
    (bytes, &[])
}

/// Reads a header block. A folded line keeps its line break; a name that repeats keeps its last
/// value. A line with no colon is skipped.
fn parse_headers(block: &[u8]) -> Result<Obj, FlowError> {
    let text = String::from_utf8_lossy(block);
    let mut lines: Vec<(String, String)> = Vec::new();
    for line in text.split('\n') {
        let line = line.strip_suffix('\r').unwrap_or(line);
        if line.starts_with(' ') || line.starts_with('\t') {
            if let Some(last) = lines.last_mut() {
                last.1.push_str("\r\n");
                last.1.push_str(line);
            }
        } else if let Some((n, v)) = line.split_once(':') {
            lines.push((n.trim_end().to_string(), v.trim_start().to_string()));
        }
    }
    if lines.len() > MAX_HEADERS {
        return Err(FlowError::service(format!(
            "a message part has more than {MAX_HEADERS} headers"
        )));
    }
    let mut m = Obj::new();
    for (n, v) in lines {
        m.insert(n, Value::String(v));
    }
    Ok(m)
}

/// The `boundary` parameter of a Content-Type value.
fn boundary_of(content_type: &str) -> Option<String> {
    content_type.split(';').skip(1).find_map(|param| {
        let (k, v) = param.split_once('=')?;
        if !k.trim().eq_ignore_ascii_case("boundary") {
            return None;
        }
        let v = v.trim().trim_matches('"');
        (!v.is_empty()).then(|| v.to_string())
    })
}

/// Adds `content-transfer-encoding: 7bit` when there is no such header.
fn add_default_encoding(h: &mut Obj) {
    if header(Some(h), "content-transfer-encoding").is_none() {
        h.insert(
            "content-transfer-encoding".into(),
            Value::String("7bit".into()),
        );
    }
}

/// A `mimeData` Document from a multipart message.
fn parse_message(bytes: &[u8]) -> Result<Value, FlowError> {
    let (head, body) = split_head(bytes);
    let mut headers = parse_headers(head)?;
    let ct = header(Some(&headers), "content-type").unwrap_or_default();
    let boundary = if ct
        .trim_start()
        .to_ascii_lowercase()
        .starts_with("multipart/")
    {
        boundary_of(&ct)
    } else {
        None
    };
    let Some(boundary) = boundary else {
        return Err(unchecked(
            "createMimeData from a message that is not multipart with a boundary",
        ));
    };
    add_default_encoding(&mut headers);
    let delim = format!("--{boundary}").into_bytes();

    let mut regions: Vec<(usize, usize)> = Vec::new();
    let mut open: Option<usize> = None;
    let close = |start: usize, at: usize| {
        let mut end = at;
        if body[start..end].ends_with(b"\r\n") {
            end -= 2;
        } else if body[start..end].ends_with(b"\n") {
            end -= 1;
        }
        (start, end)
    };
    let mut pos = 0usize;
    while pos < body.len() {
        let eol = body[pos..]
            .iter()
            .position(|&b| b == b'\n')
            .map_or(body.len(), |i| pos + i);
        let next = (eol + 1).min(body.len());
        let line = body[pos..eol].trim_ascii_end();
        if let Some(rest) = line.strip_prefix(delim.as_slice()) {
            if rest.is_empty() || rest == b"--" {
                if let Some(start) = open.take() {
                    regions.push(close(start, pos));
                }
                if rest.is_empty() {
                    open = Some(next);
                } else {
                    break;
                }
            }
        }
        pos = next;
    }
    if let Some(start) = open {
        regions.push(close(start, body.len()));
    }
    if regions.is_empty() {
        return Err(FlowError::service("the message has no body part"));
    }
    if regions.len() > MAX_PARTS {
        return Err(FlowError::service(format!(
            "the message has more than {MAX_PARTS} parts"
        )));
    }
    let mut parts = Vec::with_capacity(regions.len());
    for (start, end) in regions {
        let (h, b) = split_head(&body[start..end]);
        let mut part_headers = parse_headers(h)?;
        add_default_encoding(&mut part_headers);
        let content = iostreams::new_stream(b.to_vec())?;
        if let Some(id) = iostreams::stream_id(Some(&content)) {
            ENCODED.with(|e| e.borrow_mut().insert(id));
        }
        parts.push(json!({
            "smime": "false",
            "headers": Value::Object(part_headers),
            "content": content,
        }));
    }
    Ok(json!({"headers": Value::Object(headers), "part": parts}))
}

// ----- the message services ----------------------------------------------------------------

fn create_mime_data(p: &mut Value) -> Res {
    let header_input = match p.get("mimeHeader") {
        None | Some(Value::Null) => None,
        Some(Value::Object(m)) => Some(m.clone()),
        Some(_) => return Err(FlowError::service("mimeHeader is not a Document")),
    };
    let has_stream = p.get("input").is_some_and(|v| !v.is_null());
    let data = if has_stream {
        if header_input.is_some() {
            return Err(unchecked("createMimeData with both input and mimeHeader"));
        }
        let bytes = iostreams::take_rest(p.get("input"))?
            .ok_or_else(|| FlowError::service("input is not an input stream"))?;
        let data = parse_message(&bytes)?;
        for name in ["encrypted", "signed", "certsOnly"] {
            set(p, name, Value::String("false".into()))?;
        }
        data
    } else {
        let mut headers = Obj::new();
        for (k, v) in header_input.iter().flatten() {
            headers.insert(k.clone(), Value::String(to_text(v)));
        }
        json!({"headers": Value::Object(headers)})
    };
    set(p, "mimeData", data)
}

fn add_mime_header(p: &mut Value) -> Res {
    let new = match p.get("mimeHeader") {
        None | Some(Value::Null) => return Err(missing("mimeHeader")),
        Some(Value::Object(m)) => m.clone(),
        Some(_) => return Err(FlowError::service("mimeHeader is not a Document")),
    };
    let d = doc_mut(p)?;
    let slot = d
        .entry("headers")
        .or_insert_with(|| Value::Object(Obj::new()));
    if !slot.is_object() {
        *slot = Value::Object(Obj::new());
    }
    if let Value::Object(h) = slot {
        for (k, v) in new {
            h.insert(k, Value::String(to_text(&v)));
        }
    }
    Ok(())
}

fn add_body_part(p: &mut Value) -> Res {
    doc(p)?;
    let bytes = match p.get("content") {
        None | Some(Value::Null) => return Err(missing("content")),
        v => iostreams::take_rest(v)?.ok_or_else(|| {
            FlowError::service("content must be an input stream; other types were not checked on a real Integration Server")
        })?,
    };
    check_generated_size(bytes.len())?;
    match text_in(p, "isEnvStream").as_deref() {
        None | Some("true" | "false" | "no") => {}
        Some(_) => return Err(unchecked("addBodyPart with this isEnvStream")),
    }
    let mut headers = Obj::new();
    match p.get("mimeHeader") {
        None | Some(Value::Null) => {}
        Some(Value::Object(m)) => {
            for (k, v) in m {
                headers.insert(k.clone(), Value::String(to_text(v)));
            }
        }
        Some(_) => return Err(FlowError::service("mimeHeader is not a Document")),
    }
    match text_in(p, "contenttype") {
        Some(ct) => {
            headers.insert("content-type".into(), Value::String(ct));
        }
        None if header(Some(&headers), "content-type").is_some() => {}
        None => return Err(unchecked("addBodyPart with no content type")),
    }
    if let Some(d) = text_in(p, "description") {
        headers.insert("content-description".into(), Value::String(d));
    }
    let encoding = text_in(p, "encoding").unwrap_or_else(|| "7bit".into());
    headers.insert("content-transfer-encoding".into(), Value::String(encoding));
    let append = matches!(text_in(p, "multipart").as_deref(), None | Some("yes"));
    let replace = text_in(p, "replace");
    let content = iostreams::new_stream(bytes)?;
    let d = doc_mut(p)?;
    let parts = parts_mut(d);
    if !append && !parts.is_empty() {
        match replace.as_deref() {
            Some("no") => {
                return Err(FlowError::service(
                    "[ISS.0086.9034] Message content is not empty",
                ))
            }
            None | Some("yes") if parts.len() == 1 => parts.clear(),
            None | Some("yes") => {
                return Err(unchecked("addBodyPart with multipart no on several parts"))
            }
            Some(_) => return Err(unchecked("addBodyPart with this replace")),
        }
    }
    if parts.len() >= MAX_PARTS {
        return Err(FlowError::service(format!(
            "a message cannot have more than {MAX_PARTS} parts"
        )));
    }
    parts.push(json!({"headers": Value::Object(headers), "content": content}));
    Ok(())
}

fn get_mime_header(p: &mut Value) -> Res {
    let h = headers_of(doc(p)?).cloned().unwrap_or_default();
    set(p, "mimeHeader", Value::Object(h))
}

fn get_num_parts(p: &mut Value) -> Res {
    let n = parts_of(doc(p)?).len();
    set(p, "numParts", Value::String(n.to_string()))
}

/// The root Content-Type without its parameters; `text/plain` when there is none.
fn content_type(p: &Value) -> Result<String, FlowError> {
    let d = doc(p)?;
    Ok(header(headers_of(d), "content-type")
        .map(|v| v.split(';').next().unwrap_or("").trim().to_string())
        .unwrap_or_else(|| "text/plain".into()))
}

// ----- body parts --------------------------------------------------------------------------

/// `index`: `None` when it is empty; a negative index selects nothing.
fn index_of(p: &Value) -> Result<Option<i64>, FlowError> {
    match text_in(p, "index") {
        None => Ok(None),
        Some(t) => t.trim().parse::<i64>().map(Some).map_err(|_| {
            FlowError::service(format!(
                "java.lang.NumberFormatException: For input string: \"{t}\""
            ))
        }),
    }
}

/// The part `contentID` or `index` (default 0) selects.
fn select<'a>(p: &Value, d: &'a Obj) -> Result<Option<&'a Obj>, FlowError> {
    let parts = parts_of(d);
    if let Some(cid) = text_in(p, "contentID") {
        return Ok(parts
            .into_iter()
            .find(|part| header(headers_of(part), "content-id").is_some_and(|v| v == cid)));
    }
    let i = index_of(p)?.unwrap_or(0);
    Ok(usize::try_from(i).ok().and_then(|i| parts.get(i).copied()))
}

fn get_body_part_content(p: &mut Value) -> Res {
    let (bytes, encoded, cte) = match select(p, doc(p)?)? {
        Some(part) => {
            let (bytes, encoded) = part_bytes(part)?;
            (
                bytes,
                encoded,
                header(headers_of(part), "content-transfer-encoding"),
            )
        }
        None => return set(p, "content", Value::Null),
    };
    let bytes = if encoded {
        decode_body(&bytes, &cte.unwrap_or_default())
    } else {
        bytes
    };
    set(p, "content", iostreams::new_stream(bytes)?)?;
    for name in ["encrypted", "signed", "certsOnly"] {
        set(p, name, Value::String("false".into()))?;
    }
    Ok(())
}

fn get_body_part_header(p: &mut Value) -> Res {
    let decode = text_in(p, "decodeHeaders").is_some_and(|t| t.trim().eq_ignore_ascii_case("true"));
    let Some(part) = select(p, doc(p)?)? else {
        return Ok(());
    };
    let mut h = headers_of(part).cloned().unwrap_or_default();
    if decode {
        for v in h.values_mut() {
            if let Value::String(t) = v {
                *t = decode_words(t);
            }
        }
    }
    set(p, "mimeHeader", Value::Object(h))
}

// ----- the envelope ------------------------------------------------------------------------

fn put(out: &mut Vec<u8>, name: &str, value: &str) {
    out.extend_from_slice(name.as_bytes());
    out.extend_from_slice(b": ");
    out.extend_from_slice(value.as_bytes());
    out.extend_from_slice(b"\r\n");
}

fn rand_u32() -> u32 {
    (crate::host::random_f64() * 4_294_967_296.0) as u32
}

fn date_header(now: i64) -> String {
    let text = crate::datetime::format(now, 0, "EEE, dd MMM yyyy HH:mm:ss").unwrap_or_default();
    format!("{text} +0000 (GMT)")
}

fn message_id(now: i64) -> String {
    format!("<{}.{}.{now}@[127.0.0.1]>", rand_u32() as i32, next_count())
}

/// A part: its headers (`suppress` lists lower-case names to leave out), a blank line and the
/// body, without a final line break.
fn part_envelope(part: &Obj, suppress: &[String]) -> Result<Vec<u8>, FlowError> {
    let h = merged(headers_of(part));
    let mut out = Vec::new();
    if let Some((_, v)) = h.iter().find(|(n, _)| is_named(n, "content-type")) {
        put(&mut out, "Content-Type", v);
    }
    let cte = h
        .iter()
        .find(|(n, _)| is_named(n, "content-transfer-encoding"));
    if let Some((n, v)) = cte {
        put(&mut out, n, v);
    }
    for (n, v) in &h {
        let lower = n.to_ascii_lowercase();
        if lower == "content-type"
            || lower == "content-transfer-encoding"
            || suppress.contains(&lower)
        {
            continue;
        }
        put(&mut out, n, v);
    }
    out.extend_from_slice(b"\r\n");
    let (bytes, encoded) = part_bytes(part)?;
    if encoded {
        out.extend_from_slice(&bytes);
    } else {
        let encoding = cte.map_or("7bit", |(_, v)| v.as_str());
        out.extend_from_slice(&encode_body(&bytes, encoding)?);
    }
    check_generated_size(out.len())?;
    Ok(out)
}

/// The whole message.
fn whole_envelope(d: &Obj, suppress: &[String]) -> Result<Vec<u8>, FlowError> {
    let parts = parts_of(d);
    if parts.is_empty() {
        return Err(unchecked("getEnvelopeStream of a message with no part"));
    }
    let root = merged(headers_of(d));
    let root_ct = root
        .iter()
        .find(|(n, _)| is_named(n, "content-type"))
        .map(|(_, v)| v.clone());
    let boundary = root_ct.as_deref().and_then(boundary_of);
    if boundary.is_none() && !root.is_empty() {
        return Err(unchecked(
            "getEnvelopeStream of a message built from root headers and addBodyPart",
        ));
    }
    let get = |name: &str| {
        root.iter()
            .find(|(n, _)| is_named(n, name))
            .map(|(_, v)| v.clone())
    };
    let now = crate::host::now_millis();
    let mut out = Vec::new();
    put(
        &mut out,
        "Date",
        &get("date").unwrap_or_else(|| date_header(now)),
    );
    put(
        &mut out,
        "Message-ID",
        &get("message-id").unwrap_or_else(|| message_id(now)),
    );
    let mime_version = get("mime-version").unwrap_or_else(|| "1.0".into());
    if let (Some(boundary), Some(ct)) = (&boundary, &root_ct) {
        for (n, v) in &root {
            let lower = n.to_ascii_lowercase();
            if matches!(
                lower.as_str(),
                "date"
                    | "message-id"
                    | "mime-version"
                    | "content-type"
                    | "content-transfer-encoding"
            ) || suppress.contains(&lower)
            {
                continue;
            }
            put(&mut out, n, v);
        }
        put(&mut out, "MIME-Version", &mime_version);
        put(&mut out, "Content-Type", ct);
        if let Some((n, v)) = root
            .iter()
            .find(|(n, _)| is_named(n, "content-transfer-encoding"))
        {
            put(&mut out, n, v);
        }
        out.extend_from_slice(b"\r\n");
        write_parts(&mut out, &parts, boundary, suppress)?;
    } else if parts.len() == 1 {
        let part = parts[0];
        let others = merged(headers_of(part)).iter().any(|(n, _)| {
            !is_named(n, "content-type") && !is_named(n, "content-transfer-encoding")
        });
        if others {
            return Err(unchecked(
                "getEnvelopeStream of one part that has headers other than its type and encoding",
            ));
        }
        put(&mut out, "MIME-Version", &mime_version);
        out.extend_from_slice(&part_envelope(part, &[])?);
    } else {
        let boundary = format!("----=_Part_{}_{}.{now}", next_count(), rand_u32() as i32);
        put(&mut out, "MIME-Version", &mime_version);
        put(
            &mut out,
            "Content-Type",
            &format!("multipart/mixed; boundary=\"{boundary}\""),
        );
        out.extend_from_slice(b"\r\n");
        write_parts(&mut out, &parts, &boundary, suppress)?;
    }
    check_generated_size(out.len())?;
    Ok(out)
}

/// The parts, each after a delimiter line `--{boundary}`, and the closing delimiter.
fn write_parts(
    out: &mut Vec<u8>,
    parts: &[&Obj],
    boundary: &str,
    suppress: &[String],
) -> Result<(), FlowError> {
    for part in parts {
        out.extend_from_slice(format!("--{boundary}\r\n").as_bytes());
        out.extend_from_slice(&part_envelope(part, suppress)?);
        out.extend_from_slice(b"\r\n");
        check_generated_size(out.len())?;
    }
    out.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());
    Ok(())
}

fn suppressed(p: &Value) -> Result<Vec<String>, FlowError> {
    let names: Vec<String> = match p.get("suppressHeaders") {
        Some(Value::String(s)) => vec![s.clone()],
        Some(Value::Array(_)) => list(p, "suppressHeaders").iter().map(to_text).collect(),
        _ => Vec::new(),
    };
    let names: Vec<String> = names.iter().map(|n| n.to_ascii_lowercase()).collect();
    for n in &names {
        if matches!(
            n.as_str(),
            "content-type" | "content-transfer-encoding" | "mime-version" | "date" | "message-id"
        ) {
            return Err(unchecked("suppressHeaders naming this header"));
        }
    }
    Ok(names)
}

fn get_envelope_stream(p: &mut Value) -> Res {
    let d = doc(p)?;
    if text_in(p, "contentID").is_some() {
        return Err(FlowError::service(NPE));
    }
    let bytes = if text_in(p, "index").is_some() {
        match select(p, d)? {
            Some(part) => part_envelope(part, &[])?,
            None => return Err(FlowError::service(NPE)),
        }
    } else {
        whole_envelope(d, &suppressed(p)?)?
    };
    set(p, "envStream", iostreams::new_stream(bytes)?)
}

fn merge_header_and_body(p: &mut Value) -> Res {
    let lines = match p.get("headerLines") {
        None | Some(Value::Null) => return Err(missing("headerLines")),
        Some(Value::Object(m)) => m,
        Some(_) => return Err(FlowError::service("headerLines is not a Document")),
    };
    let body = match p.get("body") {
        None | Some(Value::Null) => return Err(missing("body")),
        Some(Value::Object(m)) => m,
        Some(_) => return Err(FlowError::service("body is not a Document")),
    };
    let bytes = match body.get("bytes") {
        Some(v) if !v.is_null() => textutil::value_to_bytes(v)?,
        _ => return Err(unchecked("mergeHeaderAndBody without body.bytes")),
    };
    let mut out = Vec::new();
    for (k, v) in lines {
        put(&mut out, k, &to_text(v));
    }
    out.extend_from_slice(b"\r\n");
    out.extend_from_slice(&bytes);
    check_generated_size(out.len())?;
    set(p, "stream", iostreams::new_stream(out)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    const MSG: &str = "Content-Type: multipart/mixed; boundary=b\r\nSubject: =?UTF-8?Q?caf=C3=A9?=\r\n\r\n--b\r\nContent-Type: text/plain\r\nContent-ID: <one@x>\r\n\r\nHello\r\n--b\r\nContent-Type: text/plain\r\nContent-Transfer-Encoding: base64\r\nContent-ID: <two@x>\r\nX-Enc: =?UTF-8?Q?caf=C3=A9?=\r\n\r\nSGVsbG8gYjY0\r\n--b--\r\n";

    fn stream(t: &str) -> Value {
        iostreams::new_stream(t.as_bytes().to_vec()).unwrap()
    }

    fn read(v: &Value) -> String {
        String::from_utf8(iostreams::all_bytes(Some(v)).unwrap().unwrap()).unwrap()
    }

    fn run(name: &str, p: &mut Value) {
        call(&format!("pub.mime:{name}"), p).unwrap();
    }

    fn plain(e: FlowError) -> String {
        e.to_string()
            .trim_start_matches("ServiceException: ")
            .to_string()
    }

    fn err(name: &str, p: &mut Value) -> String {
        plain(call(&format!("pub.mime:{name}"), p).unwrap_err())
    }

    fn parsed() -> Value {
        let mut p = json!({"input": stream(MSG)});
        run("createMimeData", &mut p);
        p["mimeData"].take()
    }

    fn add_part(data: &mut Value, content: &str, ct: &str, enc: &str, desc: Option<&str>) {
        let mut p = json!({
            "mimeData": data.take(),
            "content": stream(content),
            "contenttype": ct,
            "encoding": enc,
            "mimeHeader": {"Content-Type": ct},
            "isEnvStream": "false",
        });
        if let Some(d) = desc {
            p["description"] = json!(d);
        }
        run("addBodyPart", &mut p);
        *data = p["mimeData"].take();
    }

    fn envelope(data: &Value, extra: Value) -> String {
        let mut p = json!({"mimeData": data});
        for (k, v) in extra.as_object().unwrap() {
            p[k] = v.clone();
        }
        run("getEnvelopeStream", &mut p);
        read(&p["envStream"])
    }

    /// Replaces the parts of an envelope that change from run to run.
    fn norm(env: &str) -> String {
        let mut text = env.to_string();
        if let Some(i) = text.find("boundary=\"") {
            let start = i + "boundary=\"".len();
            let end = start + text[start..].find('"').unwrap();
            let boundary = text[start..end].to_string();
            text = text.replace(&boundary, "B");
        }
        text.split("\r\n")
            .map(|l| {
                if l.starts_with("Date: ") {
                    "Date: D"
                } else if l.starts_with("Message-ID: ") {
                    "Message-ID: M"
                } else {
                    l
                }
            })
            .collect::<Vec<_>>()
            .join("\r\n")
    }

    #[test]
    fn a_message_is_read_the_way_the_server_reads_it() {
        let mut p = json!({"input": stream(MSG)});
        run("createMimeData", &mut p);
        assert_eq!(
            (&p["encrypted"], &p["signed"], &p["certsOnly"]),
            (&json!("false"), &json!("false"), &json!("false"))
        );
        let d = &p["mimeData"];
        assert_eq!(
            d["headers"],
            json!({
                "Content-Type": "multipart/mixed; boundary=b",
                "Subject": "=?UTF-8?Q?caf=C3=A9?=",
                "content-transfer-encoding": "7bit"
            })
        );
        assert_eq!(d["part"][0]["smime"], "false");
        assert_eq!(
            d["part"][0]["headers"],
            json!({"Content-Type": "text/plain", "Content-ID": "<one@x>", "content-transfer-encoding": "7bit"})
        );
        assert_eq!(
            d["part"][1]["headers"],
            json!({"Content-Type": "text/plain", "Content-Transfer-Encoding": "base64", "Content-ID": "<two@x>", "X-Enc": "=?UTF-8?Q?caf=C3=A9?="})
        );
        let mut g = json!({"mimeData": d});
        run("getContentType", &mut g);
        run("getPrimaryContentType", &mut g);
        run("getSubContentType", &mut g);
        run("getNumParts", &mut g);
        run("getMimeHeader", &mut g);
        assert_eq!(g["contentType"], "multipart/mixed");
        assert_eq!(g["primContentType"], "multipart");
        assert_eq!(g["subContentType"], "mixed");
        assert_eq!(g["numParts"], "2");
        assert_eq!(g["mimeHeader"], d["headers"]);
    }

    #[test]
    fn parts_are_selected_by_index_or_content_id_and_decoded() {
        let d = parsed();
        let content = |extra: Value| {
            let mut p = json!({"mimeData": d.clone()});
            for (k, v) in extra.as_object().unwrap() {
                p[k] = v.clone();
            }
            run("getBodyPartContent", &mut p);
            p
        };
        let p = content(json!({}));
        assert_eq!(read(&p["content"]), "Hello");
        assert_eq!(p["encrypted"], "false");
        assert_eq!(
            read(&content(json!({"index": "1"}))["content"]),
            "Hello b64"
        );
        assert_eq!(
            read(&content(json!({"contentID": "<two@x>"}))["content"]),
            "Hello b64"
        );
        // the whole Content-ID value is compared, and an unknown part is null, without an error
        assert_eq!(
            content(json!({"contentID": "two@x"}))["content"],
            Value::Null
        );
        assert_eq!(content(json!({"index": "9"}))["content"], Value::Null);
        // every call returns a new stream at the start
        let again = content(json!({}));
        assert_eq!(read(&again["content"]), "Hello");

        let mut h = json!({"mimeData": d, "index": "1"});
        run("getBodyPartHeader", &mut h);
        assert_eq!(h["mimeHeader"]["X-Enc"], "=?UTF-8?Q?caf=C3=A9?=");
        h["decodeHeaders"] = json!("true");
        run("getBodyPartHeader", &mut h);
        assert_eq!(h["mimeHeader"]["X-Enc"], "café");
        // the stored headers are not changed
        assert_eq!(
            h["mimeData"]["part"][1]["headers"]["X-Enc"],
            "=?UTF-8?Q?caf=C3=A9?="
        );
        let mut none = json!({"mimeData": d, "index": "9"});
        run("getBodyPartHeader", &mut none);
        assert!(none.get("mimeHeader").is_none());
    }

    #[test]
    fn the_envelope_of_a_read_message_matches_the_server() {
        let d = parsed();
        assert_eq!(
            norm(&envelope(&d, json!({}))),
            "Date: D\r\nMessage-ID: M\r\nSubject: =?UTF-8?Q?caf=C3=A9?=\r\nMIME-Version: 1.0\r\nContent-Type: multipart/mixed; boundary=b\r\ncontent-transfer-encoding: 7bit\r\n\r\n--b\r\nContent-Type: text/plain\r\ncontent-transfer-encoding: 7bit\r\nContent-ID: <one@x>\r\n\r\nHello\r\n--b\r\nContent-Type: text/plain\r\nContent-Transfer-Encoding: base64\r\nContent-ID: <two@x>\r\nX-Enc: =?UTF-8?Q?caf=C3=A9?=\r\n\r\nSGVsbG8gYjY0\r\n--b--\r\n"
        );
        assert_eq!(
            envelope(&d, json!({"index": "1"})),
            "Content-Type: text/plain\r\nContent-Transfer-Encoding: base64\r\nContent-ID: <two@x>\r\nX-Enc: =?UTF-8?Q?caf=C3=A9?=\r\n\r\nSGVsbG8gYjY0"
        );
        assert_eq!(
            envelope(&d, json!({"index": "0"})),
            "Content-Type: text/plain\r\ncontent-transfer-encoding: 7bit\r\nContent-ID: <one@x>\r\n\r\nHello"
        );
        // suppressHeaders works on the root and every part of the whole message only
        let suppress = json!({"suppressHeaders": ["subject", "Content-ID"]});
        assert_eq!(
            norm(&envelope(&d, suppress.clone())),
            "Date: D\r\nMessage-ID: M\r\nMIME-Version: 1.0\r\nContent-Type: multipart/mixed; boundary=b\r\ncontent-transfer-encoding: 7bit\r\n\r\n--b\r\nContent-Type: text/plain\r\ncontent-transfer-encoding: 7bit\r\n\r\nHello\r\n--b\r\nContent-Type: text/plain\r\nContent-Transfer-Encoding: base64\r\nX-Enc: =?UTF-8?Q?caf=C3=A9?=\r\n\r\nSGVsbG8gYjY0\r\n--b--\r\n"
        );
        let mut one = suppress;
        one["index"] = json!("1");
        assert!(envelope(&d, one).contains("Content-ID: <two@x>"));
    }

    #[test]
    fn a_part_that_does_not_exist_has_no_envelope() {
        let d = parsed();
        let npe = "Cannot invoke \"com.wm.net.mime.MimeDataUtil$InputStreamDataSource.getBytes()\" because \"is\" is null";
        for extra in [
            json!({"index": "9"}),
            json!({"contentID": "<two@x>"}),
            json!({"contentID": "two@x"}),
        ] {
            let mut p = json!({"mimeData": d});
            for (k, v) in extra.as_object().unwrap() {
                p[k] = v.clone();
            }
            assert_eq!(err("getEnvelopeStream", &mut p), npe);
        }
    }

    #[test]
    fn parts_are_added_in_order_and_written_with_a_generated_boundary() {
        let mut p = json!({"mimeHeader": null});
        run("createMimeData", &mut p);
        assert_eq!(p["mimeData"], json!({"headers": {}}));
        let mut d = p["mimeData"].take();
        add_part(&mut d, "Hello one", "text/plain", "7bit", Some("first"));
        add_part(&mut d, "<a/>", "application/xml", "7bit", Some("first"));
        assert_eq!(
            d["part"][0]["headers"],
            json!({"Content-Type": "text/plain", "content-type": "text/plain", "content-description": "first", "content-transfer-encoding": "7bit"})
        );
        let mut g = json!({"mimeData": d});
        run("getNumParts", &mut g);
        run("getContentType", &mut g);
        assert_eq!(
            (&g["numParts"], &g["contentType"]),
            (&json!("2"), &json!("text/plain"))
        );
        assert_eq!(
            norm(&envelope(&d, json!({}))),
            "Date: D\r\nMessage-ID: M\r\nMIME-Version: 1.0\r\nContent-Type: multipart/mixed; boundary=\"B\"\r\n\r\n--B\r\nContent-Type: text/plain\r\ncontent-transfer-encoding: 7bit\r\ncontent-description: first\r\n\r\nHello one\r\n--B\r\nContent-Type: application/xml\r\ncontent-transfer-encoding: 7bit\r\ncontent-description: first\r\n\r\n<a/>\r\n--B--\r\n"
        );
        assert_eq!(
            envelope(&d, json!({"index": "0"})),
            "Content-Type: text/plain\r\ncontent-transfer-encoding: 7bit\r\ncontent-description: first\r\n\r\nHello one"
        );
        // the content of an added part is returned as stored
        let mut c = json!({"mimeData": d, "index": "1"});
        run("getBodyPartContent", &mut c);
        assert_eq!(read(&c["content"]), "<a/>");
    }

    #[test]
    fn one_added_part_is_a_single_part_message_in_each_encoding() {
        let text = "Hello caf\u{e9}\r\nline2";
        let whole = |enc: &str| {
            let mut d = json!({"headers": {}});
            add_part(&mut d, text, "text/plain", enc, None);
            norm(&envelope(&d, json!({})))
        };
        let head = "Date: D\r\nMessage-ID: M\r\nMIME-Version: 1.0\r\nContent-Type: text/plain\r\ncontent-transfer-encoding: ";
        assert_eq!(
            whole("base64"),
            format!("{head}base64\r\n\r\nSGVsbG8gY2Fmw6kNCmxpbmUy")
        );
        assert_eq!(
            whole("quoted-printable"),
            format!("{head}quoted-printable\r\n\r\nHello caf=C3=A9\r\nline2")
        );
        assert_eq!(whole("8bit"), format!("{head}8bit\r\n\r\n{text}"));
        assert_eq!(whole("binary"), format!("{head}binary\r\n\r\n{text}"));
        let mut d = json!({"headers": {}});
        add_part(&mut d, "Hello", "text/plain", "uuencode", None);
        assert_eq!(
            norm(&envelope(&d, json!({}))),
            "Date: D\r\nMessage-ID: M\r\nMIME-Version: 1.0\r\nContent-Type: text/plain\r\ncontent-transfer-encoding: uuencode\r\n\r\nbegin 644 encoder.buf\r\n%2&5L;&\\!\n \nend\r\n"
        );
        // the encoding is checked when the envelope is written
        let mut d = json!({"headers": {}});
        add_part(&mut d, "Hello", "text/plain", "bogus", None);
        for extra in [json!({}), json!({"index": "0"})] {
            let mut p = json!({"mimeData": d});
            for (k, v) in extra.as_object().unwrap() {
                p[k] = v.clone();
            }
            assert_eq!(err("getEnvelopeStream", &mut p), "Unknown encoding: bogus");
        }
        // no encoding is 7bit; the type may come from the content type input
        let mut d = json!({"headers": {}});
        let mut p = json!({"mimeData": d.take(), "content": stream("<p>x</p>"), "contenttype": "text/html; charset=UTF-8"});
        run("addBodyPart", &mut p);
        assert_eq!(
            norm(&envelope(&p["mimeData"], json!({}))),
            "Date: D\r\nMessage-ID: M\r\nMIME-Version: 1.0\r\nContent-Type: text/html; charset=UTF-8\r\ncontent-transfer-encoding: 7bit\r\n\r\n<p>x</p>"
        );
    }

    #[test]
    fn multipart_and_replace_decide_what_happens_to_an_existing_part() {
        let add = |d: &mut Value, mp: Option<&str>, rp: Option<&str>| {
            let mut p = json!({"mimeData": d.take(), "content": stream("Hello"), "contenttype": "text/plain"});
            if let Some(v) = mp {
                p["multipart"] = json!(v);
            }
            if let Some(v) = rp {
                p["replace"] = json!(v);
            }
            let r = call("pub.mime:addBodyPart", &mut p).map_err(plain);
            *d = p["mimeData"].take();
            r
        };
        let count = |d: &Value| parts_of(d.as_object().unwrap()).len();
        let mut d = json!({"headers": {}});
        add(&mut d, None, None).unwrap();
        add(&mut d, Some("yes"), None).unwrap();
        assert_eq!(count(&d), 2);
        // anything but yes means no: the second part replaces the first one
        let mut d = json!({"headers": {}});
        add(&mut d, Some("true"), None).unwrap();
        add(&mut d, Some("true"), None).unwrap();
        assert_eq!(count(&d), 1);
        let mut d = json!({"headers": {}});
        add(&mut d, Some("no"), None).unwrap();
        add(&mut d, Some("no"), Some("yes")).unwrap();
        assert_eq!(count(&d), 1);
        assert_eq!(
            add(&mut d, Some("no"), Some("no")).unwrap_err(),
            "[ISS.0086.9034] Message content is not empty"
        );
        assert_eq!(count(&d), 1);
    }

    #[test]
    fn root_headers_are_added_and_read() {
        let mut p = json!({"mimeHeader": {"Content-Type": "multipart/mixed"}});
        run("createMimeData", &mut p);
        let mut g = json!({"mimeData": p["mimeData"].clone()});
        for s in [
            "getContentType",
            "getPrimaryContentType",
            "getSubContentType",
            "getNumParts",
            "getMimeHeader",
        ] {
            run(s, &mut g);
        }
        assert_eq!(g["contentType"], "multipart/mixed");
        assert_eq!(g["primContentType"], "multipart");
        assert_eq!(g["subContentType"], "mixed");
        assert_eq!(g["numParts"], "0");
        assert_eq!(g["mimeHeader"], json!({"Content-Type": "multipart/mixed"}));
        let mut a = json!({"mimeData": p["mimeData"].clone(), "mimeHeader": {"X-Probe": "v1", "Content-Type": "multipart/related"}});
        run("addMimeHeader", &mut a);
        assert_eq!(
            a["mimeData"]["headers"],
            json!({"Content-Type": "multipart/related", "X-Probe": "v1"})
        );
        // no root Content-Type: text/plain
        let mut g = json!({"mimeData": {"headers": {}}});
        run("getContentType", &mut g);
        assert_eq!(g["contentType"], "text/plain");
    }

    #[test]
    fn merge_and_release() {
        let mut p = json!({
            "headerLines": {"Content-Type": "text/plain", "X-Probe": "v1"},
            "body": {"bytes": textutil::bytes_to_value(b"Hello merged")},
        });
        run("mergeHeaderAndBody", &mut p);
        assert_eq!(
            read(&p["stream"]),
            "Content-Type: text/plain\r\nX-Probe: v1\r\n\r\nHello merged"
        );
        let mut r = json!({"mimeData": parsed(), "index": "0"});
        assert_eq!(
            err("releaseBodyPartReferenceInTSpace", &mut r),
            "[ISC.0064.18999] {0}"
        );
    }

    #[test]
    fn what_was_not_checked_is_refused() {
        let mut p = json!({"input": stream("Content-Type: text/plain\r\n\r\nHello")});
        assert!(err("createMimeData", &mut p).contains("not multipart"));
        let mut p = json!({"input": stream(MSG), "mimeHeader": {"a": "b"}});
        assert!(err("createMimeData", &mut p).contains("both input and mimeHeader"));
        let mut p =
            json!({"input": stream("Content-Type: multipart/mixed; boundary=b\r\n\r\nno parts")});
        assert!(err("createMimeData", &mut p).contains("no body part"));

        let add = |extra: Value| {
            let mut p = json!({"mimeData": {"headers": {}}, "content": stream("x"), "contenttype": "text/plain"});
            for (k, v) in extra.as_object().unwrap() {
                p[k] = v.clone();
            }
            err("addBodyPart", &mut p)
        };
        assert!(add(json!({"isEnvStream": "yes"})).contains("isEnvStream"));
        assert!(add(json!({"content": "text"})).contains("input stream"));
        assert!(add(json!({"contenttype": ""})).contains("content type"));
        assert!(add(json!({"content": null})).contains("Missing Parameter: content"));

        let mut empty = json!({"mimeData": {"headers": {}}});
        assert!(err("getEnvelopeStream", &mut empty).contains("no part"));
        let mut rooted = json!({"mimeData": {"headers": {"Subject": "s"}}});
        add_part(&mut rooted["mimeData"], "x", "text/plain", "7bit", None);
        assert!(err("getEnvelopeStream", &mut rooted).contains("root headers"));
        let mut one = json!({"headers": {}});
        add_part(&mut one, "x", "text/plain", "7bit", Some("d"));
        assert!(err("getEnvelopeStream", &mut json!({"mimeData": one})).contains("other than"));
        let mut s = json!({"mimeData": parsed(), "suppressHeaders": ["Date"]});
        assert!(err("getEnvelopeStream", &mut s).contains("suppressHeaders"));
        let mut m = json!({"headerLines": {}, "body": {"string": "x"}});
        assert!(err("mergeHeaderAndBody", &mut m).contains("body.bytes"));
        let mut missing = json!({});
        assert!(err("getNumParts", &mut missing).contains("Missing Parameter: mimeData"));
        assert!(err("getNumParts", &mut json!({"mimeData": "x"})).contains("not a MIME document"));
    }

    #[test]
    fn encodings_round_trip_and_long_lines_are_cut() {
        let text: Vec<u8> = (0..300u32)
            .map(|i| b"abc=\xc3\xa9 \r\nxyz"[(i % 12) as usize])
            .collect();
        let qp = encode_qp(&text);
        assert_eq!(decode_qp(&qp), text);
        assert!(
            qp.split(|&b| b == b'\n').all(|l| l.len() <= 77),
            "lines are cut"
        );
        // a soft line break goes away, a bad escape stays as it is
        assert_eq!(decode_qp(b"a=\r\nb=3D=zz"), b"ab==zz".to_vec());
        let b64 = encode_base64(&[7u8; 100]);
        assert_eq!(b64.iter().filter(|&&b| b == b'\n').count(), 1);
        assert_eq!(
            textutil::base64_decode(&String::from_utf8(b64).unwrap()),
            vec![7u8; 100]
        );
        // a trailing space is encoded
        assert_eq!(encode_qp(b"a \r\nb"), b"a=20\r\nb");
    }

    #[test]
    fn encoded_words_are_decoded() {
        assert_eq!(decode_words("=?UTF-8?Q?caf=C3=A9?="), "café");
        assert_eq!(decode_words("=?utf-8?B?Y2Fmw6k=?= au lait"), "café au lait");
        assert_eq!(decode_words("=?ISO-8859-1?Q?caf=E9_noir?="), "café noir");
        // white space between two words is dropped
        assert_eq!(decode_words("=?UTF-8?Q?a?= =?UTF-8?Q?b?="), "ab");
        // unknown charsets and bad words stay as they are
        assert_eq!(
            decode_words("=?x-bogus?Q?a?= =? plain"),
            "=?x-bogus?Q?a?= =? plain"
        );
    }

    #[test]
    fn the_encoded_flags_are_forgotten_by_reset() {
        let d = parsed();
        reset();
        // the bytes are still there, but are no longer known to be encoded
        let mut p = json!({"mimeData": d, "index": "1"});
        run("getBodyPartContent", &mut p);
        assert_eq!(read(&p["content"]), "SGVsbG8gYjY0");
    }
}
