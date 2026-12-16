//! `pub.date:*` services.
//!
//! Patterns follow `java.text.SimpleDateFormat` (English names only). Time zones are UTC, the
//! `GMT+hh:mm` forms, and a few fixed-offset abbreviations; there is no zone database, so region
//! names such as `America/New_York` are rejected. A `java.util.Date` is carried through the
//! pipeline as an ISO-8601 UTC string (`2024-01-15T10:30:00.000Z`).

use serde_json::Value;

use crate::error::FlowError;
use crate::host;
use crate::services::{int_or, out, s, set, Res};
use crate::value::to_text;

const MONTHS: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];
const DAYS: [&str; 7] = [
    "Sunday",
    "Monday",
    "Tuesday",
    "Wednesday",
    "Thursday",
    "Friday",
    "Saturday",
];
const MS_DAY: i64 = 86_400_000;
const INSTANT: &str = "yyyy-MM-dd'T'HH:mm:ss.SSS'Z'";

/// Time zone abbreviations with a fixed offset in minutes (no daylight saving).
const ABBREVIATIONS: &[(&str, i64)] = &[
    ("EST", -300),
    ("EDT", -240),
    ("CST", -360),
    ("CDT", -300),
    ("MST", -420),
    ("MDT", -360),
    ("PST", -480),
    ("PDT", -420),
    ("CET", 60),
    ("CEST", 120),
    ("EET", 120),
    ("EEST", 180),
    ("WET", 0),
    ("WEST", 60),
    ("BST", 60),
    ("JST", 540),
    ("IST", 330),
];

// ----- calendar arithmetic ---------------------------------------------------------------------

/// A broken-down date and time in some fixed-offset zone. Month is 1-based.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Fields {
    year: i64,
    month: i64,
    day: i64,
    hour: i64,
    min: i64,
    sec: i64,
    ms: i64,
}

pub(crate) fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

pub(crate) fn civil_from_days(z: i64) -> (i64, i64, i64) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (if m <= 2 { y + 1 } else { y }, m, d)
}

pub(crate) fn days_in_month(y: i64, m: i64) -> i64 {
    match m {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        _ => {
            if (y % 4 == 0 && y % 100 != 0) || y % 400 == 0 {
                29
            } else {
                28
            }
        }
    }
}

/// Largest absolute year the calendar arithmetic accepts. Dates this far out are meaningless, and
/// the cap keeps every product below in range.
const MAX_YEAR: i128 = 1_000_000_000;

fn out_of_range() -> FlowError {
    FlowError::service("the date is out of range")
}

impl Fields {
    /// Epoch milliseconds of these local fields in a zone `offset` minutes east of UTC. Out of
    /// range fields roll over, like a lenient `Calendar`. Values that do not fit are an error.
    fn to_ms(self, offset: i64) -> Result<i64, FlowError> {
        let total = i128::from(self.year) * 12 + i128::from(self.month) - 1;
        let year = total.div_euclid(12);
        if year.abs() > MAX_YEAR {
            return Err(out_of_range());
        }
        let (y, m) = (year as i64, total.rem_euclid(12) as i64 + 1);
        let days = i128::from(days_from_civil(y, m, 1)) + i128::from(self.day) - 1;
        let local = days * i128::from(MS_DAY)
            + i128::from(self.hour) * 3_600_000
            + i128::from(self.min) * 60_000
            + i128::from(self.sec) * 1000
            + i128::from(self.ms);
        i64::try_from(local - i128::from(offset) * 60_000).map_err(|_| out_of_range())
    }

    fn from_ms(ms: i64, offset: i64) -> Fields {
        let local = ms.saturating_add(offset * 60_000);
        let days = local.div_euclid(MS_DAY);
        let rem = local.rem_euclid(MS_DAY);
        let (year, month, day) = civil_from_days(days);
        Fields {
            year,
            month,
            day,
            hour: rem / 3_600_000,
            min: rem % 3_600_000 / 60_000,
            sec: rem % 60_000 / 1000,
            ms: rem % 1000,
        }
    }

    /// Adds calendar months, keeping the day of month when possible and clamping it otherwise.
    fn add_months(mut self, months: i64) -> Result<Fields, FlowError> {
        let total = i128::from(self.year) * 12 + i128::from(self.month) - 1 + i128::from(months);
        let year = total.div_euclid(12);
        if year.abs() > MAX_YEAR {
            return Err(out_of_range());
        }
        self.year = year as i64;
        self.month = total.rem_euclid(12) as i64 + 1;
        self.day = self.day.min(days_in_month(self.year, self.month));
        Ok(self)
    }
}

// ----- time zones ------------------------------------------------------------------------------

/// Parses `+hh`, `+hh:mm`, `+hhmm` or `+h` (with an optional trailing `h`) into minutes.
fn parse_offset(text: &str) -> Option<i64> {
    let t = text.trim().trim_end_matches(['h', 'H']).trim();
    let (sign, digits) = match t.chars().next()? {
        '+' => (1, &t[1..]),
        '-' => (-1, &t[1..]),
        _ => return None,
    };
    let digits = digits.trim();
    let (h, m) = if let Some((h, m)) = digits.split_once(':') {
        (h, m)
    } else if digits.len() > 2 {
        digits.split_at(digits.len() - 2)
    } else {
        (digits, "0")
    };
    let (h, m) = (h.trim().parse::<i64>().ok()?, m.trim().parse::<i64>().ok()?);
    if h > 18 || m > 59 {
        return None;
    }
    Some(sign * (h * 60 + m))
}

/// Offset in minutes east of UTC. An empty name is GMT, as the catalog documents.
pub fn parse_tz(name: &str) -> Result<i64, FlowError> {
    let t = name.trim();
    let upper = t.to_ascii_uppercase();
    if t.is_empty() || matches!(upper.as_str(), "UTC" | "GMT" | "Z" | "UT") {
        return Ok(0);
    }
    if let Some((_, off)) = ABBREVIATIONS.iter().find(|(n, _)| *n == upper) {
        return Ok(*off);
    }
    let rest = upper
        .strip_prefix("GMT")
        .or_else(|| upper.strip_prefix("UTC"))
        .unwrap_or(&upper);
    if let Some(off) = parse_offset(rest) {
        return Ok(off);
    }
    Err(FlowError::service(format!(
        "time zone '{t}' is not supported (use UTC, GMT+hh:mm or a fixed-offset abbreviation)"
    )))
}

fn offset_text(offset: i64, colon: bool) -> String {
    let sign = if offset < 0 { '-' } else { '+' };
    let a = offset.abs();
    if colon {
        format!("{sign}{:02}:{:02}", a / 60, a % 60)
    } else {
        format!("{sign}{:02}{:02}", a / 60, a % 60)
    }
}

// ----- patterns --------------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
enum Tok {
    Lit(String),
    Field(char, usize),
}

fn push_lit(out: &mut Vec<Tok>, text: &str) {
    match out.last_mut() {
        Some(Tok::Lit(l)) => l.push_str(text),
        _ => out.push(Tok::Lit(text.to_string())),
    }
}

fn tokens(pattern: &str) -> Result<Vec<Tok>, FlowError> {
    let chars: Vec<char> = pattern.chars().collect();
    let mut out: Vec<Tok> = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c == '\'' {
            if chars.get(i + 1) == Some(&'\'') {
                push_lit(&mut out, "'");
                i += 2;
                continue;
            }
            i += 1;
            let mut lit = String::new();
            loop {
                match chars.get(i) {
                    None => {
                        return Err(FlowError::service(format!(
                            "unterminated quote in pattern '{pattern}'"
                        )))
                    }
                    Some('\'') if chars.get(i + 1) == Some(&'\'') => {
                        lit.push('\'');
                        i += 2;
                    }
                    Some('\'') => {
                        i += 1;
                        break;
                    }
                    Some(ch) => {
                        lit.push(*ch);
                        i += 1;
                    }
                }
            }
            push_lit(&mut out, &lit);
        } else if c.is_ascii_alphabetic() {
            if !"yMLdHhmsSaEDzZX".contains(c) {
                return Err(FlowError::service(format!(
                    "pattern letter '{c}' is not supported in '{pattern}'"
                )));
            }
            let mut n = 1;
            while chars.get(i + n) == Some(&c) {
                n += 1;
            }
            out.push(Tok::Field(if c == 'L' { 'M' } else { c }, n));
            i += n;
        } else {
            push_lit(&mut out, &c.to_string());
            i += 1;
        }
    }
    Ok(out)
}

fn pad(n: i64, width: usize) -> String {
    format!("{n:0width$}")
}

fn weekday(ms: i64, offset: i64) -> usize {
    ((ms + offset * 60_000).div_euclid(MS_DAY) + 4).rem_euclid(7) as usize
}

/// Formats an instant in the zone `offset` minutes east of UTC.
pub fn format(ms: i64, offset: i64, pattern: &str) -> Result<String, FlowError> {
    let f = Fields::from_ms(ms, offset);
    let mut out = String::new();
    for tok in tokens(pattern)? {
        match tok {
            Tok::Lit(l) => out.push_str(&l),
            Tok::Field(c, n) => match c {
                'y' => {
                    if n == 2 {
                        out.push_str(&pad(f.year.rem_euclid(100), 2));
                    } else {
                        out.push_str(&pad(f.year, n));
                    }
                }
                'M' => match n {
                    1 | 2 => out.push_str(&pad(f.month, n)),
                    3 => out.push_str(&MONTHS[(f.month - 1) as usize][..3]),
                    _ => out.push_str(MONTHS[(f.month - 1) as usize]),
                },
                'd' => out.push_str(&pad(f.day, n)),
                'H' => out.push_str(&pad(f.hour, n)),
                'h' => out.push_str(&pad(if f.hour % 12 == 0 { 12 } else { f.hour % 12 }, n)),
                'm' => out.push_str(&pad(f.min, n)),
                's' => out.push_str(&pad(f.sec, n)),
                'S' => out.push_str(&pad(f.ms, n)),
                'a' => out.push_str(if f.hour < 12 { "AM" } else { "PM" }),
                'E' => {
                    let name = DAYS[weekday(ms, offset)];
                    out.push_str(if n >= 4 { name } else { &name[..3] });
                }
                'D' => {
                    let day_of_year =
                        days_from_civil(f.year, f.month, f.day) - days_from_civil(f.year, 1, 1) + 1;
                    out.push_str(&pad(day_of_year, n));
                }
                'z' => {
                    if offset == 0 {
                        out.push_str("UTC");
                    } else {
                        out.push_str(&format!("GMT{}", offset_text(offset, true)));
                    }
                }
                'Z' => out.push_str(&offset_text(offset, false)),
                _ => {
                    // 'X'
                    if offset == 0 {
                        out.push('Z');
                    } else {
                        match n {
                            1 => out.push_str(&offset_text(offset, false)[..3]),
                            2 => out.push_str(&offset_text(offset, false)),
                            _ => out.push_str(&offset_text(offset, true)),
                        }
                    }
                }
            },
        }
    }
    Ok(out)
}

fn is_numeric_field(t: Option<&Tok>) -> bool {
    matches!(t, Some(Tok::Field(c, n)) if "yMdHhmsSD".contains(*c) && (*c != 'M' || *n < 3))
}

/// Parses `text` with a `SimpleDateFormat` pattern. Fields the pattern does not mention default
/// to 1970-01-01 00:00:00.000. A time zone inside the text overrides `default_offset`.
pub fn parse(text: &str, pattern: &str, default_offset: i64) -> Result<i64, FlowError> {
    parse_mode(text, pattern, default_offset, false)
}

/// [`parse`], or with `strict` as `SimpleDateFormat` with `setLenient(false)` and a `ParsePosition`
/// (as `pub.string:isDate` does): blanks before a field are skipped, text after the pattern is
/// ignored, and out-of-range fields (month 13, 30 February, hour 24) are rejected.
fn parse_mode(
    text: &str,
    pattern: &str,
    default_offset: i64,
    strict: bool,
) -> Result<i64, FlowError> {
    let fail = |at: usize| {
        FlowError::service(format!(
            "Failed to parse '{text}' with pattern '{pattern}' (at position {at})"
        ))
    };
    let toks = tokens(pattern)?;
    let chars: Vec<char> = text.chars().collect();
    let mut pos = 0usize;
    let mut f = Fields {
        year: 1970,
        month: 1,
        day: 1,
        hour: 0,
        min: 0,
        sec: 0,
        ms: 0,
    };
    let (mut pm, mut hour12, mut offset, mut doy) =
        (None::<bool>, None::<i64>, None::<i64>, None::<i64>);
    let mut short_year = false;

    for (idx, tok) in toks.iter().enumerate() {
        match tok {
            Tok::Lit(l) => {
                for lc in l.chars() {
                    if chars.get(pos) != Some(&lc) {
                        return Err(fail(pos));
                    }
                    pos += 1;
                }
            }
            Tok::Field(c, n) => {
                if strict {
                    while matches!(chars.get(pos), Some(' ' | '\t')) {
                        pos += 1;
                    }
                }
                let numeric = "yMdHhmsSD".contains(*c) && (*c != 'M' || *n < 3);
                if numeric {
                    let limit = if is_numeric_field(toks.get(idx + 1)) || (*c == 'y' && *n == 2) {
                        *n
                    } else {
                        9
                    };
                    let start = pos;
                    while pos < chars.len() && pos - start < limit && chars[pos].is_ascii_digit() {
                        pos += 1;
                    }
                    if pos == start {
                        return Err(fail(pos));
                    }
                    let v: i64 = chars[start..pos]
                        .iter()
                        .collect::<String>()
                        .parse()
                        .map_err(|_| fail(start))?;
                    match c {
                        'y' => {
                            f.year = v;
                            short_year = *n == 2 && pos - start == 2;
                        }
                        'M' => f.month = v,
                        'd' => f.day = v,
                        'H' => f.hour = v,
                        'h' => hour12 = Some(v),
                        'm' => f.min = v,
                        's' => f.sec = v,
                        'S' => f.ms = v,
                        _ => doy = Some(v),
                    }
                    continue;
                }
                let rest: String = chars[pos..].iter().collect();
                let lower = rest.to_ascii_lowercase();
                match c {
                    'M' | 'E' => {
                        let names: &[&str] = if *c == 'M' { &MONTHS } else { &DAYS };
                        let hit = names.iter().enumerate().find_map(|(i, name)| {
                            let full = name.to_ascii_lowercase();
                            if lower.starts_with(&full) {
                                Some((i, full.len()))
                            } else if lower.starts_with(&full[..3]) {
                                Some((i, 3))
                            } else {
                                None
                            }
                        });
                        let Some((i, len)) = hit else {
                            return Err(fail(pos));
                        };
                        if *c == 'M' {
                            f.month = i as i64 + 1;
                        }
                        pos += len;
                    }
                    'a' => {
                        if lower.starts_with("am") {
                            pm = Some(false);
                        } else if lower.starts_with("pm") {
                            pm = Some(true);
                        } else {
                            return Err(fail(pos));
                        }
                        pos += 2;
                    }
                    _ => {
                        // z, Z, X
                        let (off, len) = parse_zone_text(&rest).ok_or_else(|| fail(pos))?;
                        offset = Some(off);
                        pos += len;
                    }
                }
            }
        }
    }
    if !strict && pos != chars.len() {
        return Err(fail(pos));
    }
    if strict {
        let hour_ok = (0..=23).contains(&f.hour) && hour12.is_none_or(|h| (0..=12).contains(&h));
        let date_ok = doy.is_some_and(|d| (1..=366).contains(&d))
            || ((1..=12).contains(&f.month)
                && (1..=days_in_month(f.year, f.month)).contains(&f.day));
        if !(hour_ok
            && date_ok
            && (0..60).contains(&f.min)
            && (0..60).contains(&f.sec)
            && (0..1000).contains(&f.ms))
        {
            return Err(fail(pos));
        }
    }
    if short_year {
        let now_year = Fields::from_ms(host::now_millis(), 0).year;
        let mut y = now_year / 100 * 100 + f.year;
        if y > now_year + 20 {
            y -= 100;
        } else if y <= now_year - 80 {
            y += 100;
        }
        f.year = y;
    }
    if let Some(h) = hour12 {
        f.hour = h % 12 + if pm == Some(true) { 12 } else { 0 };
    } else if pm == Some(true) && f.hour < 12 {
        f.hour += 12;
    }
    if let Some(d) = doy {
        f.month = 1;
        f.day = d;
    }
    f.to_ms(offset.unwrap_or(default_offset))
}

/// `pub.string:isDate`: whether the start of `text` can be parsed with `pattern`, strictly (see
/// [`parse_mode`]). Empty text is `false`; a missing or invalid pattern is an error.
pub fn is_date(text: &str, pattern: &str) -> Result<bool, FlowError> {
    if pattern.trim().is_empty() {
        return Err(FlowError::service("pattern is required"));
    }
    tokens(pattern)?;
    Ok(!text.is_empty() && parse_mode(text, pattern, 0, true).is_ok())
}

/// A zone inside date text: `Z`, `+hh:mm`, `+hhmm`, `UTC`, `GMT+hh:mm` or an abbreviation.
/// Returns the offset in minutes and the number of characters used.
fn parse_zone_text(rest: &str) -> Option<(i64, usize)> {
    let chars: Vec<char> = rest.chars().collect();
    let signed_end = |from: usize| -> usize {
        let mut j = from;
        if matches!(chars.get(j), Some('+' | '-')) {
            j += 1;
            while j < chars.len() && (chars[j].is_ascii_digit() || chars[j] == ':') {
                j += 1;
            }
        }
        j
    };
    if chars.first() == Some(&'Z') && !chars.get(1).is_some_and(|c| c.is_ascii_alphabetic()) {
        return Some((0, 1));
    }
    if matches!(chars.first(), Some('+' | '-')) {
        let end = signed_end(0);
        let text: String = chars[..end].iter().collect();
        return parse_offset(&text).map(|o| (o, end));
    }
    let mut j = 0;
    while j < chars.len() && chars[j].is_ascii_alphabetic() {
        j += 1;
    }
    let name: String = chars[..j].iter().collect::<String>().to_ascii_uppercase();
    if name == "GMT" || name == "UTC" {
        let end = signed_end(j);
        if end > j {
            let text: String = chars[j..end].iter().collect();
            return parse_offset(&text).map(|o| (o, end));
        }
        return Some((0, j));
    }
    ABBREVIATIONS
        .iter()
        .find(|(n, _)| *n == name)
        .map(|(_, o)| (*o, j))
}

// ----- Date values -----------------------------------------------------------------------------

fn date_string(ms: i64) -> String {
    format(ms, 0, INSTANT).unwrap_or_default()
}

/// Reads a `java.util.Date` from the pipeline: an instant string or epoch milliseconds.
fn date_value(v: &Value) -> Result<i64, FlowError> {
    match v {
        Value::Number(n) => n
            .as_i64()
            .ok_or_else(|| FlowError::service("date is not a valid instant")),
        other => parse(&to_text(other), INSTANT, 0),
    }
}

// ----- services --------------------------------------------------------------------------------

fn required(p: &Value, name: &str) -> Result<String, FlowError> {
    let v = s(p, name);
    if v.trim().is_empty() {
        Err(FlowError::service(format!("{name} is required")))
    } else {
        Ok(v)
    }
}

/// A year/month/day/... input; `None` when it is missing or not a number.
fn part(p: &Value, name: &str) -> Option<i64> {
    s(p, name).trim().parse::<i64>().ok()
}

fn zone(p: &Value) -> Result<i64, FlowError> {
    parse_tz(&s(p, "timezone"))
}

fn parse_with(p: &Value, text_key: &str, pattern_key: &str) -> Result<i64, FlowError> {
    parse(&required(p, text_key)?, &required(p, pattern_key)?, 0)
}

fn build(p: &mut Value, with_time: bool) -> Res {
    let pattern = s(p, "pattern");
    if pattern.trim().is_empty() {
        return set(p, "value", Value::Null);
    }
    let offset = zone(p)?;
    let now = Fields::from_ms(host::now_millis(), offset);
    let time = |name: &str| {
        if with_time {
            part(p, name).unwrap_or(0)
        } else {
            0
        }
    };
    let f = Fields {
        year: part(p, "year")
            .map(|y| if (0..100).contains(&y) { 2000 + y } else { y })
            .unwrap_or(now.year),
        month: part(p, "month").unwrap_or(now.month),
        day: part(p, "dayofmonth").unwrap_or(now.day),
        hour: time("hour"),
        min: time("minute"),
        sec: time("second"),
        ms: time("millis"),
    };
    let text = format(f.to_ms(offset)?, offset, &pattern)?;
    out(p, "value", text)
}

fn increment(p: &mut Value) -> Res {
    let start_pattern = required(p, "startDatePattern")?;
    let offset = zone(p)?;
    let start = parse(&required(p, "startDate")?, &start_pattern, offset)?;
    let end_pattern = match s(p, "endDatePattern").trim() {
        "" => start_pattern,
        other => other.to_string(),
    };
    let scaled = |name: &str, unit: i64| -> Result<i64, FlowError> {
        int_or(p, name, 0)?
            .checked_mul(unit)
            .ok_or_else(out_of_range)
    };
    let months = scaled("addYears", 12)?
        .checked_add(int_or(p, "addMonths", 0)?)
        .ok_or_else(out_of_range)?;
    let f = Fields::from_ms(start, offset).add_months(months)?;
    let mut delta = 0i64;
    for (name, unit) in [
        ("addDays", MS_DAY),
        ("addHours", 3_600_000),
        ("addMinutes", 60_000),
        ("addSeconds", 1000),
        ("addMilliSeconds", 1),
    ] {
        delta = delta
            .checked_add(scaled(name, unit)?)
            .ok_or_else(out_of_range)?;
    }
    let when = f
        .to_ms(offset)?
        .checked_add(delta)
        .ok_or_else(out_of_range)?;
    let text = format(when, offset, &end_pattern)?;
    out(p, "endDate", text)
}

/// Weekdays in `[from, to)`, counting whole UTC days. Whole weeks are counted by arithmetic, so
/// the time does not depend on how far apart the dates are.
fn working_days(from: i64, to: i64) -> i64 {
    let (a, b) = (from.div_euclid(MS_DAY), to.div_euclid(MS_DAY));
    let weeks = (b - a).max(0) / 7;
    let is_weekday = |d: i64| (d + 4).rem_euclid(7) % 6 != 0;
    weeks * 5 + (a + weeks * 7..b).filter(|d| is_weekday(*d)).count() as i64
}

/// Runs a `pub.date:*` service.
pub fn call(name: &str, p: &mut Value) -> Res {
    match name {
        "pub.date:getCurrentDate" => out(p, "date", date_string(host::now_millis())),
        "pub.date:currentNanoTime" => set(p, "nanoTime", Value::from(host::nano_time())),
        "pub.date:elapsedNanoTime" => {
            let text = s(p, "nanoTime");
            let start: i64 = text.trim().parse().map_err(|_| {
                FlowError::service(format!("nanoTime is not a valid long: '{text}'"))
            })?;
            let elapsed = host::nano_time().wrapping_sub(start);
            set(p, "elapsedNanoTime", Value::from(elapsed))?;
            out(p, "elapsedNanoTimeStr", elapsed.to_string())
        }
        "pub.date:getCurrentDateString" => {
            let v = format(host::now_millis(), zone(p)?, &required(p, "pattern")?)?;
            out(p, "value", v)
        }
        "pub.date:formatDate" => {
            let ms = match p.get("date").filter(|v| !v.is_null()) {
                Some(v) => date_value(v)?,
                None => host::now_millis(),
            };
            let v = format(ms, zone(p)?, &required(p, "pattern")?)?;
            out(p, "value", v)
        }
        "pub.date:stringToDate" => {
            let ms = parse(
                &required(p, "inString")?,
                &required(p, "pattern")?,
                zone(p)?,
            )?;
            out(p, "date", date_string(ms))
        }
        "pub.date:dateBuild" => build(p, false),
        "pub.date:dateTimeBuild" => build(p, true),
        "pub.date:dateTimeFormat" => {
            let ms = parse(
                &required(p, "inString")?,
                &required(p, "currentPattern")?,
                0,
            )?;
            let v = format(ms, 0, &required(p, "newPattern")?)?;
            out(p, "value", v)
        }
        "pub.date:incrementDate" => increment(p),
        "pub.date:calculateDateDifference" => {
            let start = parse_with(p, "startDate", "startDatePattern")?;
            let diff = parse_with(p, "endDate", "endDatePattern")?
                .checked_sub(start)
                .ok_or_else(out_of_range)?;
            out(p, "dateDifferenceSeconds", (diff / 1000).to_string())?;
            out(p, "dateDifferenceMinutes", (diff / 60_000).to_string())?;
            out(p, "dateDifferenceHours", (diff / 3_600_000).to_string())?;
            out(p, "dateDifferenceDays", (diff / MS_DAY).to_string())
        }
        "pub.date:compareDates" => {
            let a = parse_with(p, "startDate", "startDatePattern")?;
            let b = parse_with(p, "endDate", "endDatePattern")?;
            out(p, "result", (a.cmp(&b) as i32).to_string())
        }
        "pub.date:getWorkingDays" => {
            let a = parse_with(p, "startDate", "startDatePattern")?;
            let b = parse_with(p, "endDate", "endDatePattern")?;
            let n = if a <= b {
                working_days(a, b)
            } else {
                -working_days(b, a)
            };
            out(p, "workingDays", n.to_string())
        }
        other => Err(FlowError::service(format!("{other} has no implementation"))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn run(name: &str, mut pipe: Value) -> Result<Value, FlowError> {
        call(name, &mut pipe)?;
        Ok(pipe)
    }

    #[test]
    fn calendar_round_trip() {
        for ms in [
            0i64,
            951_782_400_000,
            1_705_314_600_123,
            -86_400_000,
            4_102_444_800_000,
        ] {
            let f = Fields::from_ms(ms, 0);
            assert_eq!(f.to_ms(0).unwrap(), ms);
        }
        assert_eq!(Fields::from_ms(0, 0).year, 1970);
        assert_eq!(weekday(0, 0), 4, "1970-01-01 was a Thursday");
    }
    #[test]
    fn huge_values_are_errors_not_overflows() {
        // Found by tests/fuzz.rs: these used to overflow i64 (a panic in debug, garbage in release).
        assert!(run(
            "pub.date:dateBuild",
            json!({"pattern": "yyyy", "year": "9223372036854775807", "month": "1", "dayofmonth": "1"})
        )
        .is_err());
        assert!(run(
            "pub.date:dateBuild",
            json!({"pattern": "yyyy", "year": "2024", "month": "-9223372036854775808", "dayofmonth": "1"})
        )
        .is_err());
        let mut base = json!({"startDate": "2024-01-01", "startDatePattern": "yyyy-MM-dd"});
        base["addDays"] = json!("-9223372036854775808");
        assert!(run("pub.date:incrementDate", base).is_err());
        let mut base = json!({"startDate": "2024-01-01", "startDatePattern": "yyyy-MM-dd"});
        base["addYears"] = json!("99999999999");
        assert!(run("pub.date:incrementDate", base).is_err());
    }

    #[test]
    fn working_days_by_arithmetic_matches_counting_days() {
        for from in [-10i64, -1, 0, 3, 6, 7, 100, 12_345] {
            for len in [0i64, 1, 2, 5, 6, 7, 8, 13, 14, 15, 100, 1001] {
                let (a, b) = (from * MS_DAY, (from + len) * MS_DAY);
                let counted = (from..from + len)
                    .filter(|d| (d + 4).rem_euclid(7) % 6 != 0)
                    .count() as i64;
                assert_eq!(working_days(a, b), counted, "from {from} len {len}");
            }
        }
        // The widest range must be instant, not a loop over billions of days.
        let _ = working_days(i64::MIN / 2, i64::MAX / 2);
    }

    #[test]
    fn formats_with_simple_date_format_letters() {
        let ms = parse("2024-03-05 14:07:09.045", "yyyy-MM-dd HH:mm:ss.SSS", 0).unwrap();
        assert_eq!(format(ms, 0, "yyyyMMdd").unwrap(), "20240305");
        assert_eq!(
            format(ms, 0, "EEE, d MMM yy h:mm a").unwrap(),
            "Tue, 5 Mar 24 2:07 PM"
        );
        assert_eq!(
            format(ms, 0, "EEEE d MMMM yyyy").unwrap(),
            "Tuesday 5 March 2024"
        );
        assert_eq!(
            format(ms, 0, "yyyy-MM-dd'T'HH:mm:ss.SSSXXX").unwrap(),
            "2024-03-05T14:07:09.045Z"
        );
        assert_eq!(
            format(ms, 90, "HH:mm Z z").unwrap(),
            "15:37 +0130 GMT+01:30"
        );
        assert_eq!(format(ms, 0, "D").unwrap(), "65");
        assert_eq!(
            format(ms, 0, "'at' HH 'o''clock'").unwrap(),
            "at 14 o'clock"
        );
    }

    #[test]
    fn parses_names_zones_and_twelve_hour_times() {
        let a = parse("Tuesday 5 March 2024 2:07 PM", "EEEE d MMMM yyyy h:mm a", 0).unwrap();
        assert_eq!(
            format(a, 0, "yyyy-MM-dd HH:mm").unwrap(),
            "2024-03-05 14:07"
        );
        let b = parse("2024-03-05T14:07:09+02:00", "yyyy-MM-dd'T'HH:mm:ssXXX", 0).unwrap();
        assert_eq!(format(b, 0, "HH:mm").unwrap(), "12:07");
        let c = parse("20240305", "yyyyMMdd", 60).unwrap();
        assert_eq!(format(c, 60, "yyyy-MM-dd HH").unwrap(), "2024-03-05 00");
        assert!(parse("2024/03/05", "yyyy-MM-dd", 0).is_err());
        assert!(parse("2024-03-05 junk", "yyyy-MM-dd", 0).is_err());
    }

    #[test]
    fn time_zones() {
        assert_eq!(parse_tz("").unwrap(), 0);
        assert_eq!(parse_tz("UTC").unwrap(), 0);
        assert_eq!(parse_tz("GMT+9:30").unwrap(), 570);
        assert_eq!(parse_tz("GMT-03:00").unwrap(), -180);
        assert_eq!(parse_tz("EST").unwrap(), -300);
        assert!(parse_tz("America/New_York").is_err());
    }

    #[test]
    fn increment_clamps_the_day_and_rolls_over() {
        let r = run(
            "pub.date:incrementDate",
            json!({"startDate": "20240131", "startDatePattern": "yyyyMMdd", "addMonths": "1", "addDays": "1"}),
        )
        .unwrap();
        assert_eq!(r["endDate"], "20240301");
        let r = run(
            "pub.date:incrementDate",
            json!({"startDate": "2024-12-31 23:00", "startDatePattern": "yyyy-MM-dd HH:mm",
                   "endDatePattern": "yyyy-MM-dd HH:mm", "addHours": "2", "addYears": "-1"}),
        )
        .unwrap();
        assert_eq!(r["endDate"], "2024-01-01 01:00");
    }

    #[test]
    fn differences_comparisons_and_working_days() {
        let base = json!({"startDate": "20240105", "endDate": "20240115",
                          "startDatePattern": "yyyyMMdd", "endDatePattern": "yyyyMMdd"});
        let r = run("pub.date:calculateDateDifference", base.clone()).unwrap();
        assert_eq!(r["dateDifferenceDays"], "10");
        assert_eq!(r["dateDifferenceHours"], "240");
        assert_eq!(
            run("pub.date:compareDates", base.clone()).unwrap()["result"],
            "-1"
        );
        // Fri 5 .. Mon 15 (exclusive): 5, 8, 9, 10, 11, 12 are weekdays.
        assert_eq!(
            run("pub.date:getWorkingDays", base).unwrap()["workingDays"],
            "6"
        );
    }

    #[test]
    fn builds_and_reformats() {
        let r = run(
            "pub.date:dateTimeBuild",
            json!({"pattern": "yyyy-MM-dd HH:mm:ss", "year": "2024", "month": "2", "dayofmonth": "29",
                   "hour": "13", "minute": "5", "second": "7"}),
        )
        .unwrap();
        assert_eq!(r["value"], "2024-02-29 13:05:07");
        let r = run(
            "pub.date:dateTimeFormat",
            json!({"inString": "29/02/2024", "currentPattern": "dd/MM/yyyy", "newPattern": "MMM d, yyyy"}),
        )
        .unwrap();
        assert_eq!(r["value"], "Feb 29, 2024");
        assert!(run("pub.date:dateBuild", json!({})).unwrap()["value"].is_null());
    }

    #[test]
    fn date_objects_carry_through_string_to_date_and_format_date() {
        let r = run(
            "pub.date:stringToDate",
            json!({"inString": "2024-03-05", "pattern": "yyyy-MM-dd"}),
        )
        .unwrap();
        assert_eq!(r["date"], "2024-03-05T00:00:00.000Z");
        let r = run(
            "pub.date:formatDate",
            json!({"date": r["date"], "pattern": "dd.MM.yyyy HH", "timezone": "GMT+2"}),
        )
        .unwrap();
        assert_eq!(r["value"], "05.03.2024 02");
    }

    #[test]
    fn clock_services_produce_something() {
        let r = run("pub.date:getCurrentDateString", json!({"pattern": "yyyy"})).unwrap();
        assert!(r["value"].as_str().unwrap().parse::<i64>().unwrap() >= 2024);
        assert!(run("pub.date:getCurrentDate", json!({})).unwrap()["date"]
            .as_str()
            .unwrap()
            .ends_with('Z'));
    }

    #[test]
    fn nano_time_services() {
        let start = run("pub.date:currentNanoTime", json!({})).unwrap();
        assert!(start["nanoTime"].is_i64());
        let r = run(
            "pub.date:elapsedNanoTime",
            json!({"nanoTime": start["nanoTime"]}),
        )
        .unwrap();
        let elapsed = r["elapsedNanoTime"].as_i64().unwrap();
        assert!(elapsed >= 0);
        assert_eq!(r["elapsedNanoTimeStr"], elapsed.to_string());
        // The input may also arrive as text.
        let text = start["nanoTime"].to_string();
        assert!(run("pub.date:elapsedNanoTime", json!({"nanoTime": text})).is_ok());
        assert!(run("pub.date:elapsedNanoTime", json!({})).is_err());
        assert!(run("pub.date:elapsedNanoTime", json!({"nanoTime": "x"})).is_err());
    }
}
