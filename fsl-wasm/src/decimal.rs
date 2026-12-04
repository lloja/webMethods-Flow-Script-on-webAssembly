//! Exact decimal arithmetic for rounding and number formatting (`roundNumber`, `numericFormat`).
//!
//! A decimal is `±unscaled / 10^scale`. `f64` is avoided on purpose: `2.675` rounded half up to
//! two digits must give `2.68`, which the binary double nearest to 2.675 does not.

/// Rounding modes of `pub.math:roundNumber` (the names of `java.math.RoundingMode`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Up,
    Down,
    Ceiling,
    Floor,
    HalfUp,
    HalfDown,
    HalfEven,
}

impl Mode {
    /// Accepts `RoundHalfUp`, `HALF_UP`, `halfup`, and so on. Empty means `HalfUp`.
    pub fn parse(name: &str) -> Option<Mode> {
        let n: String = name
            .chars()
            .filter(|c| c.is_ascii_alphabetic())
            .collect::<String>()
            .to_ascii_lowercase();
        let n = n.strip_prefix("round").unwrap_or(&n);
        Some(match n {
            "" | "halfup" => Mode::HalfUp,
            "up" => Mode::Up,
            "down" => Mode::Down,
            "ceiling" => Mode::Ceiling,
            "floor" => Mode::Floor,
            "halfdown" => Mode::HalfDown,
            "halfeven" => Mode::HalfEven,
            _ => return None,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Dec {
    pub neg: bool,
    pub unscaled: u128,
    /// Number of digits after the decimal point; never negative.
    pub scale: u32,
}

fn pow10(n: u32) -> Option<u128> {
    10u128.checked_pow(n)
}

impl Dec {
    /// Parses `[+-]digits[.digits][e[+-]digits]`. Returns `None` for anything else, and for
    /// numbers with more than 38 significant digits.
    pub fn parse(text: &str) -> Option<Dec> {
        let t = text.trim();
        let (neg, body) = match t.strip_prefix('-') {
            Some(rest) => (true, rest),
            None => (false, t.strip_prefix('+').unwrap_or(t)),
        };
        let (mantissa, exp) = match body.split_once(['e', 'E']) {
            Some((m, e)) => (m, e.parse::<i32>().ok()?),
            None => (body, 0),
        };
        let (int_part, frac_part) = mantissa.split_once('.').unwrap_or((mantissa, ""));
        if int_part.is_empty() && frac_part.is_empty() {
            return None;
        }
        if !int_part
            .chars()
            .chain(frac_part.chars())
            .all(|c| c.is_ascii_digit())
        {
            return None;
        }
        let mut unscaled: u128 = 0;
        for c in int_part.chars().chain(frac_part.chars()) {
            unscaled = unscaled
                .checked_mul(10)?
                .checked_add(c.to_digit(10)? as u128)?;
        }
        let scale = frac_part.len() as i64 - exp as i64;
        if scale < 0 {
            unscaled = unscaled.checked_mul(pow10((-scale) as u32)?)?;
            return Some(Dec {
                neg,
                unscaled,
                scale: 0,
            });
        }
        Some(Dec {
            neg,
            unscaled,
            scale: u32::try_from(scale).ok()?,
        })
    }

    /// Rounds to `digits` digits after the decimal point (a negative count rounds to tens,
    /// hundreds, ...). Returns `None` on overflow.
    pub fn round(&self, digits: i64, mode: Mode) -> Option<Dec> {
        let scale = i64::from(self.scale);
        if scale <= digits {
            let unscaled = self
                .unscaled
                .checked_mul(pow10(u32::try_from(digits - scale).ok()?)?)?;
            return Some(Dec {
                neg: self.neg,
                unscaled,
                scale: u32::try_from(digits).ok()?,
            });
        }
        let drop = u32::try_from(scale.checked_sub(digits)?).ok()?;
        let (q, r, div) = match pow10(drop) {
            Some(div) => (self.unscaled / div, self.unscaled % div, Some(div)),
            None => (0, self.unscaled, None),
        };
        let half = |cmp: fn(u128, u128) -> bool| div.is_some_and(|d| cmp(r * 2, d));
        let away = match mode {
            Mode::Up => r > 0,
            Mode::Down => false,
            Mode::Ceiling => r > 0 && !self.neg,
            Mode::Floor => r > 0 && self.neg,
            Mode::HalfUp => half(|a, d| a >= d),
            Mode::HalfDown => half(|a, d| a > d),
            Mode::HalfEven => half(|a, d| a > d) || (half(|a, d| a == d) && q % 2 == 1),
        };
        let q = q + u128::from(away);
        if digits < 0 {
            let unscaled = q.checked_mul(pow10(u32::try_from(-digits).ok()?)?)?;
            Some(Dec {
                neg: self.neg,
                unscaled,
                scale: 0,
            })
        } else {
            Some(Dec {
                neg: self.neg,
                unscaled: q,
                scale: u32::try_from(digits).ok()?,
            })
        }
    }

    /// The digits before the decimal point and the digits after it.
    pub fn parts(&self) -> (String, String) {
        let digits = self.unscaled.to_string();
        let scale = self.scale as usize;
        let padded = format!("{digits:0>width$}", width = scale + 1);
        let (int_part, frac) = padded.split_at(padded.len() - scale);
        (int_part.to_string(), frac.to_string())
    }

    pub fn is_negative(&self) -> bool {
        self.neg && self.unscaled != 0
    }

    /// Plain notation, like `BigDecimal.toPlainString`: `-12.50`.
    pub fn plain(&self) -> String {
        let (int_part, frac) = self.parts();
        let sign = if self.is_negative() { "-" } else { "" };
        if frac.is_empty() {
            format!("{sign}{int_part}")
        } else {
            format!("{sign}{int_part}.{frac}")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn round(text: &str, digits: i64, mode: Mode) -> String {
        Dec::parse(text)
            .unwrap()
            .round(digits, mode)
            .unwrap()
            .plain()
    }

    #[test]
    fn parses_and_prints() {
        assert_eq!(Dec::parse("12.50").unwrap().plain(), "12.50");
        assert_eq!(Dec::parse("-0.05").unwrap().plain(), "-0.05");
        assert_eq!(Dec::parse("1.5e2").unwrap().plain(), "150");
        assert_eq!(Dec::parse("1e-3").unwrap().plain(), "0.001");
        assert!(Dec::parse("abc").is_none());
        assert!(Dec::parse("").is_none());
        assert!(Dec::parse("1.2.3").is_none());
    }

    #[test]
    fn half_up_is_exact() {
        assert_eq!(round("2.675", 2, Mode::HalfUp), "2.68");
        assert_eq!(round("-2.675", 2, Mode::HalfUp), "-2.68");
        assert_eq!(round("2.5", 0, Mode::HalfUp), "3");
        assert_eq!(round("2.4", 3, Mode::HalfUp), "2.400");
    }

    #[test]
    fn extreme_digit_counts_are_none_not_overflows() {
        // Found by tests/fuzz.rs: `i64::MIN - scale` used to overflow.
        let d = Dec::parse("5").unwrap();
        for digits in [i64::MIN, i64::MAX, -5_000_000_000, 5_000_000_000] {
            assert!(d.round(digits, Mode::HalfUp).is_none(), "{digits}");
        }
        assert_eq!(d.round(2, Mode::HalfUp).unwrap().plain(), "5.00");
    }

    #[test]
    fn every_mode() {
        assert_eq!(round("2.5", 0, Mode::HalfEven), "2");
        assert_eq!(round("3.5", 0, Mode::HalfEven), "4");
        assert_eq!(round("2.5", 0, Mode::HalfDown), "2");
        assert_eq!(round("2.1", 0, Mode::Up), "3");
        assert_eq!(round("-2.9", 0, Mode::Down), "-2");
        assert_eq!(round("-2.1", 0, Mode::Ceiling), "-2");
        assert_eq!(round("-2.1", 0, Mode::Floor), "-3");
        assert_eq!(round("1234", -2, Mode::HalfUp), "1200");
        assert_eq!(round("-0.001", 2, Mode::HalfUp), "0.00");
    }

    #[test]
    fn mode_names() {
        assert_eq!(Mode::parse("RoundHalfEven"), Some(Mode::HalfEven));
        assert_eq!(Mode::parse("HALF_DOWN"), Some(Mode::HalfDown));
        assert_eq!(Mode::parse(""), Some(Mode::HalfUp));
        assert_eq!(Mode::parse("sideways"), None);
    }
}
