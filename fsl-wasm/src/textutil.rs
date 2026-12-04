//! Text helpers behind the string services: URL and HTML escaping, base64, character encodings,
//! `MessageFormat` and a `DecimalFormat` subset.

use serde_json::Value;

use crate::decimal::{Dec, Mode};
use crate::error::FlowError;

// ----- URL and HTML escaping ---------------------------------------------------------------

/// `java.net.URLEncoder.encode(text, "UTF-8")`: space becomes `+`. Like Integration Server, `@`
/// is kept as it is.
pub fn url_encode(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for b in text.bytes() {
        match b {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'.' | b'-' | b'*' | b'_' | b'@' => {
                out.push(b as char)
            }
            b' ' => out.push('+'),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// `java.net.URLDecoder.decode(text, "UTF-8")`. Escaped bytes that are not valid UTF-8 become
/// U+FFFD. `None` for an incomplete or non-hex `%`-escape (Integration Server returns a null
/// `value` then, not an error).
pub fn url_decode(text: &str) -> Option<String> {
    let src = text.as_bytes();
    let mut bytes = Vec::with_capacity(src.len());
    let mut i = 0;
    while i < src.len() {
        match src[i] {
            b'+' => bytes.push(b' '),
            b'%' => {
                let hex = src
                    .get(i + 1..i + 3)
                    .filter(|h| h.iter().all(u8::is_ascii_hexdigit))
                    .and_then(|h| std::str::from_utf8(h).ok())
                    .and_then(|h| u8::from_str_radix(h, 16).ok())?;
                bytes.push(hex);
                i += 2;
            }
            b => bytes.push(b),
        }
        i += 1;
    }
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

/// Escapes `& < > " '`.
pub fn html_encode(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            c => out.push(c),
        }
    }
    out
}

/// Reverses [`html_encode`], and also reads `&apos;` and numeric references (`&#65;`, `&#x41;`).
/// Other named entities, such as `&nbsp;`, stay as they are, as in Integration Server.
pub fn html_decode(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        let tail = &rest[amp..];
        let decoded = tail.find(';').filter(|&semi| semi <= 10).and_then(|semi| {
            let name = &tail[1..semi];
            let c = match name {
                "amp" => '&',
                "lt" => '<',
                "gt" => '>',
                "quot" => '"',
                "apos" => '\'',
                _ => {
                    let num = name.strip_prefix('#')?;
                    let code = match num.strip_prefix('x') {
                        Some(hex) => u32::from_str_radix(hex, 16).ok()?,
                        None => num.parse().ok()?,
                    };
                    char::from_u32(code)?
                }
            };
            Some((c, semi))
        });
        match decoded {
            Some((c, semi)) => {
                out.push(c);
                rest = &tail[semi + 1..];
            }
            None => {
                out.push('&');
                rest = &tail[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

// ----- base64 and encodings ----------------------------------------------------------------

const B64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

/// Standard base64 with padding. With `wrap`, lines are 76 characters long, joined by `\n`.
pub fn base64_encode(bytes: &[u8], wrap: bool) -> String {
    let mut out = String::with_capacity(bytes.len() * 4 / 3 + 4);
    for chunk in bytes.chunks(3) {
        let n = (chunk[0] as u32) << 16
            | (*chunk.get(1).unwrap_or(&0) as u32) << 8
            | *chunk.get(2).unwrap_or(&0) as u32;
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(B64[(n >> (18 - 6 * i) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    if !wrap {
        return out;
    }
    out.as_bytes()
        .chunks(76)
        .map(|l| String::from_utf8_lossy(l).into_owned())
        .collect::<Vec<_>>()
        .join("\n")
}

/// Decodes base64. Like Integration Server, characters outside the alphabet (white space, `=`,
/// `-`, `_`, `!`, ...) are skipped, and missing padding is accepted.
pub fn base64_decode(text: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(text.len() * 3 / 4);
    let (mut acc, mut bits) = (0u32, 0u32);
    for c in text.chars() {
        let Some(v) = B64.iter().position(|&b| b as char == c) else {
            continue;
        };
        acc = acc << 6 | v as u32;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits & 0xff) as u8);
        }
    }
    out
}

/// Text to bytes. Supports UTF-8 (the default), US-ASCII and ISO-8859-1.
pub fn encode_text(text: &str, encoding: &str) -> Result<Vec<u8>, FlowError> {
    match normalize(encoding) {
        None => Ok(text.as_bytes().to_vec()),
        Some(Charset::Latin1) => Ok(text
            .chars()
            .map(|c| if (c as u32) < 256 { c as u8 } else { b'?' })
            .collect()),
        Some(Charset::Ascii) => Ok(text
            .chars()
            .map(|c| if c.is_ascii() { c as u8 } else { b'?' })
            .collect()),
        Some(Charset::Unknown) => Err(FlowError::service(format!(
            "Unsupported encoding: {encoding}"
        ))),
    }
}

/// Bytes to text, using the same encodings as [`encode_text`].
pub fn decode_bytes(bytes: &[u8], encoding: &str) -> Result<String, FlowError> {
    match normalize(encoding) {
        None => Ok(String::from_utf8_lossy(bytes).into_owned()),
        Some(Charset::Latin1) => Ok(bytes.iter().map(|&b| b as char).collect()),
        Some(Charset::Ascii) => Ok(bytes
            .iter()
            .map(|&b| if b < 128 { b as char } else { '\u{fffd}' })
            .collect()),
        Some(Charset::Unknown) => Err(FlowError::service(format!(
            "Unsupported encoding: {encoding}"
        ))),
    }
}

enum Charset {
    Latin1,
    Ascii,
    Unknown,
}

/// `None` means UTF-8.
fn normalize(encoding: &str) -> Option<Charset> {
    match encoding
        .trim()
        .to_ascii_uppercase()
        .replace('_', "-")
        .as_str()
    {
        "" | "UTF-8" | "UTF8" => None,
        "ISO-8859-1" | "LATIN1" | "ISO8859-1" => Some(Charset::Latin1),
        "US-ASCII" | "ASCII" => Some(Charset::Ascii),
        _ => Some(Charset::Unknown),
    }
}

/// The `bytes` of a pipeline value: a JSON array of integers 0-255, or text read as UTF-8.
pub fn value_to_bytes(v: &Value) -> Result<Vec<u8>, FlowError> {
    match v {
        Value::Array(items) => items
            .iter()
            .map(|i| {
                i.as_i64()
                    .or_else(|| i.as_str().and_then(|t| t.trim().parse().ok()))
                    .map(|n| n as u8)
                    .ok_or_else(|| FlowError::service("bytes must be an array of integers"))
            })
            .collect(),
        Value::Null => Ok(Vec::new()),
        other => Ok(crate::value::to_text(other).into_bytes()),
    }
}

/// Bytes as a JSON array of integers 0-255.
pub fn bytes_to_value(bytes: &[u8]) -> Value {
    Value::Array(bytes.iter().map(|&b| Value::from(b as i64)).collect())
}

// ----- MessageFormat -----------------------------------------------------------------------

/// `MessageFormat` for `{n}` placeholders and `'` quoting, with the ICU "double optional"
/// apostrophe rules that Integration Server shows: `''` is one `'`; a `'` starts quoted text only
/// when a `{` or `}` follows, and ends at the next single `'`; any other `'` is literal, except a
/// lone trailing one, which is dropped. A placeholder without a matching argument stays as it is.
/// Format types (`{0,number}`) are rejected.
pub fn message_format(pattern: &str, args: &[String]) -> Result<String, FlowError> {
    let chars: Vec<char> = pattern.chars().collect();
    let mut out = String::new();
    let mut i = 0;
    while i < chars.len() {
        match chars[i] {
            '\'' if chars.get(i + 1) == Some(&'\'') => {
                out.push('\'');
                i += 2;
            }
            '\'' if matches!(chars.get(i + 1), Some('{' | '}')) => {
                i += 1;
                while i < chars.len() {
                    if chars[i] == '\'' {
                        if chars.get(i + 1) == Some(&'\'') {
                            out.push('\'');
                            i += 2;
                            continue;
                        }
                        break;
                    }
                    out.push(chars[i]);
                    i += 1;
                }
                i += 1;
            }
            '\'' if i + 1 == chars.len() => i += 1,
            '{' => {
                let close = chars[i..]
                    .iter()
                    .position(|&c| c == '}')
                    .ok_or_else(|| FlowError::service("messageFormat: unmatched '{' in pattern"))?;
                let body: String = chars[i + 1..i + close].iter().collect();
                if body.contains(',') {
                    return Err(FlowError::service(
                        "messageFormat: format types in placeholders are not supported",
                    ));
                }
                let n: usize = body.trim().parse().map_err(|_| {
                    FlowError::service(format!("messageFormat: bad placeholder '{{{body}}}'"))
                })?;
                match args.get(n) {
                    Some(a) => out.push_str(a),
                    None => out.push_str(&format!("{{{n}}}")),
                }
                i += close + 1;
            }
            c => {
                out.push(c);
                i += 1;
            }
        }
    }
    Ok(out)
}

// ----- DecimalFormat subset ----------------------------------------------------------------

/// Formats `num` with a `java.text.DecimalFormat` pattern such as `#,##0.00`, `0.0#` or `0%`.
///
/// Supported: `0`, `#`, `,`, `.`, a trailing `%`, and literal prefix and suffix text. Not
/// supported: exponents, `;` sub-patterns and quoting. Rounding is half-even, like `DecimalFormat`.
pub fn numeric_format(num: &str, pattern: &str) -> Result<String, FlowError> {
    if pattern.contains([';', 'E', '\'']) {
        return Err(FlowError::service(
            "numericFormat: exponents, ';' and quotes are not supported",
        ));
    }
    let is_pat = |c: char| matches!(c, '0' | '#' | ',' | '.');
    let start = pattern.find(is_pat).ok_or_else(|| {
        FlowError::service("numericFormat: the pattern has no digit placeholders")
    })?;
    let end = pattern.rfind(is_pat).map(|i| i + 1).unwrap_or(start);
    let (prefix, core, suffix) = (&pattern[..start], &pattern[start..end], &pattern[end..]);
    if core.chars().filter(|&c| c == '.').count() > 1 {
        return Err(FlowError::service(
            "numericFormat: more than one '.' in the pattern",
        ));
    }
    let (int_pat, frac_pat) = core.split_once('.').unwrap_or((core, ""));
    let min_int = int_pat.chars().filter(|&c| c == '0').count();
    let min_frac = frac_pat.chars().filter(|&c| c == '0').count();
    let max_frac = frac_pat.chars().filter(|&c| c == '0' || c == '#').count();
    let group = int_pat
        .rfind(',')
        .map(|i| int_pat.len() - i - 1)
        .filter(|&g| g > 0);

    let mut dec = Dec::parse(num)
        .ok_or_else(|| FlowError::service(format!("numericFormat: '{num}' is not a number")))?;
    if suffix.contains('%') || prefix.contains('%') {
        // Multiply by 100 by moving the decimal point two places.
        dec = if dec.scale >= 2 {
            Dec {
                scale: dec.scale - 2,
                ..dec
            }
        } else {
            let unscaled = dec
                .unscaled
                .checked_mul(10u128.pow(2 - dec.scale))
                .ok_or_else(|| FlowError::service("numericFormat: number is too large"))?;
            Dec {
                unscaled,
                scale: 0,
                ..dec
            }
        };
    }
    let rounded = dec
        .round(max_frac as i64, Mode::HalfEven)
        .ok_or_else(|| FlowError::service("numericFormat: number is too large"))?;
    let (int_digits, frac_digits) = rounded.parts();
    let mut frac = frac_digits;
    while frac.len() > min_frac && frac.ends_with('0') {
        frac.pop();
    }
    let int_trim = int_digits.trim_start_matches('0');
    let mut int_text = int_trim.to_string();
    while int_text.len() < min_int {
        int_text.insert(0, '0');
    }
    if let Some(g) = group {
        let digits: Vec<char> = int_text.chars().collect();
        let mut grouped = String::new();
        for (i, c) in digits.iter().enumerate() {
            if i > 0 && (digits.len() - i).is_multiple_of(g) {
                grouped.push(',');
            }
            grouped.push(*c);
        }
        int_text = grouped;
    }
    let mut body = int_text;
    if !frac.is_empty() {
        body.push('.');
        body.push_str(&frac);
    }
    if body.is_empty() {
        body.push('0');
    }
    let negative = rounded.is_negative();
    Ok(format!(
        "{}{prefix}{body}{suffix}",
        if negative { "-" } else { "" }
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn url_round_trip() {
        assert_eq!(url_encode("a b&c=d/é"), "a+b%26c%3Dd%2F%C3%A9");
        assert_eq!(url_encode("a@b"), "a@b");
        assert_eq!(url_decode("a+b%26c%3Dd%2F%C3%A9").unwrap(), "a b&c=d/é");
        // Bad escapes give no value; invalid UTF-8 becomes U+FFFD.
        for bad in ["%zz", "%4", "%4g", "a%", "100%"] {
            assert_eq!(url_decode(bad), None, "{bad}");
        }
        assert_eq!(url_decode("%FF").unwrap(), "\u{fffd}");
    }

    #[test]
    fn html_round_trip() {
        assert_eq!(
            html_encode("<a href=\"x\">&'</a>"),
            "&lt;a href=&quot;x&quot;&gt;&amp;&#39;&lt;/a&gt;"
        );
        assert_eq!(
            html_decode("&lt;b&gt; &amp;amp; &#65;&#x42; &bogus; &"),
            "<b> &amp; AB &bogus; &"
        );
        // Only the five XML entities and numeric references are decoded; lowercase `x` only.
        assert_eq!(
            html_decode("&nbsp;&copy;&AMP;&#X41;&#;&#xZZ;"),
            "&nbsp;&copy;&AMP;&#X41;&#;&#xZZ;"
        );
        assert_eq!(html_decode("&apos;&#39;&#x27;"), "'''");
    }

    #[test]
    fn base64_round_trip() {
        assert_eq!(base64_encode(b"", false), "");
        assert_eq!(base64_encode(b"f", false), "Zg==");
        assert_eq!(base64_encode(b"fo", false), "Zm8=");
        assert_eq!(base64_encode(b"foo", false), "Zm9v");
        assert_eq!(base64_decode("Zm9vYg=="), b"foob");
        assert_eq!(base64_decode("Zm9v\nYg"), b"foob");
        // Characters outside the alphabet are skipped.
        assert_eq!(base64_decode("Zm9*v-Yg!="), b"foob");
        assert!(base64_decode("!!!").is_empty());
        let long = base64_encode(&[7u8; 100], true);
        assert!(long.contains('\n'));
        assert_eq!(base64_decode(&long), vec![7u8; 100]);
    }

    #[test]
    fn encodings() {
        assert_eq!(encode_text("é", "ISO-8859-1").unwrap(), vec![0xe9]);
        assert_eq!(decode_bytes(&[0xe9], "ISO-8859-1").unwrap(), "é");
        assert_eq!(encode_text("é", "UTF-8").unwrap(), vec![0xc3, 0xa9]);
        assert!(encode_text("x", "EBCDIC").is_err());
    }

    #[test]
    fn message_format_cases() {
        let args = vec!["Ann".to_string(), "3".to_string()];
        assert_eq!(
            message_format("Hi {0}, you have {1} items", &args).unwrap(),
            "Hi Ann, you have 3 items"
        );
        assert_eq!(message_format("it''s {0}", &args).unwrap(), "it's Ann");
        assert_eq!(message_format("'{0}' is {0}", &args).unwrap(), "{0} is Ann");
        // A `'` that is not followed by `{` or `}` is literal; a lone trailing one is dropped.
        assert_eq!(message_format("it's {0}", &args).unwrap(), "it's Ann");
        assert_eq!(message_format("a'b {0}", &args).unwrap(), "a'b Ann");
        assert_eq!(
            message_format("it's '{0}' and {0}", &args).unwrap(),
            "it's {0} and Ann"
        );
        assert_eq!(message_format("'", &args).unwrap(), "");
        assert_eq!(message_format("a}", &args).unwrap(), "a}");
        assert_eq!(message_format("{5}", &args).unwrap(), "{5}");
        assert!(message_format("{0,number}", &args).is_err());
        assert!(message_format("{0", &args).is_err());
    }

    #[test]
    fn numeric_format_cases() {
        assert_eq!(
            numeric_format("1234567.891", "#,##0.00").unwrap(),
            "1,234,567.89"
        );
        assert_eq!(numeric_format("5", "0.00").unwrap(), "5.00");
        assert_eq!(numeric_format("5.10", "0.0#").unwrap(), "5.1");
        assert_eq!(numeric_format("0.5", "#.##").unwrap(), ".5");
        assert_eq!(numeric_format("0", "#.##").unwrap(), "0");
        assert_eq!(numeric_format("7", "000").unwrap(), "007");
        assert_eq!(numeric_format("-1234.5", "#,##0.0").unwrap(), "-1,234.5");
        assert_eq!(numeric_format("2.5", "0").unwrap(), "2");
        assert_eq!(numeric_format("3.5", "0").unwrap(), "4");
        assert_eq!(numeric_format("12.5", "$0.00").unwrap(), "$12.50");
        assert_eq!(numeric_format("0.256", "0%").unwrap(), "26%");
        assert!(numeric_format("x", "0.0").is_err());
        assert!(numeric_format("1", "abc").is_err());
    }
}
