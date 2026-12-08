//! `pub.compress:compressData` and `pub.compress:decompressData`.
//!
//! Source: IBM webMethods Integration Server 12.1.0 Built-In Services Reference, "Compress Folder"
//! (last updated 2026-05-04). Not checked against a running server; behaviours noted with
//! "assumption" in `docs/supported-subset.md` are guesses from the documentation.
//!
//! Supported compression schemes: `gzip` and `deflate` (case-insensitive).
//!
//! The input data can be a `string`, a `byte[]` (JSON array of integers 0-255), or a stream
//! handle. When more than one is present, `string` wins, then `bytes`, then `stream`, matching
//! the documented priority. For `compressData`, `encoding` converts the string to bytes first.
//! `loadAs` controls the output form: `"bytes"` → byte array, `"stream"` → stream handle.

use std::io::{Read, Write};

use flate2::read::{DeflateDecoder, GzDecoder};
use flate2::write::{DeflateEncoder, GzEncoder};
use flate2::Compression;
use serde_json::Value;

use crate::error::FlowError;
use crate::iostreams;
use crate::services::{s, set, Res};
use crate::textutil;

// ----- public dispatch ----------------------------------------------------------------------

pub fn call(name: &str, p: &mut Value) -> Res {
    match name {
        "pub.compress:compressData" => compress(p),
        "pub.compress:decompressData" => decompress(p),
        other => Err(FlowError::service(format!("{other} has no implementation"))),
    }
}

// ----- compressData -------------------------------------------------------------------------

fn compress(p: &mut Value) -> Res {
    let raw = read_input_bytes(p, true)?;
    let scheme = scheme(p)?;
    let compressed = apply_compression(scheme, &raw)?;
    write_output(p, compressed, "compressedData")
}

fn read_input_bytes(p: &Value, for_compress: bool) -> Result<Vec<u8>, FlowError> {
    let data = p.get("data").and_then(Value::as_object);

    // Priority: string → bytes → stream (documented).
    if let Some(s_val) = data.and_then(|d| d.get("string")) {
        if !s_val.is_null() {
            let text = crate::value::to_text(s_val);
            if for_compress {
                // `encoding` converts the string to bytes for compressData only.
                let enc = p
                    .get("encoding")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                return textutil::encode_text(&text, &enc);
            } else {
                return Ok(text.into_bytes());
            }
        }
    }

    if let Some(b_val) = data.and_then(|d| d.get("bytes")) {
        if !b_val.is_null() {
            return textutil::value_to_bytes(b_val);
        }
    }

    if let Some(stream_val) = data.and_then(|d| d.get("stream")) {
        if !stream_val.is_null() {
            return iostreams::take_rest(Some(stream_val))?.ok_or_else(|| {
                FlowError::service("data/stream is not a valid input stream handle")
            });
        }
    }

    Err(FlowError::service(
        "[ISS.0086.9249] Missing Parameter: data",
    ))
}

// ----- decompressData -----------------------------------------------------------------------

fn decompress(p: &mut Value) -> Res {
    let raw = read_compressed_bytes(p)?;
    let scheme = scheme(p)?;
    let decompressed = apply_decompression(scheme, &raw)?;
    write_output(p, decompressed, "decompressedData")
}

fn read_compressed_bytes(p: &Value) -> Result<Vec<u8>, FlowError> {
    let data = p.get("data").and_then(Value::as_object);

    // decompressData takes bytes or stream (no string input documented).
    if let Some(b_val) = data.and_then(|d| d.get("bytes")) {
        if !b_val.is_null() {
            return textutil::value_to_bytes(b_val);
        }
    }

    if let Some(stream_val) = data.and_then(|d| d.get("stream")) {
        if !stream_val.is_null() {
            return iostreams::take_rest(Some(stream_val))?.ok_or_else(|| {
                FlowError::service("data/stream is not a valid input stream handle")
            });
        }
    }

    Err(FlowError::service(
        "[ISS.0086.9249] Missing Parameter: data",
    ))
}

// ----- scheme -------------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq)]
enum Scheme {
    Gzip,
    Deflate,
}

fn scheme(p: &Value) -> Result<Scheme, FlowError> {
    let v = s(p, "compressionScheme");
    match v.trim().to_ascii_lowercase().as_str() {
        "gzip" => Ok(Scheme::Gzip),
        "deflate" => Ok(Scheme::Deflate),
        "" => Err(FlowError::service(
            "[ISS.0086.9249] Missing Parameter: compressionScheme",
        )),
        other => Err(FlowError::service(format!(
            "unsupported compressionScheme '{other}': must be gzip or deflate"
        ))),
    }
}

// ----- compress / decompress with flate2 ----------------------------------------------------

fn apply_compression(scheme: Scheme, data: &[u8]) -> Result<Vec<u8>, FlowError> {
    let mut buf = Vec::with_capacity(data.len() / 2 + 64);
    match scheme {
        Scheme::Gzip => {
            let mut enc = GzEncoder::new(&mut buf, Compression::default());
            enc.write_all(data).map_err(io_err)?;
            enc.finish().map_err(io_err)?;
        }
        Scheme::Deflate => {
            let mut enc = DeflateEncoder::new(&mut buf, Compression::default());
            enc.write_all(data).map_err(io_err)?;
            enc.finish().map_err(io_err)?;
        }
    }
    Ok(buf)
}

fn apply_decompression(scheme: Scheme, data: &[u8]) -> Result<Vec<u8>, FlowError> {
    let mut buf = Vec::new();
    match scheme {
        Scheme::Gzip => {
            GzDecoder::new(data).read_to_end(&mut buf).map_err(io_err)?;
        }
        Scheme::Deflate => {
            DeflateDecoder::new(data)
                .read_to_end(&mut buf)
                .map_err(io_err)?;
        }
    }
    Ok(buf)
}

fn io_err(e: std::io::Error) -> FlowError {
    FlowError::service(format!("compression error: {e}"))
}

// ----- output -------------------------------------------------------------------------------

fn write_output(p: &mut Value, data: Vec<u8>, field: &str) -> Res {
    let load_as = s(p, "loadAs");
    match load_as.trim().to_ascii_lowercase().as_str() {
        "bytes" => {
            let bytes_val = textutil::bytes_to_value(&data);
            set(p, field, serde_json::json!({ "bytes": bytes_val }))
        }
        "stream" => {
            let handle = iostreams::new_stream(data)?;
            set(p, field, serde_json::json!({ "stream": handle }))
        }
        "" => Err(FlowError::service(
            "[ISS.0086.9249] Missing Parameter: loadAs",
        )),
        other => Err(FlowError::service(format!(
            "unsupported loadAs '{other}': must be bytes or stream"
        ))),
    }
}

// ----- tests --------------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::iostreams::new_stream;
    use crate::textutil::{bytes_to_value, value_to_bytes};

    fn compress_bytes(scheme: &str, data: &[u8]) -> Vec<u8> {
        let bytes_val = bytes_to_value(data);
        let mut p = json!({
            "data": { "bytes": bytes_val },
            "compressionScheme": scheme,
            "loadAs": "bytes"
        });
        call("pub.compress:compressData", &mut p).unwrap();
        value_to_bytes(&p["compressedData"]["bytes"]).unwrap()
    }

    fn decompress_bytes(scheme: &str, data: &[u8]) -> Vec<u8> {
        let bytes_val = bytes_to_value(data);
        let mut p = json!({
            "data": { "bytes": bytes_val },
            "compressionScheme": scheme,
            "loadAs": "bytes"
        });
        call("pub.compress:decompressData", &mut p).unwrap();
        value_to_bytes(&p["decompressedData"]["bytes"]).unwrap()
    }

    #[test]
    fn gzip_round_trip() {
        let original =
            b"hello, world! hello, world! hello, world! hello, world! hello, world! hello, world!";
        let compressed = compress_bytes("gzip", original);
        assert!(compressed.len() < original.len(), "should compress");
        assert_eq!(decompress_bytes("gzip", &compressed), original);
    }

    #[test]
    fn deflate_round_trip() {
        let original = b"hello, world! hello, world!";
        let compressed = compress_bytes("deflate", original);
        assert!(compressed.len() < original.len(), "should compress");
        assert_eq!(decompress_bytes("deflate", &compressed), original);
    }

    #[test]
    fn scheme_is_case_insensitive() {
        let data = b"test data";
        let c = compress_bytes("GZIP", data);
        assert_eq!(decompress_bytes("Gzip", &c), data);
    }

    #[test]
    fn stream_input_and_output() {
        let original = b"stream round trip";
        let stream = new_stream(original.to_vec()).unwrap();
        let mut p = json!({
            "data": { "stream": stream },
            "compressionScheme": "gzip",
            "loadAs": "stream"
        });
        call("pub.compress:compressData", &mut p).unwrap();
        // The output is a stream handle; decompress it.
        let handle = p["compressedData"]["stream"].clone();
        let compressed = crate::iostreams::take_rest(Some(&handle)).unwrap().unwrap();
        assert_eq!(decompress_bytes("gzip", &compressed), original);
    }

    #[test]
    fn string_input_uses_encoding() {
        let text = "é"; // U+00E9; two bytes in UTF-8, one in ISO-8859-1
        let mut p = json!({
            "data": { "string": text },
            "compressionScheme": "gzip",
            "loadAs": "bytes",
            "encoding": "ISO-8859-1"
        });
        call("pub.compress:compressData", &mut p).unwrap();
        let compressed = value_to_bytes(&p["compressedData"]["bytes"]).unwrap();
        // Decompress and verify we get the ISO-8859-1 byte [0xE9].
        let decompressed = decompress_bytes("gzip", &compressed);
        assert_eq!(decompressed, vec![0xe9u8]);
    }

    #[test]
    fn errors_on_bad_inputs() {
        // Missing data
        let mut p = json!({"compressionScheme": "gzip", "loadAs": "bytes"});
        assert!(call("pub.compress:compressData", &mut p).is_err());
        // Unknown scheme
        let mut p =
            json!({"data": {"bytes": [1]}, "compressionScheme": "brotli", "loadAs": "bytes"});
        assert!(call("pub.compress:compressData", &mut p).is_err());
        // Unknown loadAs
        let mut p =
            json!({"data": {"bytes": [1]}, "compressionScheme": "gzip", "loadAs": "string"});
        assert!(call("pub.compress:compressData", &mut p).is_err());
        // Missing loadAs
        let mut p = json!({"data": {"bytes": [1]}, "compressionScheme": "gzip"});
        assert!(call("pub.compress:compressData", &mut p).is_err());
        // Corrupt compressed data
        let mut p =
            json!({"data": {"bytes": [1,2,3]}, "compressionScheme": "gzip", "loadAs": "bytes"});
        assert!(call("pub.compress:decompressData", &mut p).is_err());
    }
}
