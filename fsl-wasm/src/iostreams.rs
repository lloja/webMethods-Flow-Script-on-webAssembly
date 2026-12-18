//! Byte streams and character readers of `pub.io`, with a read position.
//!
//! On Integration Server a stream is a Java `ByteArrayInputStream` and a reader a
//! `StringReader` or an `InputStreamReader`. Every variable that holds one sees the same
//! position, so a JSON value cannot be the stream itself. The pipeline holds a handle,
//! `{"$type": "inputStream", "id": n}` or `{"$type": "reader", "id": n}`, and the bytes (or
//! characters) and the position live in a registry here, as for `jsoniter.rs`. The registry is
//! cleared at the start of every run.
//!
//! Checked against a real server (`Sandbox/testIO`, 4 to 8 Dec 2026):
//! - `read`, `skip`, `mark`, `reset`, `streamToString` and `readAsString` share one position.
//!   `streamToString` and `readerToString` return the rest and leave the position at the end.
//! - `read` returns the bytes actually read, `-1` at the end (the buffer stays as it was) and
//!   `0` for `length` 0. A missing or empty `length` is the buffer size; an empty `offset` is 0.
//! - `skip` on a stream clamps to what is left, and a negative `length` skips nothing. On a reader
//!   a negative `length` is an error.
//! - `mark` stores the position; `reset` goes back to it, or to 0 when there is no mark. The mark
//!   limit is ignored (a reader refuses a negative one).
//! - A reader made from a stream cannot be marked (`markSupported` is `false`, `mark` fails). A
//!   reader wins over a stream when a service is given both.
//! - `close` does nothing to a stream. A closed reader fails every call but `markSupported` with
//!   `java.io.IOException: Stream closed`. `close` also drops `inputStream` and `reader` from the
//!   pipeline (seen for `inputStream`; assumed for `reader`).
//!
//! Not checked: `reset` on a reader that cannot be marked (here: no effect, as the IBM
//! documentation says), a missing `limit` of `mark`, and a `length` of `read` that is missing or
//! empty with an `offset` above 0 (here: the buffer size, so the call fails).

use std::cell::RefCell;
use std::collections::HashMap;

use serde_json::{json, Value};

use crate::error::FlowError;
use crate::services::{set, Res};
use crate::textutil;
use crate::value::to_text;

const STREAM_TYPE: &str = "inputStream";
const READER_TYPE: &str = "reader";

/// Most streams and readers that can be open in one run, and the most bytes they hold together.
const MAX_OPEN: usize = 1024;
const MAX_TOTAL: usize = 64_000_000;

struct Stream {
    bytes: Vec<u8>,
    pos: usize,
    mark: usize,
}

struct Reader {
    /// UTF-16 code units, as a Java `String` counts its characters.
    chars: Vec<u16>,
    pos: usize,
    mark: usize,
    markable: bool,
    closed: bool,
}

thread_local! {
    static STREAMS: RefCell<HashMap<u64, Stream>> = RefCell::new(HashMap::new());
    static READERS: RefCell<HashMap<u64, Reader>> = RefCell::new(HashMap::new());
    /// Never reset, so a handle from an earlier run cannot match a newer stream.
    static NEXT_ID: RefCell<u64> = const { RefCell::new(1) };
}

/// Forgets every stream and reader. Called at the start of a run.
pub fn reset_all() {
    STREAMS.with(|m| m.borrow_mut().clear());
    READERS.with(|m| m.borrow_mut().clear());
}

fn next_id() -> u64 {
    NEXT_ID.with(|n| {
        let mut n = n.borrow_mut();
        let id = *n;
        *n += 1;
        id
    })
}

/// Fails when another stream or reader of `extra` bytes would pass a limit.
fn check_room(extra: usize) -> Res {
    let open = STREAMS.with(|m| m.borrow().len()) + READERS.with(|m| m.borrow().len());
    let used = STREAMS.with(|m| m.borrow().values().map(|s| s.bytes.len()).sum::<usize>())
        + READERS.with(|m| {
            m.borrow()
                .values()
                .map(|r| r.chars.len() * 2)
                .sum::<usize>()
        });
    if open >= MAX_OPEN || used.saturating_add(extra) > MAX_TOTAL {
        return Err(FlowError::service(format!(
            "more than {MAX_OPEN} streams and readers, or {MAX_TOTAL} bytes of them, are open in one run"
        )));
    }
    Ok(())
}

/// A new stream over `bytes`, as a handle.
pub fn new_stream(bytes: Vec<u8>) -> Result<Value, FlowError> {
    check_room(bytes.len())?;
    let id = next_id();
    STREAMS.with(|m| {
        m.borrow_mut().insert(
            id,
            Stream {
                bytes,
                pos: 0,
                mark: 0,
            },
        )
    });
    Ok(json!({"$type": STREAM_TYPE, "id": id}))
}

/// A new reader over `text`, as a handle. A reader over a stream cannot be marked.
pub fn new_reader(text: &str, markable: bool) -> Result<Value, FlowError> {
    let chars: Vec<u16> = text.encode_utf16().collect();
    check_room(chars.len() * 2)?;
    let id = next_id();
    READERS.with(|m| {
        m.borrow_mut().insert(
            id,
            Reader {
                chars,
                pos: 0,
                mark: 0,
                markable,
                closed: false,
            },
        )
    });
    Ok(json!({"$type": READER_TYPE, "id": id}))
}

fn handle(v: Option<&Value>, ty: &str) -> Option<u64> {
    let o = v?.as_object()?;
    if o.get("$type")?.as_str()? != ty {
        return None;
    }
    o.get("id")?.as_u64()
}

fn with_stream<T>(
    id: u64,
    f: impl FnOnce(&mut Stream) -> Result<T, FlowError>,
) -> Result<T, FlowError> {
    STREAMS.with(|m| match m.borrow_mut().get_mut(&id) {
        Some(s) => f(s),
        None => Err(FlowError::service(
            "the stream does not exist (it belongs to an earlier run)",
        )),
    })
}

fn with_reader<T>(
    id: u64,
    f: impl FnOnce(&mut Reader) -> Result<T, FlowError>,
) -> Result<T, FlowError> {
    READERS.with(|m| match m.borrow_mut().get_mut(&id) {
        Some(r) => f(r),
        None => Err(FlowError::service(
            "the reader does not exist (it belongs to an earlier run)",
        )),
    })
}

fn open(r: &Reader) -> Res {
    if r.closed {
        return Err(FlowError::service("java.io.IOException: Stream closed"));
    }
    Ok(())
}

/// The rest of the stream in `v`, which is then at its end; `None` when `v` is not a stream.
pub fn take_rest(v: Option<&Value>) -> Result<Option<Vec<u8>>, FlowError> {
    let Some(id) = handle(v, STREAM_TYPE) else {
        return Ok(None);
    };
    with_stream(id, |s| {
        let rest = s.bytes[s.pos..].to_vec();
        s.pos = s.bytes.len();
        Ok(Some(rest))
    })
}

/// Whether `v` is a reader handle.
pub fn is_reader(v: Option<&Value>) -> bool {
    handle(v, READER_TYPE).is_some()
}

/// The id of the stream in `v`; `None` when `v` is not a stream.
pub fn stream_id(v: Option<&Value>) -> Option<u64> {
    handle(v, STREAM_TYPE)
}

/// Every byte of the stream in `v`, whatever its position, without moving the position;
/// `None` when `v` is not a stream.
pub fn all_bytes(v: Option<&Value>) -> Result<Option<Vec<u8>>, FlowError> {
    let Some(id) = handle(v, STREAM_TYPE) else {
        return Ok(None);
    };
    with_stream(id, |s| Ok(Some(s.bytes.clone())))
}

/// The rest of the stream in input `name`. It is an error when the input is missing or is not
/// a stream.
pub fn required_rest(p: &Value, name: &str) -> Result<Vec<u8>, FlowError> {
    match p.get(name) {
        None | Some(Value::Null) => Err(missing(name)),
        v => take_rest(v)?
            .ok_or_else(|| FlowError::service(format!("{name} is not an input stream"))),
    }
}

/// The rest of the reader in input `name` as text; the reader is then at its end.
pub fn reader_rest(p: &Value, name: &str) -> Result<String, FlowError> {
    let id = match p.get(name) {
        None | Some(Value::Null) => return Err(missing(name)),
        v => handle(v, READER_TYPE)
            .ok_or_else(|| FlowError::service(format!("{name} is not a reader")))?,
    };
    with_reader(id, |r| {
        open(r)?;
        let rest = String::from_utf16_lossy(&r.chars[r.pos..]);
        r.pos = r.chars.len();
        Ok(rest)
    })
}

// ----- errors and inputs ----------------------------------------------------------------------

fn missing(name: &str) -> FlowError {
    FlowError::service(format!("[ISS.0086.9249] Missing Parameter: {name}"))
}

fn required(name: &str) -> FlowError {
    FlowError::service(format!("[ISS.0086.9204] '{name}' is required."))
}

fn not_negative(name: &str) -> FlowError {
    FlowError::service(format!(
        "[ISS.0086.9205] If '{name}' is supplied, it must be zero (0) or greater."
    ))
}

/// A numeric input that must be there: missing, empty and not a number each have their own
/// error.
fn number(p: &Value, name: &str) -> Result<i64, FlowError> {
    let Some(v) = p.get(name).filter(|v| !v.is_null()) else {
        return Err(missing(name));
    };
    let text = to_text(v);
    let t = text.trim();
    if t.is_empty() {
        return Err(FlowError::service(format!(
            "[ISS.0086.9272] {name} cannot be empty"
        )));
    }
    t.parse::<i64>().map_err(|_| {
        FlowError::service(format!(
            "[ISS.0086.9253] [{t}] could not be converted to a number"
        ))
    })
}

/// A numeric input of `read`: `None` when it is missing or empty, `ParseException` when it is
/// not a number.
fn optional_number(p: &Value, name: &str) -> Result<Option<i64>, FlowError> {
    let Some(v) = p.get(name).filter(|v| !v.is_null()) else {
        return Ok(None);
    };
    let text = to_text(v);
    let t = text.trim();
    if t.is_empty() {
        return Ok(None);
    }
    t.parse::<i64>().map(Some).map_err(|_| {
        FlowError::service(format!(
            "java.text.ParseException: Unparseable number: \"{t}\""
        ))
    })
}

enum Target {
    Stream(u64),
    Reader(u64),
}

/// The reader or the stream a service works on; the reader wins when both are given.
fn target(p: &Value) -> Result<Target, FlowError> {
    if let Some(id) = handle(p.get("reader"), READER_TYPE) {
        return Ok(Target::Reader(id));
    }
    if let Some(id) = handle(p.get("stream"), STREAM_TYPE) {
        return Ok(Target::Stream(id));
    }
    Err(required("stream or reader"))
}

// ----- services -------------------------------------------------------------------------------

/// `pub.io:read`.
pub fn read(p: &mut Value) -> Res {
    let id = handle(p.get("stream"), STREAM_TYPE).ok_or_else(|| required("stream"))?;
    let mut buffer = match p.get("buffer") {
        None | Some(Value::Null) => return Err(required("buffer")),
        Some(v) => textutil::value_to_bytes(v)?,
    };
    let length = optional_number(p, "length")?;
    let offset = optional_number(p, "offset")?;
    if length.is_some_and(|n| n < 0) {
        return Err(not_negative("length"));
    }
    if offset.is_some_and(|n| n < 0) {
        return Err(not_negative("offset"));
    }
    let offset = i128::from(offset.unwrap_or(0));
    let length = length.map_or(buffer.len() as i128, i128::from);
    if offset + length > buffer.len() as i128 {
        return Err(FlowError::service(
            "[ISS.0086.9206] 'offset' + 'length' cannot exceed the size of 'buffer'.",
        ));
    }
    let (offset, length) = (offset as usize, length as usize);
    let read = with_stream(id, |s| {
        let left = s.bytes.len() - s.pos;
        if left == 0 {
            return Ok(None);
        }
        let n = length.min(left);
        buffer[offset..offset + n].copy_from_slice(&s.bytes[s.pos..s.pos + n]);
        s.pos += n;
        Ok(Some(n))
    })?;
    set(p, "buffer", textutil::bytes_to_value(&buffer))?;
    set(
        p,
        "bytesRead",
        Value::String(read.map_or(-1, |n| n as i64).to_string()),
    )
}

/// `pub.io:readAsString`.
pub fn read_as_string(p: &mut Value) -> Res {
    let id = match p.get("reader") {
        None | Some(Value::Null) => return Err(missing("reader")),
        v => handle(v, READER_TYPE).ok_or_else(|| required("reader"))?,
    };
    let length = number(p, "length")?;
    if length <= 0 {
        return Err(FlowError::service(
            "[ISS.0086.9209] 'length' must be greater than zero (0).",
        ));
    }
    let read = with_reader(id, |r| {
        open(r)?;
        let left = r.chars.len() - r.pos;
        if left == 0 {
            return Ok(None);
        }
        let n = usize::try_from(length).map_or(left, |n| n.min(left));
        let text = String::from_utf16_lossy(&r.chars[r.pos..r.pos + n]);
        r.pos += n;
        Ok(Some((n, text)))
    })?;
    match read {
        Some((n, text)) => {
            set(p, "lengthRead", Value::String(n.to_string()))?;
            set(p, "value", Value::String(text))
        }
        None => {
            set(p, "lengthRead", Value::String("-1".into()))?;
            set(p, "value", Value::Null)
        }
    }
}

/// `pub.io:skip`.
pub fn skip(p: &mut Value) -> Res {
    let target = target(p)?;
    let length = number(p, "length")?;
    match target {
        Target::Stream(id) => {
            let skipped = with_stream(id, |s| {
                let n = usize::try_from(length)
                    .unwrap_or(0)
                    .min(s.bytes.len() - s.pos);
                s.pos += n;
                Ok(n)
            })?;
            set(p, "bytesSkipped", Value::String(skipped.to_string()))
        }
        Target::Reader(id) => {
            if length < 0 {
                return Err(not_negative("length"));
            }
            let skipped = with_reader(id, |r| {
                open(r)?;
                let n = usize::try_from(length)
                    .unwrap_or(usize::MAX)
                    .min(r.chars.len() - r.pos);
                r.pos += n;
                Ok(n)
            })?;
            set(p, "charactersSkipped", Value::String(skipped.to_string()))
        }
    }
}

/// `pub.io:mark`.
pub fn mark(p: &mut Value) -> Res {
    let target = target(p)?;
    let limit = number(p, "limit")?;
    match target {
        Target::Stream(id) => with_stream(id, |s| {
            s.mark = s.pos;
            Ok(())
        }),
        Target::Reader(id) => with_reader(id, |r| {
            open(r)?;
            if !r.markable {
                return Err(FlowError::service(
                    "[ISS.0086.9207] The mark method is not supported by the supplied InputStream.",
                ));
            }
            if limit < 0 {
                return Err(FlowError::service(
                    "java.lang.IllegalArgumentException: Read-ahead limit < 0",
                ));
            }
            r.mark = r.pos;
            Ok(())
        }),
    }
}

/// `pub.io:reset`: back to the mark, or to the start when there is none.
pub fn reset(p: &mut Value) -> Res {
    match target(p)? {
        Target::Stream(id) => with_stream(id, |s| {
            s.pos = s.mark;
            Ok(())
        }),
        Target::Reader(id) => with_reader(id, |r| {
            open(r)?;
            if r.markable {
                r.pos = r.mark;
            }
            Ok(())
        }),
    }
}

/// `pub.io:markSupported`.
pub fn mark_supported(p: &mut Value) -> Res {
    let supported = match target(p)? {
        Target::Stream(_) => true,
        Target::Reader(id) => with_reader(id, |r| Ok(r.markable))?,
    };
    set(p, "supported", Value::String(supported.to_string()))
}

/// `pub.io:close`: closes a reader (a stream stays readable) and takes `inputStream` and `reader`
/// out of the pipeline. It does not fail when there is nothing to close.
pub fn close(p: &mut Value) -> Res {
    if let Some(id) = handle(p.get("reader"), READER_TYPE) {
        with_reader(id, |r| {
            r.closed = true;
            Ok(())
        })?;
    }
    if let Some(o) = p.as_object_mut() {
        o.remove("inputStream");
        o.remove("reader");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stream(text: &str) -> Value {
        new_stream(text.as_bytes().to_vec()).unwrap()
    }

    fn buffer(n: usize) -> Value {
        textutil::bytes_to_value(&vec![0u8; n])
    }

    fn text(v: &Value) -> String {
        String::from_utf8(textutil::value_to_bytes(v).unwrap()).unwrap()
    }

    fn err(r: Res) -> String {
        r.unwrap_err().to_string()
    }

    #[test]
    fn read_skip_mark_and_reset_share_one_position() {
        let st = stream("qsaswdw");
        let mut p = json!({"stream": st, "buffer": buffer(10), "length": "3"});
        read(&mut p).unwrap();
        assert_eq!(p["bytesRead"], "3");
        assert_eq!(&text(&p["buffer"])[..3], "qsa");
        // a copy of the handle sees the new position
        let mut q = json!({"stream": st, "length": "1"});
        skip(&mut q).unwrap();
        assert_eq!(q["bytesSkipped"], "1");
        mark(&mut json!({"stream": st, "limit": "5"})).unwrap();
        let rest = take_rest(Some(&st)).unwrap().unwrap();
        assert_eq!(rest, b"wdw");
        // at the end: read gives -1 and leaves the buffer alone, skip gives 0
        let mut p = json!({"stream": st, "buffer": buffer(2), "length": "2"});
        read(&mut p).unwrap();
        assert_eq!(p["bytesRead"], "-1");
        assert_eq!(p["buffer"], json!([0, 0]));
        let mut p = json!({"stream": st, "length": "5"});
        skip(&mut p).unwrap();
        assert_eq!(p["bytesSkipped"], "0");
        reset(&mut json!({"stream": st})).unwrap();
        let mut p = json!({"stream": st, "buffer": buffer(3), "length": "3"});
        read(&mut p).unwrap();
        assert_eq!(text(&p["buffer"]), "wdw");
    }

    #[test]
    fn read_lengths_offsets_and_errors() {
        let st = stream("abcdef");
        let mut p = json!({"stream": st, "buffer": buffer(4), "offset": "1", "length": "2"});
        read(&mut p).unwrap();
        assert_eq!(p["buffer"], json!([0, 97, 98, 0]));
        // length 0 reads nothing; an empty length is the buffer size
        let mut p = json!({"stream": st, "buffer": buffer(4), "length": "0", "offset": ""});
        read(&mut p).unwrap();
        assert_eq!(p["bytesRead"], "0");
        let mut p = json!({"stream": st, "buffer": buffer(4), "length": ""});
        read(&mut p).unwrap();
        assert_eq!(p["bytesRead"], "4");
        let mut p = json!({"stream": st, "buffer": buffer(4)});
        read(&mut p).unwrap();
        assert_eq!(p["bytesRead"], "-1");

        let st = stream("abc");
        let bad = |extra: Value| {
            let mut p = json!({"stream": st, "buffer": buffer(4)});
            for (k, v) in extra.as_object().unwrap() {
                p[k] = v.clone();
            }
            err(read(&mut p))
        };
        assert!(bad(json!({"length": "-1"})).contains("9205"));
        assert!(bad(json!({"offset": "-1", "length": "1"})).contains("'offset'"));
        assert!(bad(json!({"offset": "2", "length": "3"})).contains("9206"));
        assert!(bad(json!({"length": "5"})).contains("9206"));
        assert!(bad(json!({"length": "x"})).contains("Unparseable number: \"x\""));
        assert!(err(read(&mut json!({"stream": st}))).contains("'buffer' is required"));
        assert!(err(read(&mut json!({"buffer": buffer(1)}))).contains("'stream' is required"));
    }

    #[test]
    fn skip_clamps_and_reports_its_errors() {
        let st = stream("abc");
        let mut p = json!({"stream": st, "length": "99"});
        skip(&mut p).unwrap();
        assert_eq!(p["bytesSkipped"], "3");
        let mut p = json!({"stream": st, "length": "-4"});
        skip(&mut p).unwrap();
        assert_eq!(p["bytesSkipped"], "0");
        assert!(err(skip(&mut json!({"stream": st}))).contains("9249"));
        assert!(err(skip(&mut json!({"stream": st, "length": ""}))).contains("9272"));
        assert!(err(skip(&mut json!({"stream": st, "length": "x"}))).contains("9253"));
        assert!(err(skip(&mut json!({"length": "1"}))).contains("'stream or reader' is required"));
    }

    #[test]
    fn mark_and_reset_on_a_stream() {
        let st = stream("abcdef");
        let rest = |st: &Value| String::from_utf8(take_rest(Some(st)).unwrap().unwrap()).unwrap();
        skip(&mut json!({"stream": st, "length": "2"})).unwrap();
        mark(&mut json!({"stream": st, "limit": "0"})).unwrap();
        assert_eq!(rest(&st), "cdef");
        reset(&mut json!({"stream": st})).unwrap();
        assert_eq!(rest(&st), "cdef");
        // the limit is ignored and may be negative
        mark(&mut json!({"stream": st, "limit": "-1"})).unwrap();
        assert!(err(mark(&mut json!({"stream": st, "limit": ""}))).contains("9272"));
        assert!(err(mark(&mut json!({"stream": st, "limit": "x"}))).contains("9253"));
        // no mark: reset goes to the start
        let st = stream("xyz");
        take_rest(Some(&st)).unwrap();
        reset(&mut json!({"stream": st})).unwrap();
        assert_eq!(rest(&st), "xyz");
        let mut p = json!({"stream": st});
        mark_supported(&mut p).unwrap();
        assert_eq!(p["supported"], "true");
    }

    #[test]
    fn readers_read_skip_mark_and_reset() {
        let rd = new_reader("qsaswdw", true).unwrap();
        let mut p = json!({"reader": rd, "length": "3"});
        read_as_string(&mut p).unwrap();
        assert_eq!(
            (p["lengthRead"].clone(), p["value"].clone()),
            (json!("3"), json!("qsa"))
        );
        let mut p = json!({"reader": rd, "length": "99"});
        skip(&mut p).unwrap();
        assert_eq!(p["charactersSkipped"], "4");
        let mut p = json!({"reader": rd, "length": "1"});
        read_as_string(&mut p).unwrap();
        assert_eq!(
            (p["lengthRead"].clone(), p["value"].clone()),
            (json!("-1"), Value::Null)
        );
        // no mark: reset goes to the start
        reset(&mut json!({"reader": rd})).unwrap();
        assert_eq!(
            reader_rest(&json!({"reader": rd}), "reader").unwrap(),
            "qsaswdw"
        );
        mark(&mut json!({"reader": rd, "limit": "0"})).unwrap();
        assert!(
            err(mark(&mut json!({"reader": rd, "limit": "-1"}))).contains("Read-ahead limit < 0")
        );
        assert!(err(skip(&mut json!({"reader": rd, "length": "-1"}))).contains("9205"));
        assert!(err(read_as_string(&mut json!({"reader": rd, "length": "0"}))).contains("9209"));
        assert!(err(read_as_string(&mut json!({"reader": rd, "length": ""}))).contains("9272"));
        assert!(
            err(read_as_string(&mut json!({"length": "1"}))).contains("Missing Parameter: reader")
        );
        let mut p = json!({"reader": rd});
        mark_supported(&mut p).unwrap();
        assert_eq!(p["supported"], "true");
    }

    #[test]
    fn a_reader_over_a_stream_cannot_be_marked_and_wins_over_the_stream() {
        let rd = new_reader("abc", false).unwrap();
        let st = stream("abc");
        let mut p = json!({"reader": rd, "stream": st});
        mark_supported(&mut p).unwrap();
        assert_eq!(p["supported"], "false");
        assert!(err(mark(&mut json!({"reader": rd, "limit": "1"}))).contains("9207"));
        skip(&mut json!({"reader": rd, "length": "1"})).unwrap();
        reset(&mut json!({"reader": rd})).unwrap();
        assert_eq!(reader_rest(&json!({"reader": rd}), "reader").unwrap(), "bc");
    }

    #[test]
    fn close_closes_a_reader_but_not_a_stream() {
        let st = stream("abc");
        let rd = new_reader("abc", true).unwrap();
        let mut p = json!({"inputStream": st, "reader": rd, "other": 1});
        close(&mut p).unwrap();
        assert_eq!(p, json!({"other": 1}));
        // a second close, and a close with nothing in the pipeline, are fine
        close(&mut p).unwrap();
        // the stream still reads; the reader refuses everything but markSupported
        let mut q = json!({"stream": st, "buffer": buffer(2), "length": "2"});
        read(&mut q).unwrap();
        assert_eq!(q["bytesRead"], "2");
        for e in [
            err(read_as_string(&mut json!({"reader": rd, "length": "1"}))),
            err(skip(&mut json!({"reader": rd, "length": "1"}))),
            err(mark(&mut json!({"reader": rd, "limit": "1"}))),
            err(reset(&mut json!({"reader": rd}))),
            err(reader_rest(&json!({"reader": rd}), "reader").map(|_| ())),
        ] {
            assert!(e.contains("Stream closed"), "{e}");
        }
        let mut q = json!({"reader": rd});
        mark_supported(&mut q).unwrap();
        assert_eq!(q["supported"], "true");
    }

    #[test]
    fn handles_from_an_earlier_run_do_not_work() {
        let st = stream("abc");
        reset_all();
        assert!(take_rest(Some(&st)).is_err());
        assert!(read_as_string(
            &mut json!({"reader": {"$type": "reader", "id": 1}, "length": "1"})
        )
        .is_err());
    }

    #[test]
    fn the_registry_is_limited() {
        reset_all();
        for _ in 0..MAX_OPEN {
            stream("x");
        }
        assert!(new_stream(vec![1]).is_err());
        reset_all();
        assert!(new_stream(vec![0; MAX_TOTAL + 1]).is_err());
    }
}
