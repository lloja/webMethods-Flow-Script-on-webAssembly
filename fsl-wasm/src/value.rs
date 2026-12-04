//! Conversions between pipeline values and the text/number forms that flow services use.

use std::cmp::Ordering;

use serde_json::Value;

/// Text form of a value, as a `String` pipeline variable would show it. `null` becomes "".
pub fn to_text(v: &Value) -> String {
    match v {
        Value::Null => String::new(),
        Value::String(s) => s.clone(),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                i.to_string()
            } else if let Some(u) = n.as_u64() {
                u.to_string()
            } else {
                java_double_string(n.as_f64().unwrap_or(f64::NAN))
            }
        }
        other => other.to_string(),
    }
}

/// Parses a decimal number. Unlike Rust's `f64::from_str`, this rejects "inf" and "nan".
pub fn parse_num(s: &str) -> Option<f64> {
    let t = s.trim();
    let body = t.strip_prefix(['+', '-']).unwrap_or(t);
    let first = body.chars().next()?;
    if !(first.is_ascii_digit() || first == '.') {
        return None;
    }
    if body
        .chars()
        .any(|c| c.is_alphabetic() && c != 'e' && c != 'E')
    {
        return None;
    }
    t.parse::<f64>().ok()
}

/// Numeric value of a JSON number or of a string that holds a number.
pub fn as_number(v: &Value) -> Option<f64> {
    match v {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => parse_num(s),
        _ => None,
    }
}

/// Value used by `IF`, `WHILE`, `!`, `&&` and `||`.
pub fn truthy(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::String(s) => s.trim().eq_ignore_ascii_case("true"),
        Value::Number(n) => n.as_f64().map(|f| f != 0.0).unwrap_or(false),
        Value::Array(a) => !a.is_empty(),
        Value::Object(o) => !o.is_empty(),
    }
}

/// A number as a pipeline value: whole numbers become integers, the rest stay floating point.
pub fn num_value(f: f64) -> Value {
    if !f.is_finite() {
        return Value::String(java_double_string(f));
    }
    if f.fract() == 0.0 && f.abs() < 9.0e15 {
        return Value::from(f as i64);
    }
    serde_json::Number::from_f64(f)
        .map(Value::Number)
        .unwrap_or(Value::Null)
}

/// Orders two values the way the flow comparison operators do. Returns `None` when the two
/// values cannot be ordered (a missing value against a present one).
pub fn compare(l: &Value, r: &Value) -> Option<Ordering> {
    match (l.is_null(), r.is_null()) {
        (true, true) => return Some(Ordering::Equal),
        (true, false) | (false, true) => return None,
        _ => {}
    }
    if let (Some(a), Some(b)) = (as_number(l), as_number(r)) {
        return a.partial_cmp(&b);
    }
    Some(to_text(l).cmp(&to_text(r)))
}

/// Formats a double like Java's `Double.toString`.
pub fn java_double_string(f: f64) -> String {
    if f.is_nan() {
        return "NaN".to_string();
    }
    if f.is_infinite() {
        return if f > 0.0 { "Infinity" } else { "-Infinity" }.to_string();
    }
    if f == 0.0 {
        return if f.is_sign_negative() { "-0.0" } else { "0.0" }.to_string();
    }
    let abs = f.abs();
    if (1e-3..1e7).contains(&abs) {
        let s = format!("{f}");
        if s.contains('.') {
            s
        } else {
            format!("{s}.0")
        }
    } else {
        // Rust prints the shortest round-trip digits as `1.5e-5`; Java wants `1.5E-5`.
        let s = format!("{f:e}");
        let (mantissa, exp) = s.split_once('e').unwrap_or((&s, "0"));
        let mantissa = if mantissa.contains('.') {
            mantissa.to_string()
        } else {
            format!("{mantissa}.0")
        };
        format!("{mantissa}E{exp}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn java_double_formatting() {
        assert_eq!(java_double_string(3.0), "3.0");
        assert_eq!(java_double_string(1e7), "1.0E7");
        assert_eq!(java_double_string(1.5e-5), "1.5E-5");
        assert_eq!(java_double_string(0.001), "0.001");
        assert_eq!(java_double_string(-2.5), "-2.5");
        assert_eq!(java_double_string(123456.789), "123456.789");
        assert_eq!(java_double_string(f64::INFINITY), "Infinity");
        assert_eq!(java_double_string(f64::NEG_INFINITY), "-Infinity");
        assert_eq!(java_double_string(f64::NAN), "NaN");
        assert_eq!(java_double_string(0.0), "0.0");
    }

    #[test]
    fn parses_numbers_strictly() {
        assert_eq!(parse_num(" 42 "), Some(42.0));
        assert_eq!(parse_num("-3.5"), Some(-3.5));
        assert_eq!(parse_num("1e3"), Some(1000.0));
        assert_eq!(parse_num("inf"), None);
        assert_eq!(parse_num("NaN"), None);
        assert_eq!(parse_num(""), None);
        assert_eq!(parse_num("abc"), None);
    }

    #[test]
    fn text_forms() {
        assert_eq!(to_text(&json!(null)), "");
        assert_eq!(to_text(&json!(5)), "5");
        assert_eq!(to_text(&json!(2.5)), "2.5");
        assert_eq!(to_text(&json!(true)), "true");
    }

    #[test]
    fn comparison_rules() {
        assert_eq!(compare(&json!("05"), &json!(5)), Some(Ordering::Equal));
        assert_eq!(compare(&json!("b"), &json!("a")), Some(Ordering::Greater));
        assert_eq!(compare(&json!(null), &json!(null)), Some(Ordering::Equal));
        assert_eq!(compare(&json!(null), &json!("x")), None);
    }

    #[test]
    fn whole_numbers_become_integers() {
        assert_eq!(num_value(4.0), json!(4));
        assert_eq!(num_value(4.5), json!(4.5));
    }
}
