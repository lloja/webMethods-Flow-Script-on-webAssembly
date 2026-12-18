//! `pub.file:*`: read, write, copy, move, delete and list files.
//!
//! A flow that can call these can touch files on the machine, so the services work only when the
//! host provides `globalThis.__fslFileRequest` (`file-client.cjs`, installed when `FSL_FILE_ROOT`
//! names a folder) and the host keeps every path inside that folder. This module checks the input
//! the way Integration Server does and asks the host for the file work.
//!
//! Checked on an Integration Server 11.1 (2026-12-17, about 230 calls, with the paths allowed in
//! `watt.server.file.can*Paths`):
//! - Input checks come first and are the same everywhere: a missing input is
//!   `[ISS.0086.9249] Missing Parameter: <name>`, an input that is not a String is
//!   `[ISS.0086.9250] Parameter [<name>] is not of type: [String]`, an empty one is
//!   `[ISS.0086.9272] <name> cannot be empty`. The payload (`data`, `bytes`, `stream`, `reader`) is
//!   checked before `fileName`. `getFile` is older: its `filename` (lower case) missing or empty is
//!   `[ISS.0086.9019] No filename supplied`.
//! - A path outside the allowed folders is `[ISS.0086.9263] The specified path [<path>] is not in
//!   the allowed list of the server configuration parameter [watt.server.file.can<Read|Write|Delete>Paths].`
//!   Here the allowed folder is the host's root; the text is kept. A relative path is outside.
//! - A missing file is `[ISS.0086.9256] File [<path>] does not exist`, a directory where a file is
//!   needed `[ISS.0086.9257] File [<path>] exists, but is a directory`, a missing directory in
//!   `listFiles` `[ISS.0086.9260] Directory [<path>] does not exist`, a file in `listFiles`
//!   `[ISS.0086.9261] [<path>] is not a directory`, and a target that exists in `copyFile` and
//!   `moveFile` `[ISS.0086.9266] File [<path>] already exists`.
//! - Writes (`stringToFile`, `bytesToFile`, ...) replace the file, or append when `append` is
//!   `true`; missing folders are created. `stringToFile` refuses an empty `data`. Text is written
//!   as typed (no line-break change) in `encoding`, default UTF-8.
//! - `getFile` returns `body`: `{bytes}` (default, also for an empty `loadAs`), `{string}` (decoded
//!   with `encoding`, default UTF-8) or `{stream}`; `loadAs` is not case sensitive and any other
//!   value gives an empty `body`. `bufferSize` and `largeFile` change nothing. `encoding` is only
//!   used for `string`.
//! - `checkFileExistence`: `exists` and `isDirectory` as `true` / `false` texts; a missing file is
//!   not an error. `getFileProperties`: `createdDate` and `modifiedDate` as `yyyy-MM-ddTHH:mm:ssZ`
//!   (UTC), `fileSize` in bytes, `fileType` the text after the last dot (empty when there is none or
//!   the dot starts the name). `listFiles`: the files (not the folders) of `directory`, sorted
//!   without regard to case; `filter` is a pattern where `*` is any text and the rest is literal
//!   (`?` and regular expressions do not work), not case sensitive; `numFiles` is a text.
//! - `copyFile` creates the target folder, `moveFile` does not (`java.io.FileNotFoundException:
//!   <target file> (The system cannot find the path specified)`). The target is the folder plus the
//!   file name, plus `-yyyyMMddHHmmss` when `appendTimestamp` is `true` (`moveFile` reads only
//!   `appendTimestamp`; the catalog name `appendTimeStamp` has no effect on the server). `copyFile`
//!   returns `targetFileName`, `moveFile` `status` (`true`) and `targetFileName`. `deleteFile`
//!   returns `status` `true`, or `false` when the file is not there; a directory is
//!   `[ISS.0086.9257]`.
//!
//! Not checked on the server (guesses): an empty `bytes` is refused like an empty `data`;
//! `bytesToFile` has no `length` output although the catalog lists one; which of the read and
//! write checks `moveFile` makes first; the order of two path errors in `copyFile`; the text of a
//! file that is too large (more than 8,000,000 bytes). Other encodings than UTF-8, ISO-8859-1 and
//! US-ASCII fail with the Java error text.

use serde_json::{json, Value};

use crate::error::FlowError;
use crate::host;
use crate::services::{flag, out, s, set, Res};
use crate::textutil::{base64_decode, base64_encode, bytes_to_value, decode_bytes, encode_text};

/// Start of the error text when the host has no file access (the request was never sent).
pub(crate) const NOT_AVAILABLE: &str = "pub.file is not available";

/// Largest file (in bytes) these services read or write.
pub(crate) const MAX_FILE: usize = 8_000_000;

/// Dispatches a `pub.file` service call.
pub fn call(name: &str, p: &mut Value) -> Res {
    match name {
        "pub.file:stringToFile" => string_to_file(p),
        "pub.file:bytesToFile" => bytes_to_file(p),
        "pub.file:streamToFile" => stream_to_file(p),
        "pub.file:readerToFile" => reader_to_file(p),
        "pub.file:getFile" => get_file(p),
        "pub.file:checkFileExistence" => check_file_existence(p),
        "pub.file:getFileProperties" => get_file_properties(p),
        "pub.file:listFiles" => list_files(p),
        "pub.file:copyFile" => copy_or_move(p, "copy"),
        "pub.file:moveFile" => copy_or_move(p, "move"),
        "pub.file:deleteFile" => delete_file(p),
        _ => Err(FlowError::service(format!("unknown file service {name}"))),
    }
}

// ----- input checks ----------------------------------------------------------------------

fn missing(name: &str) -> FlowError {
    FlowError::service(format!("[ISS.0086.9249] Missing Parameter: {name}"))
}

fn wrong_type(name: &str, ty: &str) -> FlowError {
    FlowError::service(format!(
        "[ISS.0086.9250] Parameter [{name}] is not of type: [{ty}]"
    ))
}

fn empty(name: &str) -> FlowError {
    FlowError::service(format!("[ISS.0086.9272] {name} cannot be empty"))
}

/// A String input that must be there (it may be empty).
fn text_input(p: &Value, name: &str) -> Result<String, FlowError> {
    match p.get(name) {
        None | Some(Value::Null) => Err(missing(name)),
        Some(Value::String(t)) => Ok(t.clone()),
        Some(_) => Err(wrong_type(name, "String")),
    }
}

/// A String input that must be there and not empty.
fn path_input(p: &Value, name: &str) -> Result<String, FlowError> {
    let t = text_input(p, name)?;
    if t.is_empty() {
        return Err(empty(name));
    }
    Ok(t)
}

// ----- host ------------------------------------------------------------------------------

/// Sends one request to the host and returns its answer; an `error` becomes a service error.
fn ask(req: Value) -> Result<Value, FlowError> {
    let text = host::file_request(&req.to_string())
        .map_err(|m| FlowError::service(format!("{NOT_AVAILABLE}: {m}")))?;
    let v: Value = serde_json::from_str(&text)
        .map_err(|_| FlowError::service("the file host gave an answer that is not JSON"))?;
    if let Some(e) = v.get("error") {
        let message = e
            .get("message")
            .map(crate::value::to_text)
            .unwrap_or_default();
        return Err(FlowError::service(message));
    }
    Ok(v)
}

fn too_large() -> FlowError {
    FlowError::service(format!(
        "java.io.IOException: the file is larger than {MAX_FILE} bytes"
    ))
}

/// Writes `bytes` to `path` through the host.
fn write(p: &Value, path: &str, bytes: &[u8]) -> Res {
    if bytes.len() > MAX_FILE {
        return Err(too_large());
    }
    ask(json!({
        "op": "write",
        "path": path,
        "content": base64_encode(bytes, false),
        "append": flag(p, "append"),
    }))?;
    Ok(())
}

// ----- writers ---------------------------------------------------------------------------

fn string_to_file(p: &mut Value) -> Res {
    let data = text_input(p, "data")?;
    let path = path_input(p, "fileName")?;
    if data.is_empty() {
        return Err(empty("data"));
    }
    let encoding = s(p, "encoding");
    let bytes = encode_text(&data, &encoding).map_err(|_| unsupported_charset(&encoding))?;
    write(p, &path, &bytes)
}

fn unsupported_charset(name: &str) -> FlowError {
    FlowError::service(format!(
        "java.nio.charset.UnsupportedCharsetException: {name}"
    ))
}

fn bytes_to_file(p: &mut Value) -> Res {
    let value = match p.get("bytes") {
        None | Some(Value::Null) => return Err(missing("bytes")),
        Some(v @ Value::Array(_)) => v,
        Some(_) => return Err(wrong_type("bytes", "byte[]")),
    };
    let path = path_input(p, "fileName")?;
    let bytes = crate::textutil::value_to_bytes(value)?;
    if bytes.is_empty() {
        return Err(empty("bytes"));
    }
    write(p, &path, &bytes)
}

fn stream_to_file(p: &mut Value) -> Res {
    match p.get("stream") {
        None | Some(Value::Null) => return Err(missing("stream")),
        v if crate::iostreams::stream_id(v).is_none() => {
            return Err(wrong_type("stream", "InputStream"))
        }
        _ => {}
    }
    let path = path_input(p, "fileName")?;
    let bytes = crate::iostreams::required_rest(p, "stream")?;
    write(p, &path, &bytes)
}

fn reader_to_file(p: &mut Value) -> Res {
    match p.get("reader") {
        None | Some(Value::Null) => return Err(missing("reader")),
        v if !crate::iostreams::is_reader(v) => return Err(wrong_type("reader", "Reader")),
        _ => {}
    }
    let path = path_input(p, "fileName")?;
    let text = crate::iostreams::reader_rest(p, "reader")?;
    let encoding = s(p, "encoding");
    let bytes = encode_text(&text, &encoding).map_err(|_| unsupported_charset(&encoding))?;
    write(p, &path, &bytes)
}

// ----- readers ---------------------------------------------------------------------------

fn get_file(p: &mut Value) -> Res {
    let path = match p.get("filename") {
        Some(Value::String(t)) if !t.is_empty() => t.clone(),
        _ => return Err(FlowError::service("[ISS.0086.9019] No filename supplied")),
    };
    let reply = ask(json!({ "op": "read", "path": path }))?;
    let bytes = base64_decode(reply.get("content").and_then(Value::as_str).unwrap_or(""));
    if bytes.len() > MAX_FILE {
        return Err(too_large());
    }
    let body = match s(p, "loadAs").to_ascii_lowercase().as_str() {
        "" | "bytes" => json!({ "bytes": bytes_to_value(&bytes) }),
        "string" => {
            let encoding = s(p, "encoding");
            let text = decode_bytes(&bytes, &encoding).map_err(|_| {
                FlowError::service(format!("java.io.UnsupportedEncodingException: {encoding}"))
            })?;
            json!({ "string": text })
        }
        "stream" => json!({ "stream": crate::iostreams::new_stream(bytes)? }),
        _ => json!({}),
    };
    set(p, "body", body)
}

fn flag_text(b: bool) -> String {
    if b { "true" } else { "false" }.to_string()
}

fn check_file_existence(p: &mut Value) -> Res {
    let path = path_input(p, "fileName")?;
    let reply = ask(json!({ "op": "exists", "path": path }))?;
    let is = |k: &str| reply.get(k).and_then(Value::as_bool).unwrap_or(false);
    out(p, "exists", flag_text(is("exists")))?;
    out(p, "isDirectory", flag_text(is("isDirectory")))
}

fn get_file_properties(p: &mut Value) -> Res {
    let path = path_input(p, "filePath")?;
    let reply = ask(json!({ "op": "props", "path": path }))?;
    for key in ["createdDate", "modifiedDate", "fileSize", "fileType"] {
        let v = reply
            .get(key)
            .map(crate::value::to_text)
            .unwrap_or_default();
        out(p, key, v)?;
    }
    Ok(())
}

fn list_files(p: &mut Value) -> Res {
    let dir = path_input(p, "directory")?;
    let filter = s(p, "filter");
    let reply = ask(json!({ "op": "list", "path": dir, "filter": filter }))?;
    let files: Vec<Value> = reply
        .get("files")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    out(p, "numFiles", files.len().to_string())?;
    set(p, "fileList", Value::Array(files))
}

// ----- copy, move, delete -----------------------------------------------------------------

fn copy_or_move(p: &mut Value, op: &str) -> Res {
    let file = path_input(p, "fileName")?;
    let target = path_input(p, "targetDirectory")?;
    let reply = ask(json!({
        "op": op,
        "path": file,
        "target": target,
        "timestamp": flag(p, "appendTimestamp"),
    }))?;
    if op == "move" {
        out(p, "status", "true".to_string())?;
    }
    let name = reply
        .get("targetFileName")
        .map(crate::value::to_text)
        .unwrap_or_default();
    out(p, "targetFileName", name)
}

fn delete_file(p: &mut Value) -> Res {
    let path = path_input(p, "fileName")?;
    let reply = ask(json!({ "op": "delete", "path": path }))?;
    let done = reply
        .get("status")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    out(p, "status", flag_text(done))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::rc::Rc;

    fn run(name: &str, input: Value) -> Result<Value, String> {
        let mut p = input;
        call(name, &mut p).map(|_| p).map_err(|e| e.to_string())
    }

    /// Installs a host that records the requests and answers with `reply`.
    fn host_with(reply: Value) -> Rc<RefCell<Vec<Value>>> {
        let seen: Rc<RefCell<Vec<Value>>> = Rc::default();
        let log = seen.clone();
        host::set_file_hook(Some(Box::new(move |req| {
            log.borrow_mut().push(serde_json::from_str(req).unwrap());
            Ok(reply.to_string())
        })));
        seen
    }

    #[test]
    fn input_checks_come_before_the_host() {
        host::set_file_hook(None);
        let e = |name: &str, input: Value| run(name, input).unwrap_err();
        assert!(e("pub.file:stringToFile", json!({}))
            .contains("[ISS.0086.9249] Missing Parameter: data"));
        assert!(e("pub.file:stringToFile", json!({"fileName": "/a"}))
            .contains("Missing Parameter: data"));
        assert!(e("pub.file:stringToFile", json!({"data": "x"}))
            .contains("Missing Parameter: fileName"));
        assert!(e(
            "pub.file:stringToFile",
            json!({"data": "x", "fileName": ""})
        )
        .contains("[ISS.0086.9272] fileName cannot be empty"));
        assert!(e(
            "pub.file:stringToFile",
            json!({"data": "", "fileName": "/a"})
        )
        .contains("[ISS.0086.9272] data cannot be empty"));
        assert!(e(
            "pub.file:stringToFile",
            json!({"data": 5, "fileName": "/a"})
        )
        .contains("[ISS.0086.9250] Parameter [data] is not of type: [String]"));
        assert!(e("pub.file:bytesToFile", json!({"fileName": "/a"}))
            .contains("Missing Parameter: bytes"));
        assert!(e("pub.file:bytesToFile", json!({"bytes": "abc"}))
            .contains("Parameter [bytes] is not of type: [byte[]]"));
        assert!(e(
            "pub.file:streamToFile",
            json!({"fileName": "/a", "stream": "abc"})
        )
        .contains("Parameter [stream] is not of type: [InputStream]"));
        assert!(e("pub.file:readerToFile", json!({"reader": "abc"}))
            .contains("Parameter [reader] is not of type: [Reader]"));
        assert!(e("pub.file:getFile", json!({"Filename": "/a"}))
            .contains("[ISS.0086.9019] No filename supplied"));
        assert!(e("pub.file:copyFile", json!({"fileName": "/a"}))
            .contains("Missing Parameter: targetDirectory"));
        assert!(e("pub.file:copyFile", json!({"targetDirectory": "/a"}))
            .contains("Missing Parameter: fileName"));
        assert!(e("pub.file:listFiles", json!({})).contains("Missing Parameter: directory"));
        assert!(e("pub.file:getFileProperties", json!({"filePath": ""}))
            .contains("filePath cannot be empty"));
    }

    #[test]
    fn without_a_host_the_service_says_so() {
        host::set_file_hook(None);
        let e = run("pub.file:deleteFile", json!({"fileName": "/a"})).unwrap_err();
        assert!(e.contains(NOT_AVAILABLE), "{e}");
    }

    #[test]
    fn a_host_error_becomes_a_service_error() {
        host::set_file_hook(Some(Box::new(|_| {
            Ok(
                json!({"error": {"message": "[ISS.0086.9256] File [/a] does not exist"}})
                    .to_string(),
            )
        })));
        let e = run("pub.file:getFile", json!({"filename": "/a"})).unwrap_err();
        assert!(e.contains("[ISS.0086.9256] File [/a] does not exist"));
        host::set_file_hook(None);
    }

    #[test]
    fn string_to_file_sends_encoded_text() {
        let seen = host_with(json!({}));
        run(
            "pub.file:stringToFile",
            json!({"fileName": "/r/a.txt", "data": "h\u{e9}", "encoding": "ISO-8859-1", "append": "true"}),
        )
        .unwrap();
        let req = seen.borrow()[0].clone();
        assert_eq!(req["op"], "write");
        assert_eq!(req["path"], "/r/a.txt");
        assert_eq!(req["append"], true);
        assert_eq!(
            base64_decode(req["content"].as_str().unwrap()),
            vec![b'h', 0xe9]
        );
        let e = run(
            "pub.file:stringToFile",
            json!({"fileName": "/r/a.txt", "data": "x", "encoding": "nope"}),
        )
        .unwrap_err();
        assert!(e.contains("java.nio.charset.UnsupportedCharsetException: nope"));
        host::set_file_hook(None);
    }

    #[test]
    fn get_file_loads_bytes_string_or_stream() {
        host_with(json!({"content": base64_encode("h\u{e9}llo".as_bytes(), false)}));
        let p = run("pub.file:getFile", json!({"filename": "/r/a"})).unwrap();
        assert_eq!(p["body"]["bytes"][1], 0xc3);
        let p = run(
            "pub.file:getFile",
            json!({"filename": "/r/a", "loadAs": "STRING"}),
        )
        .unwrap();
        assert_eq!(p["body"]["string"], "h\u{e9}llo");
        let p = run(
            "pub.file:getFile",
            json!({"filename": "/r/a", "loadAs": "stream"}),
        )
        .unwrap();
        assert_eq!(p["body"]["stream"]["$type"], "inputStream");
        let p = run(
            "pub.file:getFile",
            json!({"filename": "/r/a", "loadAs": "junk"}),
        )
        .unwrap();
        assert_eq!(p["body"], json!({}));
        let e = run(
            "pub.file:getFile",
            json!({"filename": "/r/a", "loadAs": "string", "encoding": "nope"}),
        )
        .unwrap_err();
        assert!(e.contains("java.io.UnsupportedEncodingException: nope"));
        host::set_file_hook(None);
    }

    #[test]
    fn outputs_are_texts() {
        host_with(json!({"exists": true, "isDirectory": false}));
        let p = run("pub.file:checkFileExistence", json!({"fileName": "/a"})).unwrap();
        assert_eq!(
            (&p["exists"], &p["isDirectory"]),
            (&json!("true"), &json!("false"))
        );
        host_with(json!({"files": ["a.txt", "b.txt"]}));
        let p = run("pub.file:listFiles", json!({"directory": "/a"})).unwrap();
        assert_eq!(p["numFiles"], "2");
        assert_eq!(p["fileList"], json!(["a.txt", "b.txt"]));
        host_with(json!({"status": false}));
        let p = run("pub.file:deleteFile", json!({"fileName": "/a"})).unwrap();
        assert_eq!(p["status"], "false");
        let seen = host_with(json!({"targetFileName": "/t/a.txt"}));
        let p = run(
            "pub.file:moveFile",
            json!({"fileName": "/a.txt", "targetDirectory": "/t", "appendTimeStamp": "true"}),
        )
        .unwrap();
        assert_eq!(
            (&p["status"], &p["targetFileName"]),
            (&json!("true"), &json!("/t/a.txt"))
        );
        // The catalog spelling `appendTimeStamp` has no effect on the server.
        assert_eq!(seen.borrow()[0]["timestamp"], false);
        host::set_file_hook(None);
    }
}
