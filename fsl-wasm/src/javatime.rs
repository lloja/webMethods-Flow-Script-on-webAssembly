//! `pub.datetime:build` and `pub.datetime:increment`.
//!
//! These two services use `java.time.format.DateTimeFormatter` patterns (unlike `pub.date:*`, which
//! uses `SimpleDateFormat`) and mimic Integration Server 11.1 on JDK 17: pattern compilation,
//! strict parsing with the SMART resolver, and the `java.time` error messages.
//!
//! There is no time zone database and no locale data beyond English, so a few things are refused
//! with a clear error instead of being approximated:
//!
//! * time zones other than `Z`, `+hh[:mm[:ss]]` offsets and the `UTC`/`GMT`/`UT` prefix forms
//!   (region ids such as `Europe/Paris`), and `useSystemTimeZone` without a `timeZone`;
//! * locales other than `en`, `en_US`, `en_GB`, `en_AU` when the pattern prints or parses a name
//!   (`MMM`, `MMMM`, `E`, `a`, `G`);
//! * the pattern letters `p Q q Y w W e c F B g v A n N`, optional sections (`[`...`]`) and `zzzz`;
//! * parsing a time zone or offset (`X x Z O V z` in `startDatePattern`) and parsing narrow names;
//! * integers written with non-ASCII digits.
//!
//! The catalog names two inputs `timezone` and `dayOfMonth`; the server reads `timeZone` and
//! `dayofmonth`, and so does this module.

use std::fmt::Display;

use serde_json::Value;

use crate::datetime::{civil_from_days, days_from_civil, days_in_month};
use crate::error::FlowError;
use crate::host;
use crate::services::{check_generated_size, flag, out, Res};
use crate::value::to_text;

type R<T> = Result<T, FlowError>;

const DTE: &str = "java.time.DateTimeException";
const DTPE: &str = "java.time.format.DateTimeParseException";
const IAE: &str = "java.lang.IllegalArgumentException";
const NFE: &str = "java.lang.NumberFormatException";
const NPE: &str = "java.lang.NullPointerException";
const UTTE: &str = "java.time.temporal.UnsupportedTemporalTypeException";

fn err<T>(class: &str, msg: impl Display) -> R<T> {
    Err(FlowError::service(format!("{class}: {msg}")))
}

fn dte(msg: impl Display) -> FlowError {
    FlowError::service(format!("{DTE}: {msg}"))
}

fn refusal(what: impl Display) -> FlowError {
    FlowError::service(format!(
        "pub.datetime: {what} is not supported by this runtime"
    ))
}

fn refuse<T>(what: impl Display) -> R<T> {
    Err(refusal(what))
}

// ----- fields ----------------------------------------------------------------------------------

/// The `ChronoField`s this module knows.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum F {
    Era,
    YearOfEra,
    Year,
    Month,
    Day,
    DayOfYear,
    DayOfWeek,
    HourOfDay,
    ClockHourOfDay,
    HourOfAmPm,
    ClockHourOfAmPm,
    AmPm,
    Minute,
    Second,
    Nano,
    Offset,
}

const NFIELDS: usize = 16;
const TIME_BASED: [F; 8] = [
    F::HourOfDay,
    F::ClockHourOfDay,
    F::HourOfAmPm,
    F::ClockHourOfAmPm,
    F::AmPm,
    F::Minute,
    F::Second,
    F::Nano,
];
const ALL: [F; NFIELDS] = [
    F::Era,
    F::YearOfEra,
    F::Year,
    F::Month,
    F::Day,
    F::DayOfYear,
    F::DayOfWeek,
    F::HourOfDay,
    F::ClockHourOfDay,
    F::HourOfAmPm,
    F::ClockHourOfAmPm,
    F::AmPm,
    F::Minute,
    F::Second,
    F::Nano,
    F::Offset,
];

impl F {
    /// `ChronoField.toString()`.
    fn name(self) -> &'static str {
        match self {
            F::Era => "Era",
            F::YearOfEra => "YearOfEra",
            F::Year => "Year",
            F::Month => "MonthOfYear",
            F::Day => "DayOfMonth",
            F::DayOfYear => "DayOfYear",
            F::DayOfWeek => "DayOfWeek",
            F::HourOfDay => "HourOfDay",
            F::ClockHourOfDay => "ClockHourOfDay",
            F::HourOfAmPm => "HourOfAmPm",
            F::ClockHourOfAmPm => "ClockHourOfAmPm",
            F::AmPm => "AmPmOfDay",
            F::Minute => "MinuteOfHour",
            F::Second => "SecondOfMinute",
            F::Nano => "NanoOfSecond",
            F::Offset => "OffsetSeconds",
        }
    }

    /// The valid range and its text in `ValueRange.toString()`.
    fn range(self) -> (i64, i64, &'static str) {
        match self {
            F::Era => (0, 1, "0 - 1"),
            F::YearOfEra => (1, 1_000_000_000, "1 - 999999999/1000000000"),
            F::Year => (-999_999_999, 999_999_999, "-999999999 - 999999999"),
            F::Month => (1, 12, "1 - 12"),
            F::Day => (1, 31, "1 - 28/31"),
            F::DayOfYear => (1, 366, "1 - 365/366"),
            F::DayOfWeek => (1, 7, "1 - 7"),
            F::HourOfDay => (0, 23, "0 - 23"),
            F::ClockHourOfDay => (1, 24, "1 - 24"),
            F::HourOfAmPm => (0, 11, "0 - 11"),
            F::ClockHourOfAmPm => (1, 12, "1 - 12"),
            F::AmPm => (0, 1, "0 - 1"),
            F::Minute => (0, 59, "0 - 59"),
            F::Second => (0, 59, "0 - 59"),
            F::Nano => (0, 999_999_999, "0 - 999999999"),
            F::Offset => (-64_800, 64_800, "-64800 - 64800"),
        }
    }
}

fn invalid_value(name: &str, range: &str, v: i64) -> String {
    format!("Invalid value for {name} (valid values {range}): {v}")
}

/// `ChronoField.checkValidValue`; the error is the `DateTimeException` message.
fn check(f: F, v: i64) -> Result<i64, String> {
    let (lo, hi, text) = f.range();
    if v < lo || v > hi {
        Err(invalid_value(f.name(), text, v))
    } else {
        Ok(v)
    }
}

// ----- calendar values -------------------------------------------------------------------------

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
    "Monday",
    "Tuesday",
    "Wednesday",
    "Thursday",
    "Friday",
    "Saturday",
    "Sunday",
];
const NS_DAY: i64 = 86_400_000_000_000;
const MIN_EPOCH_DAY: i64 = -365_243_219_162;
const MAX_EPOCH_DAY: i64 = 365_241_780_471;

fn is_leap(y: i64) -> bool {
    (y % 4 == 0 && y % 100 != 0) || y % 400 == 0
}

/// A `LocalDate`.
#[derive(Clone, Copy, PartialEq, Debug)]
struct Date {
    y: i64,
    m: i64,
    d: i64,
}

impl Date {
    /// `LocalDate.of`.
    fn of(y: i64, m: i64, d: i64) -> Result<Date, String> {
        check(F::Year, y)?;
        check(F::Month, m)?;
        check(F::Day, d)?;
        if d > 28 && d > days_in_month(y, m) {
            return Err(if d == 29 {
                format!("Invalid date 'February 29' as '{y}' is not a leap year")
            } else {
                format!(
                    "Invalid date '{} {d}'",
                    MONTHS[(m - 1) as usize].to_uppercase()
                )
            });
        }
        Ok(Date { y, m, d })
    }

    /// `LocalDate.ofYearDay`.
    fn of_year_day(y: i64, doy: i64) -> Result<Date, String> {
        check(F::Year, y)?;
        check(F::DayOfYear, doy)?;
        if doy == 366 && !is_leap(y) {
            return Err(format!(
                "Invalid date 'DayOfYear 366' as '{y}' is not a leap year"
            ));
        }
        Date::of_epoch_day(days_from_civil(y, 1, 1) + doy - 1)
    }

    fn epoch_day(self) -> i64 {
        days_from_civil(self.y, self.m, self.d)
    }

    fn of_epoch_day(e: i64) -> Result<Date, String> {
        if !(MIN_EPOCH_DAY..=MAX_EPOCH_DAY).contains(&e) {
            return Err(invalid_value(
                "EpochDay",
                &format!("{MIN_EPOCH_DAY} - {MAX_EPOCH_DAY}"),
                e,
            ));
        }
        let (y, m, d) = civil_from_days(e);
        Ok(Date { y, m, d })
    }

    fn plus_days(self, n: i64) -> Result<Date, String> {
        if n == 0 {
            return Ok(self);
        }
        Date::of_epoch_day(self.epoch_day().saturating_add(n))
    }

    /// `LocalDate.plusMonths`: the day is cut back to the end of a shorter month.
    fn plus_months(self, n: i64) -> Result<Date, String> {
        if n == 0 {
            return Ok(self);
        }
        let total = self.y * 12 + (self.m - 1) + n;
        let y = check(F::Year, total.div_euclid(12))?;
        let m = total.rem_euclid(12) + 1;
        Ok(Date {
            y,
            m,
            d: self.d.min(days_in_month(y, m)),
        })
    }

    fn plus_years(self, n: i64) -> Result<Date, String> {
        if n == 0 {
            return Ok(self);
        }
        let y = check(F::Year, self.y + n)?;
        Ok(Date {
            y,
            m: self.m,
            d: self.d.min(days_in_month(y, self.m)),
        })
    }

    fn day_of_year(self) -> i64 {
        self.epoch_day() - days_from_civil(self.y, 1, 1) + 1
    }

    /// ISO day of week, Monday = 1.
    fn day_of_week(self) -> i64 {
        (self.epoch_day() + 3).rem_euclid(7) + 1
    }

    /// `LocalDate.toString`.
    fn display(self) -> String {
        let y = self.y;
        let year = if y.abs() < 1000 {
            if y < 0 {
                format!("-{:04}", -y)
            } else {
                format!("{y:04}")
            }
        } else if y > 9999 {
            format!("+{y}")
        } else {
            y.to_string()
        };
        format!("{year}-{:02}-{:02}", self.m, self.d)
    }
}

/// A `LocalTime`, as nanoseconds of the day.
#[derive(Clone, Copy, PartialEq, Debug)]
struct Time {
    nod: i64,
}

impl Time {
    /// `LocalTime.of(hour, minute, second, nano)`.
    fn of(h: i64, m: i64, s: i64, n: i64) -> Result<Time, String> {
        check(F::HourOfDay, h)?;
        check(F::Minute, m)?;
        check(F::Second, s)?;
        check(F::Nano, n)?;
        Ok(Time {
            nod: ((h * 60 + m) * 60 + s) * 1_000_000_000 + n,
        })
    }

    fn hour(self) -> i64 {
        self.nod / 3_600_000_000_000
    }

    fn minute(self) -> i64 {
        self.nod / 60_000_000_000 % 60
    }

    fn second(self) -> i64 {
        self.nod / 1_000_000_000 % 60
    }

    fn nano(self) -> i64 {
        self.nod % 1_000_000_000
    }

    /// `LocalTime.toString`.
    fn display(self) -> String {
        let mut t = format!("{:02}:{:02}", self.hour(), self.minute());
        let (s, n) = (self.second(), self.nano());
        if s > 0 || n > 0 {
            t.push_str(&format!(":{s:02}"));
            if n > 0 {
                if n % 1_000_000 == 0 {
                    t.push_str(&format!(".{:03}", n / 1_000_000));
                } else if n % 1000 == 0 {
                    t.push_str(&format!(".{:06}", n / 1000));
                } else {
                    t.push_str(&format!(".{n:09}"));
                }
            }
        }
        t
    }
}

/// A time zone: its id and its fixed offset in seconds.
#[derive(Clone, Debug)]
struct Zone {
    id: String,
    offset: i64,
}

/// What a formatter prints or an increment works on: a `LocalDate`, `LocalTime`, `LocalDateTime`
/// or `ZonedDateTime`. A time-only value with a zone has the zone for `z`/`VV` but no offset.
#[derive(Clone, Debug)]
struct Temporal {
    date: Option<Date>,
    time: Option<Time>,
    zone: Option<Zone>,
    zoned: bool,
}

impl Temporal {
    fn display(&self) -> String {
        match (self.date, self.time) {
            (Some(d), Some(t)) => format!("{}T{}", d.display(), t.display()),
            (Some(d), None) => d.display(),
            (None, Some(t)) => t.display(),
            (None, None) => String::new(),
        }
    }

    fn unsupported_field<T>(f: F) -> R<T> {
        err(UTTE, format!("Unsupported field: {}", f.name()))
    }

    /// `getLong(field)`.
    fn get(&self, f: F) -> R<i64> {
        match f {
            F::Era | F::YearOfEra | F::Year | F::Month | F::Day | F::DayOfYear | F::DayOfWeek => {
                let Some(d) = self.date else {
                    return Self::unsupported_field(f);
                };
                Ok(match f {
                    F::Era => i64::from(d.y >= 1),
                    F::YearOfEra => {
                        if d.y >= 1 {
                            d.y
                        } else {
                            1 - d.y
                        }
                    }
                    F::Year => d.y,
                    F::Month => d.m,
                    F::Day => d.d,
                    F::DayOfYear => d.day_of_year(),
                    _ => d.day_of_week(),
                })
            }
            F::Offset => match (&self.zone, self.zoned) {
                (Some(z), true) => Ok(z.offset),
                _ => Self::unsupported_field(f),
            },
            _ => {
                let Some(t) = self.time else {
                    return Self::unsupported_field(f);
                };
                let h = t.hour();
                Ok(match f {
                    F::HourOfDay => h,
                    F::ClockHourOfDay => {
                        if h == 0 {
                            24
                        } else {
                            h
                        }
                    }
                    F::HourOfAmPm => h % 12,
                    F::ClockHourOfAmPm => {
                        if h % 12 == 0 {
                            12
                        } else {
                            h % 12
                        }
                    }
                    F::AmPm => h / 12,
                    F::Minute => t.minute(),
                    F::Second => t.second(),
                    _ => t.nano(),
                })
            }
        }
    }

    /// Attaches `zone` the way the server does: a date-time keeps its local fields, a date moves
    /// to midnight, a time keeps only the zone name.
    fn with_zone(mut self, zone: Zone) -> Temporal {
        match (self.date, self.time) {
            (Some(_), Some(_)) => self.zoned = true,
            (Some(_), None) => {
                self.time = Some(Time { nod: 0 });
                self.zoned = true;
            }
            _ => {}
        }
        self.zone = Some(zone);
        self
    }

    fn unsupported_unit<T>(unit: &str) -> R<T> {
        err(UTTE, format!("Unsupported unit: {unit}"))
    }

    fn plus_date(
        &mut self,
        unit: &str,
        n: i64,
        f: impl FnOnce(Date, i64) -> Result<Date, String>,
    ) -> R<()> {
        let Some(d) = self.date else {
            return Self::unsupported_unit(unit);
        };
        self.date = Some(f(d, n).map_err(dte)?);
        Ok(())
    }

    /// Adds `delta` nanoseconds to the time (and carries whole days into the date).
    fn plus_time(&mut self, unit: &str, delta: i128) -> R<()> {
        let Some(t) = self.time else {
            return Self::unsupported_unit(unit);
        };
        let total = i128::from(t.nod) + delta;
        let carry = total.div_euclid(i128::from(NS_DAY));
        self.time = Some(Time {
            nod: total.rem_euclid(i128::from(NS_DAY)) as i64,
        });
        if let Some(d) = self.date {
            self.date = Some(d.plus_days(carry as i64).map_err(dte)?);
        }
        Ok(())
    }

    /// `temporal.plus(Period.of(years, months, days))`.
    fn plus_period(&mut self, years: i64, months: i64, days: i64) -> R<()> {
        if months == 0 {
            if years != 0 {
                self.plus_date("Years", years, Date::plus_years)?;
            }
        } else {
            let total = years * 12 + months;
            if total != 0 {
                self.plus_date("Months", total, Date::plus_months)?;
            }
        }
        if days != 0 {
            self.plus_date("Days", days, Date::plus_days)?;
        }
        Ok(())
    }

    /// `temporal.plus(duration)` for the given hours, minutes, seconds and milliseconds.
    fn plus_duration(&mut self, h: i64, m: i64, s: i64, ms: i64) -> R<()> {
        let seconds = i128::from(h) * 3600
            + i128::from(m) * 60
            + i128::from(s)
            + i128::from(ms.div_euclid(1000));
        let nanos = i128::from(ms.rem_euclid(1000)) * 1_000_000;
        if seconds != 0 {
            self.plus_time("Seconds", seconds * 1_000_000_000)?;
        }
        if nanos != 0 {
            self.plus_time("Nanos", nanos)?;
        }
        Ok(())
    }
}

// ----- time zones ------------------------------------------------------------------------------

fn is_digit_unit(u: u16) -> bool {
    (u16::from(b'0')..=u16::from(b'9')).contains(&u)
}

/// `ZoneOffset.getId()` for an offset in seconds.
fn offset_id(secs: i64) -> String {
    if secs == 0 {
        return "Z".into();
    }
    let a = secs.abs();
    let mut id = format!(
        "{}{:02}:{:02}",
        if secs < 0 { '-' } else { '+' },
        a / 3600,
        a / 60 % 60
    );
    if a % 60 != 0 {
        id.push_str(&format!(":{:02}", a % 60));
    }
    id
}

/// `ZoneOffset.of(String)`: `Z`, `+h`, `+hh`, `+hhmm`, `+hh:mm`, `+hhmmss`, `+hh:mm:ss`.
fn zone_offset(id: &str) -> R<i64> {
    if id == "Z" {
        return Ok(0);
    }
    let mut u: Vec<u16> = id.encode_utf16().collect();
    if u.len() == 2 {
        u.insert(1, u16::from(b'0'));
    }
    let shown = String::from_utf16_lossy(&u);
    let num = |pos: usize, colon: bool| -> R<i64> {
        if colon && u[pos - 1] != u16::from(b':') {
            return err(
                DTE,
                format!("Invalid ID for ZoneOffset, colon not found when expected: {shown}"),
            );
        }
        let (a, b) = (u[pos], u[pos + 1]);
        if !is_digit_unit(a) || !is_digit_unit(b) {
            return err(
                DTE,
                format!("Invalid ID for ZoneOffset, non numeric characters found: {shown}"),
            );
        }
        Ok(i64::from(a - 48) * 10 + i64::from(b - 48))
    };
    let (h, m, s) = match u.len() {
        3 => (num(1, false)?, 0, 0),
        5 => (num(1, false)?, num(3, false)?, 0),
        6 => (num(1, false)?, num(4, true)?, 0),
        7 => (num(1, false)?, num(3, false)?, num(5, false)?),
        9 => (num(1, false)?, num(4, true)?, num(7, true)?),
        _ => {
            return err(
                DTE,
                format!("Invalid ID for ZoneOffset, invalid format: {shown}"),
            )
        }
    };
    let sign = match u[0] {
        c if c == u16::from(b'+') => 1,
        c if c == u16::from(b'-') => -1,
        _ => {
            return err(
                DTE,
                format!("Invalid ID for ZoneOffset, plus/minus not found when expected: {shown}"),
            )
        }
    };
    let (h, m, s) = (sign * h, sign * m, sign * s);
    if !(-18..=18).contains(&h) {
        return err(
            DTE,
            format!(
                "Zone offset hours not in valid range: value {h} is not in the range -18 to 18"
            ),
        );
    }
    if !(-59..=59).contains(&m) {
        return err(
            DTE,
            format!(
                "Zone offset minutes not in valid range: value {m} is not in the range -59 to 59"
            ),
        );
    }
    if !(-59..=59).contains(&s) {
        return err(
            DTE,
            format!(
                "Zone offset seconds not in valid range: value {s} is not in the range -59 to 59"
            ),
        );
    }
    if h.abs() == 18 && (m != 0 || s != 0) {
        return err(DTE, "Zone offset not in valid range: -18:00 to +18:00");
    }
    Ok(h * 3600 + m * 60 + s)
}

/// A region id is only checked for its format: without a time zone database it is refused.
fn region_zone(id: &str) -> R<Zone> {
    let u: Vec<char> = id.chars().collect();
    let bad = u.len() < 2
        || id.encode_utf16().count() < 2
        || u.iter().enumerate().any(|(i, c)| {
            !(c.is_ascii_alphabetic()
                || (i != 0
                    && (c.is_ascii_digit() || matches!(c, '/' | '~' | '.' | '_' | '+' | '-'))))
        });
    if bad {
        return err(
            DTE,
            format!("Invalid ID for region-based ZoneId, invalid format: {id}"),
        );
    }
    refuse(format!(
        "the time zone region '{id}' (there is no time zone database; use Z, a +hh:mm offset, \
         UTC or GMT)"
    ))
}

fn prefixed_zone(id: &str, prefix_len: usize) -> R<Zone> {
    let (prefix, rest) = id.split_at(prefix_len);
    if rest.is_empty() {
        return Ok(Zone {
            id: prefix.into(),
            offset: 0,
        });
    }
    if !rest.starts_with(['+', '-']) {
        return region_zone(id);
    }
    match zone_offset(rest) {
        Ok(0) => Ok(Zone {
            id: prefix.into(),
            offset: 0,
        }),
        Ok(secs) => Ok(Zone {
            id: format!("{prefix}{}", offset_id(secs)),
            offset: secs,
        }),
        Err(_) => err(DTE, format!("Invalid ID for offset-based ZoneId: {id}")),
    }
}

/// `ZoneId.of(String)`.
fn zone_of(id: &str) -> R<Zone> {
    if id.encode_utf16().count() <= 1 || id.starts_with(['+', '-']) {
        let offset = zone_offset(id)?;
        return Ok(Zone {
            id: offset_id(offset),
            offset,
        });
    }
    if id.starts_with("UTC") || id.starts_with("GMT") {
        prefixed_zone(id, 3)
    } else if id.starts_with("UT") {
        prefixed_zone(id, 2)
    } else {
        region_zone(id)
    }
}

/// The `timeZone` input. `useSystemTimeZone` has no meaning without a system zone to read.
fn zone_param(p: &Value) -> R<Option<Zone>> {
    let zone = match opt(p, "timeZone") {
        Some(id) => Some(zone_of(&id)?),
        None => None,
    };
    if zone.is_none() && flag(p, "useSystemTimeZone") {
        return refuse(
            "useSystemTimeZone without a timeZone (this runtime has no system time zone)",
        );
    }
    Ok(zone)
}

// ----- locales and names -----------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Debug)]
enum Loc {
    Gb,
    Us,
    Other,
}

/// The `locale` input. Names exist for the English locales the server was probed with; any other
/// locale is only an error when a name is needed.
fn loc_of(locale: Option<&str>) -> Loc {
    match locale {
        None | Some("" | "en_GB" | "en-GB" | "en_AU") => Loc::Gb,
        Some("en" | "en_US" | "EN" | "en_" | "en_US_POSIX") => Loc::Us,
        Some(_) => Loc::Other,
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Style {
    Short,
    Full,
    Narrow,
}

/// The names of a text field in `style`, with their values.
fn names(f: F, style: Style, loc: Loc) -> R<Vec<(String, i64)>> {
    if loc == Loc::Other {
        return refuse(
            "a locale other than en, en_US, en_GB and en_AU for month, day, era or am/pm names",
        );
    }
    let cut = |full: &str| match style {
        Style::Full => full.to_string(),
        Style::Short => full.chars().take(3).collect(),
        Style::Narrow => full.chars().take(1).collect(),
    };
    Ok(match f {
        F::Month => (1..=12)
            .map(|m| {
                let full = MONTHS[(m - 1) as usize];
                let name = if m == 9 && style == Style::Short && loc == Loc::Gb {
                    "Sept".to_string()
                } else {
                    cut(full)
                };
                (name, m)
            })
            .collect(),
        F::DayOfWeek => (1..=7).map(|d| (cut(DAYS[(d - 1) as usize]), d)).collect(),
        F::AmPm => {
            let (am, pm) = if loc == Loc::Gb {
                ("am", "pm")
            } else {
                ("AM", "PM")
            };
            vec![(am.to_string(), 0), (pm.to_string(), 1)]
        }
        _ => match style {
            Style::Short => vec![("BC".into(), 0), ("AD".into(), 1)],
            Style::Full => vec![("Before Christ".into(), 0), ("Anno Domini".into(), 1)],
            Style::Narrow => vec![("B".into(), 0), ("A".into(), 1)],
        },
    })
}

// ----- pattern compilation ---------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Debug)]
enum Sign {
    Normal,
    ExceedsPad,
    NotNegative,
}

/// A numeric field. `sub` is the JDK's `subsequentWidth`: -1 for a field that is part of an
/// adjacent run and has a fixed width, otherwise the width of the fixed fields that follow it.
#[derive(Clone, Debug)]
struct Num {
    f: F,
    min: usize,
    max: usize,
    sign: Sign,
    sub: i64,
    reduced: bool,
}

#[derive(Clone, Debug)]
enum Item {
    Lit(String),
    Num(Num),
    /// `S`: the nano of second as a fixed number of digits.
    Frac(usize),
    Text(F, Style),
    /// `X x Z O` with the number of letters (formatting only).
    Offset(char, usize),
    /// `z` or `VV` (formatting only).
    Zone,
}

struct Builder {
    items: Vec<Item>,
    /// Index of the number that following fixed-width numbers attach to (`valueParserIndex`).
    active: Option<usize>,
}

impl Builder {
    fn push(&mut self, item: Item) {
        self.items.push(item);
        self.active = None;
    }

    /// `DateTimeFormatterBuilder.appendValue(NumberPrinterParser)`, with its adjacent value
    /// parsing: `yyyyMMdd` is parsed as 4, 2 and 2 digits instead of one greedy number.
    fn push_num(&mut self, mut num: Num, is_frac: bool) {
        let fixed_style = num.min == num.max && num.sign == Sign::NotNegative;
        match self.active {
            Some(a) if fixed_style => {
                if let Item::Num(base) = &mut self.items[a] {
                    if base.sub != -1 {
                        base.sub = base.sub.saturating_add(num.max as i64).min(1 << 20);
                    }
                }
                num.sub = -1;
                self.items.push(if is_frac {
                    Item::Frac(num.max)
                } else {
                    Item::Num(num)
                });
            }
            Some(a) => {
                if let Item::Num(base) = &mut self.items[a] {
                    base.sub = -1;
                }
                self.items.push(Item::Num(num));
                self.active = Some(self.items.len() - 1);
            }
            None => {
                self.items.push(if is_frac {
                    Item::Frac(num.max)
                } else {
                    Item::Num(num)
                });
                self.active = Some(self.items.len() - 1);
            }
        }
    }

    fn number(&mut self, f: F, min: usize, max: usize, sign: Sign) {
        self.push_num(
            Num {
                f,
                min,
                max,
                sign,
                sub: 0,
                reduced: false,
            },
            false,
        );
    }
}

fn too_many<T>(c: char) -> R<T> {
    err(IAE, format!("Too many pattern letters: {c}"))
}

/// `DateTimeFormatterBuilder.parsePattern`.
fn compile(pattern: &str) -> R<Vec<Item>> {
    let cs: Vec<char> = pattern.chars().collect();
    let mut b = Builder {
        items: Vec::new(),
        active: None,
    };
    let mut i = 0;
    while i < cs.len() {
        let c = cs[i];
        if c.is_ascii_alphabetic() {
            let start = i;
            while i < cs.len() && cs[i] == c {
                i += 1;
            }
            letter(&mut b, c, i - start)?;
        } else if c == '\'' {
            let start = i;
            i += 1;
            while i < cs.len() {
                if cs[i] == '\'' {
                    if i + 1 < cs.len() && cs[i + 1] == '\'' {
                        i += 1;
                    } else {
                        break;
                    }
                }
                i += 1;
            }
            if i >= cs.len() {
                return err(
                    IAE,
                    format!("Pattern ends with an incomplete string literal: {pattern}"),
                );
            }
            let text: String = cs[start + 1..i].iter().collect();
            b.push(Item::Lit(if text.is_empty() {
                "'".to_string()
            } else {
                text.replace("''", "'")
            }));
            i += 1;
        } else {
            match c {
                '[' => return refuse("an optional section ([...]) in a pattern"),
                ']' => {
                    return err(IAE, "Pattern invalid as it contains ] without previous [");
                }
                '{' | '}' | '#' => {
                    return err(IAE, format!("Pattern includes reserved character: '{c}'"));
                }
                _ => b.push(Item::Lit(c.to_string())),
            }
            i += 1;
        }
    }
    Ok(b.items)
}

/// One run of `count` pattern letters `c`.
fn letter(b: &mut Builder, c: char, count: usize) -> R<()> {
    let text = |b: &mut Builder, f: F, style: Style| b.push(Item::Text(f, style));
    let styled = |b: &mut Builder, f: F, count: usize| -> R<()> {
        match count {
            3 => text(b, f, Style::Short),
            4 => text(b, f, Style::Full),
            5 => text(b, f, Style::Narrow),
            _ => return too_many(c),
        }
        Ok(())
    };
    match c {
        'G' => match count {
            1..=3 => text(b, F::Era, Style::Short),
            4 => text(b, F::Era, Style::Full),
            5 => text(b, F::Era, Style::Narrow),
            _ => return too_many(c),
        },
        'u' | 'y' => {
            let f = if c == 'u' { F::Year } else { F::YearOfEra };
            if count == 2 {
                b.push_num(
                    Num {
                        f,
                        min: 2,
                        max: 2,
                        sign: Sign::NotNegative,
                        sub: 0,
                        reduced: true,
                    },
                    false,
                );
            } else if count < 4 {
                b.number(f, count, 19, Sign::Normal);
            } else if count > 19 {
                return err(
                    IAE,
                    format!("The minimum width must be from 1 to 19 inclusive but was {count}"),
                );
            } else {
                b.number(f, count, 19, Sign::ExceedsPad);
            }
        }
        'M' | 'L' => match count {
            1 => b.number(F::Month, 1, 19, Sign::Normal),
            2 => b.number(F::Month, 2, 2, Sign::NotNegative),
            _ => styled(b, F::Month, count)?,
        },
        'E' => match count {
            1..=3 => text(b, F::DayOfWeek, Style::Short),
            _ => styled(b, F::DayOfWeek, count)?,
        },
        'a' => {
            if count != 1 {
                return too_many(c);
            }
            text(b, F::AmPm, Style::Short);
        }
        'd' | 'h' | 'H' | 'k' | 'K' | 'm' | 's' => {
            let f = match c {
                'd' => F::Day,
                'h' => F::ClockHourOfAmPm,
                'H' => F::HourOfDay,
                'k' => F::ClockHourOfDay,
                'K' => F::HourOfAmPm,
                'm' => F::Minute,
                _ => F::Second,
            };
            match count {
                1 => b.number(f, 1, 19, Sign::Normal),
                2 => b.number(f, 2, 2, Sign::NotNegative),
                _ => return too_many(c),
            }
        }
        'D' => match count {
            1 => b.number(F::DayOfYear, 1, 19, Sign::Normal),
            2 | 3 => b.number(F::DayOfYear, count, 3, Sign::NotNegative),
            _ => return too_many(c),
        },
        'S' => {
            if count > 9 {
                return err(
                    IAE,
                    format!("Minimum width must be from 0 to 9 inclusive but was {count}"),
                );
            }
            b.push_num(
                Num {
                    f: F::Nano,
                    min: count,
                    max: count,
                    sign: Sign::NotNegative,
                    sub: 0,
                    reduced: false,
                },
                true,
            );
        }
        'X' | 'x' | 'Z' => {
            if count > 5 {
                return too_many(c);
            }
            b.push(Item::Offset(c, count));
        }
        'O' => {
            if count != 1 && count != 4 {
                return err(IAE, "Pattern letter count must be 1 or 4: O");
            }
            b.push(Item::Offset(c, count));
        }
        'V' => {
            if count != 2 {
                return err(IAE, "Pattern letter count must be 2: V");
            }
            b.push(Item::Zone);
        }
        'z' => {
            if count > 4 {
                return too_many(c);
            }
            if count == 4 {
                return refuse("the pattern zzzz (long time zone names)");
            }
            b.push(Item::Zone);
        }
        'p' | 'Q' | 'q' | 'Y' | 'w' | 'W' | 'e' | 'c' | 'F' | 'B' | 'g' | 'v' | 'A' | 'n' | 'N' => {
            return refuse(format!("the pattern letter '{c}'"));
        }
        _ => return err(IAE, format!("Unknown pattern letter: {c}")),
    }
    Ok(())
}

// ----- formatting ------------------------------------------------------------------------------

/// `NumberPrinterParser.format`.
fn format_num(buf: &mut String, n: &Num, v: i64) -> R<()> {
    let value = if n.reduced { v.abs() % 100 } else { v };
    let digits = value.unsigned_abs().to_string();
    if digits.len() > n.max {
        return err(
            DTE,
            format!(
                "Field {} cannot be printed as the value {value} exceeds the maximum print width of {}",
                n.f.name(),
                n.max
            ),
        );
    }
    if value >= 0 {
        if n.sign == Sign::ExceedsPad && n.min < 19 && value >= 10_i64.pow(n.min as u32) {
            buf.push('+');
        }
    } else if n.sign == Sign::NotNegative {
        return err(
            DTE,
            format!(
                "Field {} cannot be printed as the value {value} cannot be negative according to the SignStyle",
                n.f.name()
            ),
        );
    } else {
        buf.push('-');
    }
    for _ in digits.len()..n.min {
        buf.push('0');
    }
    buf.push_str(&digits);
    Ok(())
}

/// `GMT+h[:mm[:ss]]` (`full` false) or `GMT+hh:mm[:ss]` (`full` true).
fn localized_offset(buf: &mut String, secs: i64, full: bool) {
    buf.push_str("GMT");
    if secs == 0 {
        return;
    }
    let (h, m, s) = (
        (secs / 3600 % 100).abs(),
        (secs / 60 % 60).abs(),
        (secs % 60).abs(),
    );
    buf.push(if secs < 0 { '-' } else { '+' });
    if full {
        buf.push_str(&format!("{h:02}:{m:02}"));
    } else {
        buf.push_str(&h.to_string());
        if m != 0 || s != 0 {
            buf.push_str(&format!(":{m:02}"));
        }
    }
    if s != 0 {
        buf.push_str(&format!(":{s:02}"));
    }
}

/// `OffsetIdPrinterParser.format`. `ty` is the index into the JDK's pattern table: 0 `+HH`,
/// 1 `+HHmm`, 2 `+HH:mm`, 3 `+HHMM`, 4 `+HH:MM`, 5 `+HHMMss`, 6 `+HH:MM:ss`.
fn format_offset(buf: &mut String, letter: char, count: usize, secs: i64) {
    let type_of = |count: usize| if count == 1 { 1 } else { count + 1 };
    let (ty, zero) = match letter {
        'O' => return localized_offset(buf, secs, count == 4),
        'Z' if count == 4 => return localized_offset(buf, secs, true),
        'Z' if count < 4 => (3, "+0000"),
        'Z' => (6, "Z"),
        'X' => (type_of(count), "Z"),
        _ => (
            type_of(count),
            match count {
                1 => "+00",
                c if c % 2 == 0 => "+0000",
                _ => "+00:00",
            },
        ),
    };
    if secs == 0 {
        buf.push_str(zero);
        return;
    }
    let (h, m, s) = (
        (secs / 3600 % 100).abs(),
        (secs / 60 % 60).abs(),
        (secs % 60).abs(),
    );
    let colon = if ty % 2 == 0 { ":" } else { "" };
    let mut text = format!("{}{h:02}", if secs < 0 { '-' } else { '+' });
    let mut sum = h;
    if ty >= 3 || (ty >= 1 && m > 0) {
        text.push_str(&format!("{colon}{m:02}"));
        sum += m;
        if ty >= 7 || (ty >= 5 && s > 0) {
            text.push_str(&format!("{colon}{s:02}"));
            sum += s;
        }
    }
    buf.push_str(if sum == 0 { zero } else { &text });
}

fn format(items: &[Item], t: &Temporal, loc: Loc) -> R<String> {
    let mut buf = String::new();
    for item in items {
        match item {
            Item::Lit(s) => buf.push_str(s),
            Item::Num(n) => format_num(&mut buf, n, t.get(n.f)?)?,
            Item::Frac(count) => {
                let nano = t.get(F::Nano)?;
                buf.push_str(&format!("{nano:09}")[..*count]);
            }
            Item::Text(f, style) => {
                let v = t.get(*f)?;
                let table = names(*f, *style, loc)?;
                if let Some((name, _)) = table.iter().find(|(_, tv)| *tv == v) {
                    buf.push_str(name);
                }
            }
            Item::Offset(letter, count) => {
                format_offset(&mut buf, *letter, *count, t.get(F::Offset)?)
            }
            Item::Zone => match &t.zone {
                Some(z) => buf.push_str(&z.id),
                None => {
                    return err(
                        DTE,
                        format!("Unable to extract ZoneId from temporal {}", t.display()),
                    )
                }
            },
        }
        check_generated_size(buf.len())?;
    }
    Ok(buf)
}

// ----- parsing ---------------------------------------------------------------------------------

/// Why a parse stopped.
enum Fail {
    /// `could not be parsed at index N`.
    At(usize),
    /// `could not be parsed, unparsed text found at index N`.
    Unparsed(usize),
    /// Something this runtime does not do.
    Refuse(FlowError),
}

/// The parsed fields (`Parsed.fieldValues`), indexed by `F`.
struct Parsed {
    v: [Option<i64>; NFIELDS],
}

impl Parsed {
    fn get(&self, f: F) -> Option<i64> {
        self.v[f as usize]
    }

    fn put(&mut self, f: F, val: i64) -> Option<i64> {
        self.v[f as usize].replace(val)
    }

    fn take(&mut self, f: F) -> Option<i64> {
        self.v[f as usize].take()
    }

    /// `Parsed.setParsedField`: a different value for a field that is already set is an error
    /// at `err_pos`.
    fn set(&mut self, f: F, val: i64, err_pos: usize, ok_pos: usize) -> Result<usize, Fail> {
        match self.put(f, val) {
            Some(old) if old != val => Err(Fail::At(err_pos)),
            _ => Ok(ok_pos),
        }
    }

    /// `Parsed.updateCheckConflict(targetField, changeField, changeValue)`.
    fn update_check(&mut self, target: F, change: F, val: i64) -> Result<(), String> {
        match self.put(change, val) {
            Some(old) if old != val => Err(format!(
                "Conflict found: {0} {old} differs from {0} {val} while resolving  {1}",
                change.name(),
                target.name()
            )),
            _ => Ok(()),
        }
    }

    /// `AbstractChronology.addFieldValue`.
    fn add_field(&mut self, f: F, val: i64) -> Result<(), String> {
        match self.get(f) {
            Some(old) if old != val => Err(format!(
                "Conflict found: {0} {old} differs from {0} {val}",
                f.name()
            )),
            _ => {
                self.put(f, val);
                Ok(())
            }
        }
    }
}

fn digit_at(text: &[u16], i: usize) -> Option<i64> {
    text.get(i)
        .filter(|u| is_digit_unit(**u))
        .map(|u| i64::from(*u - 48))
}

/// `SignStyle.parse` in strict mode.
fn sign_ok(style: Sign, positive: bool) -> bool {
    match style {
        Sign::Normal => !positive,
        Sign::ExceedsPad => true,
        Sign::NotNegative => false,
    }
}

/// `NumberPrinterParser.parse` (strict). Returns the new position.
fn parse_num(
    n: &Num,
    text: &[u16],
    mut position: usize,
    parsed: &mut Parsed,
) -> Result<usize, Fail> {
    let len = text.len();
    if position == len {
        return Err(Fail::At(position));
    }
    let (mut negative, mut positive) = (false, false);
    if text[position] == u16::from(b'+') {
        if !sign_ok(n.sign, true) {
            return Err(Fail::At(position));
        }
        positive = true;
        position += 1;
    } else if text[position] == u16::from(b'-') {
        if !sign_ok(n.sign, false) {
            return Err(Fail::At(position));
        }
        negative = true;
        position += 1;
    }
    let min_end = position + n.min;
    if min_end > len {
        return Err(Fail::At(position));
    }
    let mut eff_max = n.max + n.sub.max(0) as usize;
    let mut total: i128 = 0;
    let mut pos = position;
    for pass in 0..2 {
        let max_end = (pos + eff_max).min(len);
        while pos < max_end {
            let Some(d) = digit_at(text, pos) else {
                if pos < min_end {
                    return Err(Fail::At(position));
                }
                break;
            };
            pos += 1;
            total = total
                .checked_mul(10)
                .and_then(|t| t.checked_add(i128::from(d)))
                .ok_or_else(|| Fail::Refuse(refusal("a number with more than 36 digits")))?;
        }
        if n.sub > 0 && pass == 0 {
            let parse_len = pos - position;
            eff_max = n.min.max(parse_len.saturating_sub(n.sub as usize));
            pos = position;
            total = 0;
        } else {
            break;
        }
    }
    let parse_len = pos - position;
    if negative {
        if total == 0 {
            return Err(Fail::At(position - 1));
        }
        total = -total;
    } else if n.sign == Sign::ExceedsPad {
        if positive {
            if parse_len <= n.min {
                return Err(Fail::At(position - 1));
            }
        } else if parse_len > n.min {
            return Err(Fail::At(position));
        }
    }
    if parse_len > 18 && (total > i128::from(i64::MAX) || total < i128::from(i64::MIN)) {
        total /= 10;
        pos -= 1;
    }
    let mut value = total as i64;
    if n.reduced && parse_len == n.min && value >= 0 {
        value += 2000;
    }
    parsed.set(n.f, value, position, pos)
}

/// `FractionPrinterParser.parse` for a fixed number of digits.
fn parse_frac(count: usize, text: &[u16], pos: usize, parsed: &mut Parsed) -> Result<usize, Fail> {
    if pos + count > text.len() {
        return Err(Fail::At(pos));
    }
    let mut total = 0_i64;
    for i in pos..pos + count {
        let Some(d) = digit_at(text, i) else {
            return Err(Fail::At(pos));
        };
        total = total * 10 + d;
    }
    let nano = total * 10_i64.pow(9 - count as u32);
    parsed.set(F::Nano, nano, pos, pos + count)
}

fn parse_text(
    f: F,
    style: Style,
    loc: Loc,
    text: &[u16],
    pos: usize,
    parsed: &mut Parsed,
) -> Result<usize, Fail> {
    if style == Style::Narrow {
        return Err(Fail::Refuse(refusal(
            "parsing a narrow name (MMMMM, EEEEE, GGGGG)",
        )));
    }
    let mut table = names(f, style, loc).map_err(Fail::Refuse)?;
    table.sort_by_key(|(name, _)| std::cmp::Reverse(name.encode_utf16().count()));
    for (name, value) in table {
        let units: Vec<u16> = name.encode_utf16().collect();
        if text.get(pos..pos + units.len()) == Some(&units[..]) {
            return parsed.set(f, value, pos, pos + units.len());
        }
    }
    Err(Fail::At(pos))
}

/// Parses `text` with the pattern's items, like `DateTimeFormatter.parseUnresolved`.
fn parse_items(items: &[Item], text: &[u16], loc: Loc) -> Result<Parsed, Fail> {
    let mut parsed = Parsed { v: [None; NFIELDS] };
    let mut pos = 0;
    for item in items {
        pos = match item {
            Item::Lit(s) => {
                let units: Vec<u16> = s.encode_utf16().collect();
                if text.get(pos..pos + units.len()) != Some(&units[..]) {
                    return Err(Fail::At(pos));
                }
                pos + units.len()
            }
            Item::Num(n) => parse_num(n, text, pos, &mut parsed)?,
            Item::Frac(count) => parse_frac(*count, text, pos, &mut parsed)?,
            Item::Text(f, style) => parse_text(*f, *style, loc, text, pos, &mut parsed)?,
            Item::Offset(..) | Item::Zone => {
                return Err(Fail::Refuse(refusal("parsing a time zone or offset")))
            }
        };
    }
    if pos < text.len() {
        return Err(Fail::Unparsed(pos));
    }
    Ok(parsed)
}

/// `Parsed.resolveTime` in the SMART style. Returns the time and the days it overflowed by.
fn resolve_time(hod: i64, moh: i64, som: i64, nos: i64) -> Result<(Time, i64), String> {
    check(F::Minute, moh)?;
    check(F::Nano, nos)?;
    if hod == 24 && moh == 0 && som == 0 && nos == 0 {
        return Ok((Time { nod: 0 }, 1));
    }
    check(F::HourOfDay, hod)?;
    check(F::Second, som)?;
    Ok((Time::of(hod, moh, som, nos)?, 0))
}

/// `Parsed.crossCheck(target)`: fields the target can derive must agree with the parsed ones.
fn cross_check(parsed: &mut Parsed, target: &Temporal, shown: &str) -> Result<(), String> {
    for f in ALL {
        let (Some(v2), Ok(v1)) = (parsed.get(f), target.get(f)) else {
            continue;
        };
        if v1 != v2 {
            return Err(format!(
                "Conflict found: Field {0} {v1} differs from {0} {v2} derived from {shown}",
                f.name()
            ));
        }
        parsed.take(f);
    }
    Ok(())
}

/// `Parsed.resolve` in the SMART style: the parsed fields to a date and a time.
fn resolve(pr: &mut Parsed) -> Result<(Option<Date>, Option<Time>), String> {
    let (mut date, mut time, mut excess) = (None, None, 0_i64);

    // Date fields.
    if let Some(yoe) = pr.take(F::YearOfEra) {
        check(F::YearOfEra, yoe)?;
        let year = match pr.take(F::Era) {
            None => match pr.get(F::Year) {
                Some(y) if y <= 0 => 1 - yoe,
                _ => yoe,
            },
            Some(1) => yoe,
            Some(0) => 1 - yoe,
            Some(e) => return Err(format!("Invalid value for era: {e}")),
        };
        pr.add_field(F::Year, year)?;
    } else if let Some(era) = pr.get(F::Era) {
        check(F::Era, era)?;
    }
    if pr.get(F::Year).is_some() {
        if pr.get(F::Month).is_some() && pr.get(F::Day).is_some() {
            let y = check(F::Year, pr.take(F::Year).unwrap_or(0))?;
            let m = check(F::Month, pr.take(F::Month).unwrap_or(0))?;
            let mut d = check(F::Day, pr.take(F::Day).unwrap_or(0))?;
            if matches!(m, 4 | 6 | 9 | 11) {
                d = d.min(30);
            } else if m == 2 {
                d = d.min(days_in_month(y, 2));
            }
            date = Some(Date::of(y, m, d)?);
        } else if pr.get(F::DayOfYear).is_some() {
            let y = check(F::Year, pr.take(F::Year).unwrap_or(0))?;
            let doy = check(F::DayOfYear, pr.take(F::DayOfYear).unwrap_or(0))?;
            date = Some(Date::of_year_day(y, doy)?);
        }
    }

    // Time fields.
    if let Some(ch) = pr.take(F::ClockHourOfDay) {
        if ch != 0 {
            check(F::ClockHourOfDay, ch)?;
        }
        pr.update_check(
            F::ClockHourOfDay,
            F::HourOfDay,
            if ch == 24 { 0 } else { ch },
        )?;
    }
    if let Some(ch) = pr.take(F::ClockHourOfAmPm) {
        if ch != 0 {
            check(F::ClockHourOfAmPm, ch)?;
        }
        pr.update_check(
            F::ClockHourOfAmPm,
            F::HourOfAmPm,
            if ch == 12 { 0 } else { ch },
        )?;
    }
    if pr.get(F::AmPm).is_some() && pr.get(F::HourOfAmPm).is_some() {
        let ap = check(F::AmPm, pr.take(F::AmPm).unwrap_or(0))?;
        let hap = check(F::HourOfAmPm, pr.take(F::HourOfAmPm).unwrap_or(0))?;
        pr.update_check(F::AmPm, F::HourOfDay, ap * 12 + hap)?;
    }
    if let Some(nos) = pr.get(F::Nano) {
        check(F::Nano, nos)?;
    }
    let all = [F::HourOfDay, F::Minute, F::Second, F::Nano];
    if all.iter().all(|f| pr.get(*f).is_some()) {
        let [h, m, s, n] = all.map(|f| pr.take(f).unwrap_or(0));
        let (t, days) = resolve_time(h, m, s, n)?;
        (time, excess) = (Some(t), days);
    }

    // `resolveTimeLenient`: a time from an incomplete set of fields.
    let mut validate = true;
    if time.is_none() {
        if let Some(hod) = pr.get(F::HourOfDay) {
            let (moh, som, nos) = (pr.get(F::Minute), pr.get(F::Second), pr.get(F::Nano));
            let impossible = (moh.is_none() && (som.is_some() || nos.is_some()))
                || (moh.is_some() && som.is_none() && nos.is_some());
            if impossible {
                validate = false;
            } else {
                let (t, days) =
                    resolve_time(hod, moh.unwrap_or(0), som.unwrap_or(0), nos.unwrap_or(0))?;
                (time, excess) = (Some(t), days);
                for f in all {
                    pr.take(f);
                }
            }
        }
    }
    if validate {
        for f in TIME_BASED {
            if let Some(v) = pr.get(f) {
                check(f, v)?;
            }
        }
    }

    // `crossCheck`, then the days a `24:00` time carried over.
    let both = |date: Option<Date>, time: Option<Time>| Temporal {
        date,
        time,
        zone: None,
        zoned: false,
    };
    if let Some(d) = date {
        cross_check(pr, &both(Some(d), None), &d.display())?;
    }
    if let Some(t) = time {
        cross_check(pr, &both(None, Some(t)), &t.display())?;
    }
    if let (Some(d), Some(_)) = (date, time) {
        if excess != 0 {
            date = Some(d.plus_days(excess)?);
        }
    }
    Ok((date, time))
}

/// The first 64 characters of the text, as `DateTimeFormatter` shows it in messages.
fn abbreviate(text: &[u16]) -> String {
    if text.len() > 64 {
        format!("{}...", String::from_utf16_lossy(&text[..64]))
    } else {
        String::from_utf16_lossy(text)
    }
}

/// `parseBest(ZonedDateTime::from, LocalDateTime::from, LocalDate::from, LocalTime::from)`.
/// A zone is never parsed, so the first query cannot succeed.
fn parse_best(items: &[Item], text: Option<&str>, loc: Loc) -> R<Temporal> {
    let Some(text) = text else {
        return err(NPE, "text");
    };
    if items
        .iter()
        .any(|i| matches!(i, Item::Offset(..) | Item::Zone))
    {
        return refuse("parsing a time zone or offset (X x Z O V z) in startDatePattern");
    }
    let units: Vec<u16> = text.encode_utf16().collect();
    let shown = abbreviate(&units);
    let mut parsed = match parse_items(items, &units, loc) {
        Ok(p) => p,
        Err(Fail::At(i)) => {
            return err(
                DTPE,
                format!("Text '{shown}' could not be parsed at index {i}"),
            )
        }
        Err(Fail::Unparsed(i)) => {
            return err(
                DTPE,
                format!("Text '{shown}' could not be parsed, unparsed text found at index {i}"),
            )
        }
        Err(Fail::Refuse(e)) => return Err(e),
    };
    let (date, time) = match resolve(&mut parsed) {
        Ok(r) => r,
        Err(msg) => return err(DTPE, format!("Text '{shown}' could not be parsed: {msg}")),
    };
    if date.is_none() && time.is_none() {
        return err(
            DTPE,
            format!(
                "Text '{shown}' could not be parsed: Unable to convert parsed text using any of \
                 the specified queries"
            ),
        );
    }
    Ok(Temporal {
        date,
        time,
        zone: None,
        zoned: false,
    })
}

// ----- the services ----------------------------------------------------------------------------

/// Input as text; `None` when it is missing or null.
fn opt(p: &Value, name: &str) -> Option<String> {
    p.get(name).filter(|v| !v.is_null()).map(to_text)
}

/// `Integer.parseInt`.
fn parse_int(text: &str) -> R<i64> {
    let bad = || err(NFE, format!("For input string: \"{text}\""));
    let digits = text.strip_prefix(['+', '-']).unwrap_or(text);
    if digits.is_empty()
        || digits
            .chars()
            .any(|c| !c.is_ascii_digit() && (c.is_ascii() || !c.is_numeric()))
    {
        return bad();
    }
    if !digits.is_ascii() {
        return refuse("non-ASCII digits in a number");
    }
    match text.parse::<i32>() {
        Ok(v) => Ok(i64::from(v)),
        Err(_) => bad(),
    }
}

/// A number input; `None` when it is missing or null.
fn int_opt(p: &Value, name: &str) -> R<Option<i64>> {
    opt(p, name).map(|t| parse_int(&t)).transpose()
}

fn build(p: &mut Value) -> Res {
    let keys = [
        "year",
        "month",
        "dayofmonth",
        "hour",
        "minute",
        "second",
        "millis",
    ];
    let mut given = [None; 7];
    for (slot, key) in given.iter_mut().zip(keys) {
        *slot = int_opt(p, key)?;
    }
    let Some(pattern) = opt(p, "pattern") else {
        return err(NPE, "pattern");
    };
    let items = compile(&pattern)?;
    let zone = zone_param(p)?;
    let loc = loc_of(opt(p, "locale").as_deref());

    // Anything not given comes from the clock, in the zone if there is one.
    let local = host::now_millis().saturating_add(zone.as_ref().map_or(0, |z| z.offset) * 1000);
    let (y, m, d) = civil_from_days(local.div_euclid(86_400_000));
    let ms_of_day = local.rem_euclid(86_400_000);
    let now = [
        y,
        m,
        d,
        ms_of_day / 3_600_000,
        ms_of_day / 60_000 % 60,
        ms_of_day / 1000 % 60,
        ms_of_day % 1000,
    ];
    let [year, month, day, hour, minute, second, millis] =
        std::array::from_fn(|i| given[i].unwrap_or(now[i]));

    let date = Date::of(year, month, day).map_err(dte)?;
    check(F::HourOfDay, hour).map_err(dte)?;
    check(F::Minute, minute).map_err(dte)?;
    check(F::Second, second).map_err(dte)?;
    if !(0..=999).contains(&millis) {
        return Err(dte(invalid_value("MilliOfSecond", "0 - 999", millis)));
    }
    let time = Time::of(hour, minute, second, millis * 1_000_000).map_err(dte)?;
    let t = Temporal {
        date: Some(date),
        time: Some(time),
        zoned: zone.is_some(),
        zone,
    };
    let text = format(&items, &t, loc)?;
    out(p, "value", text)
}

fn increment(p: &mut Value) -> Res {
    let keys = [
        "addYears",
        "addMonths",
        "addDays",
        "addHours",
        "addMinutes",
        "addSeconds",
        "addMilliseconds",
    ];
    let mut add = [0_i64; 7];
    for (slot, key) in add.iter_mut().zip(keys) {
        *slot = int_opt(p, key)?.unwrap_or(0);
    }
    let Some(start_pattern) = opt(p, "startDatePattern") else {
        return err(NPE, "pattern");
    };
    let end_pattern = opt(p, "endDatePattern").unwrap_or_else(|| start_pattern.clone());
    let start_items = compile(&start_pattern)?;
    let end_items = compile(&end_pattern)?;
    let zone = zone_param(p)?;
    let loc = loc_of(opt(p, "locale").as_deref());

    let mut t = parse_best(&start_items, opt(p, "startDate").as_deref(), loc)?;
    if let Some(z) = zone {
        t = t.with_zone(z);
    }
    t.plus_period(add[0], add[1], add[2])?;
    t.plus_duration(add[3], add[4], add[5], add[6])?;
    let text = format(&end_items, &t, loc)?;
    out(p, "endDate", text)
}

/// Runs a `pub.datetime:*` service.
pub fn call(name: &str, p: &mut Value) -> Res {
    match name {
        "pub.datetime:build" => build(p),
        "pub.datetime:increment" => increment(p),
        _ => Err(FlowError::flow(format!("unknown service {name}"))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// Runs a service on `input`; returns the output field or the error text.
    fn go(name: &str, input: Value, key: &str) -> Result<String, String> {
        let mut p = input;
        match call(name, &mut p) {
            Ok(()) => Ok(p[key].as_str().unwrap_or("<missing>").to_string()),
            Err(e) => Err(e.message),
        }
    }

    fn incr(extra: Value) -> Result<String, String> {
        let mut input = json!({
            "startDate": "2024-03-30 12:00:00",
            "startDatePattern": "yyyy-MM-dd HH:mm:ss",
        });
        for (k, v) in extra.as_object().unwrap() {
            input[k] = v.clone();
        }
        go("pub.datetime:increment", input, "endDate")
    }

    fn build(input: Value) -> Result<String, String> {
        go("pub.datetime:build", input, "value")
    }

    fn msg(r: Result<String, String>) -> String {
        r.expect_err("expected a failure")
    }

    #[test]
    fn increment_adds_in_order() {
        assert_eq!(incr(json!({})).unwrap(), "2024-03-30 12:00:00");
        assert_eq!(
            incr(json!({"addDays": "-1", "addHours": "-1"})).unwrap(),
            "2024-03-29 11:00:00"
        );
        assert_eq!(
            incr(
                json!({"addYears": "1", "addMonths": "1", "addDays": "1", "addHours": "1",
                "addMinutes": "1", "addSeconds": "1"})
            )
            .unwrap(),
            "2025-05-01 13:01:01"
        );
        assert_eq!(
            incr(json!({"addMinutes": "90"})).unwrap(),
            "2024-03-30 13:30:00"
        );
        assert_eq!(
            incr(json!({"addDays": "+1"})).unwrap(),
            "2024-03-31 12:00:00"
        );
    }

    #[test]
    fn increment_clamps_month_end() {
        let r = go(
            "pub.datetime:increment",
            json!({"startDate": "2024-03-31 10:00:00", "startDatePattern": "yyyy-MM-dd HH:mm:ss",
                "addMonths": "-1"}),
            "endDate",
        );
        assert_eq!(r.unwrap(), "2024-02-29 10:00:00");
        let r = go(
            "pub.datetime:increment",
            json!({"startDate": "2024-02-29 10:00:00", "startDatePattern": "yyyy-MM-dd HH:mm:ss",
                "addYears": "1"}),
            "endDate",
        );
        assert_eq!(r.unwrap(), "2025-02-28 10:00:00");
    }

    #[test]
    fn increment_limits() {
        assert_eq!(
            incr(json!({"addMonths": "2147483647"})).unwrap(),
            "+178958994-10-30 12:00:00"
        );
        assert_eq!(
            msg(incr(json!({"addYears": "999999999"}))),
            "java.time.DateTimeException: Invalid value for Year (valid values -999999999 - 999999999): 1000002023"
        );
        assert_eq!(
            msg(incr(json!({"addYears": "9223372036854775807"}))),
            "java.lang.NumberFormatException: For input string: \"9223372036854775807\""
        );
    }

    #[test]
    fn increment_partial_temporals() {
        let r = go(
            "pub.datetime:increment",
            json!({"startDate": "10:30", "startDatePattern": "HH:mm", "addDays": "1"}),
            "endDate",
        );
        assert_eq!(
            r.unwrap_err(),
            "java.time.temporal.UnsupportedTemporalTypeException: Unsupported unit: Days"
        );
        let r = go(
            "pub.datetime:increment",
            json!({"startDate": "23:30", "startDatePattern": "HH:mm", "addHours": "2"}),
            "endDate",
        );
        assert_eq!(r.unwrap(), "01:30");
        let r = go(
            "pub.datetime:increment",
            json!({"startDate": "2024-03-30", "startDatePattern": "yyyy-MM-dd",
                "endDatePattern": "yyyy-MM-dd HH:mm", "timeZone": "UTC", "addHours": "30"}),
            "endDate",
        );
        assert_eq!(r.unwrap(), "2024-03-31 06:00");
        assert_eq!(
            msg(go(
                "pub.datetime:increment",
                json!({"startDate": "2024-03-30", "startDatePattern": "yyyy-MM-dd",
                    "endDatePattern": "yyyy-MM-dd HH:mm:ss", "addDays": "1"}),
                "endDate"
            )),
            "java.time.temporal.UnsupportedTemporalTypeException: Unsupported field: HourOfDay"
        );
    }

    #[test]
    fn increment_parse_errors() {
        let bad = |start: &str| {
            msg(go(
                "pub.datetime:increment",
                json!({"startDate": start, "startDatePattern": "yyyy-MM-dd HH:mm:ss"}),
                "endDate",
            ))
        };
        let p = "java.time.format.DateTimeParseException: ";
        assert_eq!(
            bad("nope"),
            format!("{p}Text 'nope' could not be parsed at index 0")
        );
        assert_eq!(
            bad("2024-13-01 10:00:00"),
            format!("{p}Text '2024-13-01 10:00:00' could not be parsed: Invalid value for MonthOfYear (valid values 1 - 12): 13")
        );
        assert_eq!(
            bad("2024-01-01 25:00:00"),
            format!("{p}Text '2024-01-01 25:00:00' could not be parsed: Invalid value for HourOfDay (valid values 0 - 23): 25")
        );
        assert_eq!(
            bad("2024-3-30 1:2:3"),
            format!("{p}Text '2024-3-30 1:2:3' could not be parsed at index 5")
        );
        assert_eq!(
            bad("2024-03-30 12:00:00 extra"),
            format!("{p}Text '2024-03-30 12:00:00 extra' could not be parsed, unparsed text found at index 19")
        );
        // 24:00 rolls to the next day; Feb 30 is smart-resolved to the month end.
        let ok = |start: &str| {
            go(
                "pub.datetime:increment",
                json!({"startDate": start, "startDatePattern": "yyyy-MM-dd HH:mm:ss"}),
                "endDate",
            )
        };
        assert_eq!(ok("2024-01-01 24:00:00").unwrap(), "2024-01-02 00:00:00");
        assert_eq!(ok("2024-02-30 10:00:00").unwrap(), "2024-02-29 10:00:00");
    }

    #[test]
    fn increment_null_and_bad_inputs() {
        assert_eq!(
            msg(go(
                "pub.datetime:increment",
                json!({"startDate": "x"}),
                "endDate"
            )),
            "java.lang.NullPointerException: pattern"
        );
        assert_eq!(
            msg(go(
                "pub.datetime:increment",
                json!({"startDatePattern": "yyyy"}),
                "endDate"
            )),
            "java.lang.NullPointerException: text"
        );
        assert_eq!(
            msg(incr(json!({"addDays": "1.5"}))),
            "java.lang.NumberFormatException: For input string: \"1.5\""
        );
        assert_eq!(
            msg(incr(json!({"startDatePattern": "yyyy-bb"}))),
            "java.lang.IllegalArgumentException: Unknown pattern letter: b"
        );
        assert_eq!(incr(json!({"endDatePattern": ""})).unwrap(), "");
    }

    #[test]
    fn increment_zones() {
        // The end pattern needs a zone to show one.
        assert_eq!(
            incr(
                json!({"endDatePattern": "yyyy-MM-dd'T'HH:mm:ssXXX z", "timeZone": "UTC",
                "addDays": "1"})
            )
            .unwrap(),
            "2024-03-31T12:00:00Z UTC"
        );
        assert_eq!(
            incr(
                json!({"endDatePattern": "yyyy-MM-dd'T'HH:mm:ssXXX z", "timeZone": "GMT+02:00",
                "addDays": "1"})
            )
            .unwrap(),
            "2024-03-31T12:00:00+02:00 GMT+02:00"
        );
        assert_eq!(
            msg(incr(
                json!({"endDatePattern": "yyyy-MM-dd'T'HH:mm:ssXXX z"})
            )),
            "java.time.temporal.UnsupportedTemporalTypeException: Unsupported field: OffsetSeconds"
        );
    }

    #[test]
    fn build_formats_given_fields() {
        let r = build(
            json!({"pattern": "yyyy-MM-dd", "year": "2024", "month": "2", "dayofmonth": "29"}),
        );
        assert_eq!(r.unwrap(), "2024-02-29");
        // The catalog spells it dayOfMonth; the server reads dayofmonth only.
        let r = build(
            json!({"pattern": "yyyy-MM-dd", "year": "2024", "month": "2", "dayOfMonth": "29"}),
        );
        assert_ne!(r.unwrap(), "2024-02-29-never");
        assert_eq!(
            build(json!({"pattern": "yyyy", "year": "24", "month": "1", "dayofmonth": "1"}))
                .unwrap(),
            "0024"
        );
        assert_eq!(
            build(json!({"pattern": "yyyy", "year": "12345", "month": "1", "dayofmonth": "1"}))
                .unwrap(),
            "+12345"
        );
        assert_eq!(build(json!({"pattern": "", "year": "2024"})).unwrap(), "");
    }

    #[test]
    fn build_zones() {
        let r = build(
            json!({"pattern": "yyyy-MM-dd'T'HH:mm:ssXXX z", "year": "2024", "month": "7",
            "dayofmonth": "1", "hour": "12", "minute": "0", "second": "0", "timeZone": "GMT+02:00"}),
        );
        assert_eq!(r.unwrap(), "2024-07-01T12:00:00+02:00 GMT+02:00");
        let r =
            build(json!({"pattern": "HH:mm XXX z", "hour": "9", "minute": "5", "timeZone": "UTC"}));
        assert_eq!(r.unwrap(), "09:05 Z UTC");
        assert_eq!(
            msg(build(json!({"pattern": "yyyy-MM-dd HH:mm:ss.SSS z", "year": "2024", "month": "2",
                "dayofmonth": "29", "hour": "13", "minute": "5", "second": "7", "millis": "9"}))),
            "java.time.DateTimeException: Unable to extract ZoneId from temporal 2024-02-29T13:05:07.009"
        );
        // Without a time zone database a region name cannot be told from a typo: refused.
        let m = msg(build(
            json!({"pattern": "yyyy", "year": "2024", "month": "1", "dayofmonth": "1",
            "timeZone": "Nowhere/Land"}),
        ));
        assert!(
            m.starts_with("pub.datetime: ") && m.contains("Nowhere/Land"),
            "{m}"
        );
    }

    #[test]
    fn build_range_errors() {
        let dte = "java.time.DateTimeException: ";
        let with = |k: &str, v: &str| {
            let mut i = json!({"pattern": "yyyy", "year": "2024", "month": "1", "dayofmonth": "1"});
            i[k] = json!(v);
            msg(build(i))
        };
        assert_eq!(
            with("month", "13"),
            format!("{dte}Invalid value for MonthOfYear (valid values 1 - 12): 13")
        );
        assert_eq!(
            with("dayofmonth", "32"),
            format!("{dte}Invalid value for DayOfMonth (valid values 1 - 28/31): 32")
        );
        assert_eq!(
            with("hour", "25"),
            format!("{dte}Invalid value for HourOfDay (valid values 0 - 23): 25")
        );
        assert_eq!(
            msg(build(
                json!({"pattern": "yyyy", "year": "2024", "month": "2", "dayofmonth": "31"})
            )),
            format!("{dte}Invalid date 'FEBRUARY 31'")
        );
        assert_eq!(
            with("year", "abc"),
            "java.lang.NumberFormatException: For input string: \"abc\""
        );
        assert_eq!(
            msg(build(json!({"year": "2024"}))),
            "java.lang.NullPointerException: pattern"
        );
        assert_eq!(
            msg(build(
                json!({"pattern": "yyyy-bb", "year": "2024", "month": "1", "dayofmonth": "1"})
            )),
            "java.lang.IllegalArgumentException: Unknown pattern letter: b"
        );
    }

    #[test]
    fn build_locales() {
        let p =
            json!({"pattern": "EEEE d MMMM yyyy", "year": "2024", "month": "3", "dayofmonth": "5"});
        assert_eq!(build(p.clone()).unwrap(), "Tuesday 5 March 2024");
        let mut en_us = p.clone();
        en_us["locale"] = json!("en_US");
        assert_eq!(build(en_us).unwrap(), "Tuesday 5 March 2024");
        let mut de = p;
        de["locale"] = json!("de");
        assert!(msg(build(de)).contains("a locale other than"));
    }

    #[test]
    fn refusals_are_clear() {
        for pattern in ["yyyy[-MM]", "zzzz", "Q", "w", "e"] {
            let m = msg(build(
                json!({"pattern": pattern, "year": "2024", "month": "1", "dayofmonth": "1",
                "timeZone": "UTC"}),
            ));
            assert!(
                m.starts_with("pub.datetime: ") && m.ends_with("is not supported by this runtime"),
                "{pattern}: {m}"
            );
        }
        // A region zone needs rules this runtime does not carry.
        let m = msg(build(
            json!({"pattern": "yyyy", "year": "2024", "month": "1", "dayofmonth": "1",
            "timeZone": "America/New_York"}),
        ));
        assert!(m.starts_with("pub.datetime: "), "{m}");
        // Parsing a zone letter is refused too.
        let m = msg(go(
            "pub.datetime:increment",
            json!({"startDate": "2024-03-30 12:00:00 +0100", "startDatePattern": "yyyy-MM-dd HH:mm:ss Z"}),
            "endDate",
        ));
        assert!(m.starts_with("pub.datetime: "), "{m}");
    }
}
