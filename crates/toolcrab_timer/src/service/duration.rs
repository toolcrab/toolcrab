//! Reading a duration the user typed, a label after it, and writing a remaining time. Pure.

use std::fmt;
use std::time::Duration;

pub const MIN_DURATION: Duration = Duration::from_secs(1);
pub const MAX_DURATION: Duration = Duration::from_secs(24 * 60 * 60);
pub const MAX_LABEL_CHARS: usize = 60;

/// Why a typed duration was refused. `Display` is the English text the commands return.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DurationError {
    /// Nothing typed.
    Empty,
    /// Under `MIN_DURATION`.
    TooShort,
    /// Over `MAX_DURATION`, or too big to count.
    TooLong,
    /// A part that should be digits (may be empty, as in `:30`).
    NotANumber(String),
    /// A clock form whose minutes or seconds reach 60.
    ClockPartTooBig(String),
    /// A clock form with other than two or three parts.
    NotAClock(String),
    /// A character where a unit should be.
    NotAUnit(char),
    /// Units repeated or out of order.
    UnitOrder(String),
    /// Digits after the last unit.
    NoUnitAtEnd(String),
}

impl fmt::Display for DurationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Empty => write!(f, "type a duration, such as 25, 10m, 1h20m or 1:30"),
            Self::TooShort => write!(f, "a timer needs at least 1 second"),
            Self::TooLong => write!(f, "a timer can run at most 24 hours"),
            Self::NotANumber(digits) => write!(f, "`{digits}` is not a whole number"),
            Self::ClockPartTooBig(text) => {
                write!(f, "`{text}`: minutes and seconds go up to 59")
            }
            Self::NotAClock(text) => write!(f, "`{text}` is not m:ss or h:mm:ss"),
            Self::NotAUnit(unit) => write!(f, "`{unit}` is not a unit; use h, m or s"),
            Self::UnitOrder(text) => {
                write!(f, "`{text}`: write each unit once, hours before minutes")
            }
            Self::NoUnitAtEnd(text) => write!(f, "`{text}` ends without a unit"),
        }
    }
}

impl std::error::Error for DurationError {}

/// A duration: a bare number is minutes (`25`); units `h`, `m`, `s` may be combined (`1h20m`,
/// `1h 20m 5s`, `90s`); a clock form is minutes:seconds or hours:minutes:seconds (`1:30`,
/// `1:02:03`). Case and spaces do not matter. Between 1 s and 24 h.
pub fn parse_duration(text: &str) -> Result<Duration, DurationError> {
    let text: String = text
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect::<String>()
        .to_ascii_lowercase();
    if text.is_empty() {
        return Err(DurationError::Empty);
    }
    let seconds = if text.contains(':') {
        clock(&text)?
    } else if text.chars().all(|c| c.is_ascii_digit()) {
        number(&text)?
            .checked_mul(60)
            .ok_or(DurationError::TooLong)?
    } else {
        units(&text)?
    };
    let duration = Duration::from_secs(seconds);
    if duration < MIN_DURATION {
        return Err(DurationError::TooShort);
    }
    if duration > MAX_DURATION {
        return Err(DurationError::TooLong);
    }
    Ok(duration)
}

fn number(digits: &str) -> Result<u64, DurationError> {
    if digits.is_empty() || !digits.chars().all(|c| c.is_ascii_digit()) {
        return Err(DurationError::NotANumber(digits.to_string()));
    }
    digits.parse::<u64>().map_err(|_| DurationError::TooLong)
}

/// `m:ss` or `h:mm:ss`; the parts after the first are below 60.
fn clock(text: &str) -> Result<u64, DurationError> {
    let parts: Vec<&str> = text.split(':').collect();
    let values = parts
        .iter()
        .map(|part| number(part))
        .collect::<Result<Vec<u64>, DurationError>>()?;
    if values.iter().skip(1).any(|value| *value >= 60) {
        return Err(DurationError::ClockPartTooBig(text.to_string()));
    }
    let (hours, minutes, seconds) = match values[..] {
        [minutes, seconds] => (0, minutes, seconds),
        [hours, minutes, seconds] => (hours, minutes, seconds),
        _ => return Err(DurationError::NotAClock(text.to_string())),
    };
    hours
        .checked_mul(3600)
        .and_then(|total| total.checked_add(minutes.checked_mul(60)?))
        .and_then(|total| total.checked_add(seconds))
        .ok_or(DurationError::TooLong)
}

/// Numbers with `h`, `m` or `s` after each, each unit once, in that order.
fn units(text: &str) -> Result<u64, DurationError> {
    let mut total: u64 = 0;
    let mut digits = String::new();
    let mut last_unit = 0;
    for c in text.chars() {
        if c.is_ascii_digit() {
            digits.push(c);
            continue;
        }
        let (rank, factor) = match c {
            'h' => (1, 3600),
            'm' => (2, 60),
            's' => (3, 1),
            other => return Err(DurationError::NotAUnit(other)),
        };
        if rank <= last_unit {
            return Err(DurationError::UnitOrder(text.to_string()));
        }
        last_unit = rank;
        let value = number(&digits)?;
        digits.clear();
        total = value
            .checked_mul(factor)
            .and_then(|part| total.checked_add(part))
            .ok_or(DurationError::TooLong)?;
    }
    if !digits.is_empty() {
        return Err(DurationError::NoUnitAtEnd(text.to_string()));
    }
    Ok(total)
}

/// What the user typed to start a timer: the duration, then an optional label (`25 tea`).
pub fn parse_start(text: &str) -> Result<(Duration, Option<String>), DurationError> {
    let text = text.trim();
    // The longest start of the text that reads as a duration; the rest is the label.
    let words: Vec<&str> = text.split_whitespace().collect();
    for split in (1..=words.len()).rev() {
        if let Ok(duration) = parse_duration(&words[..split].join(" ")) {
            return Ok((duration, clean_label(&words[split..].join(" "))));
        }
    }
    parse_duration(words.first().copied().unwrap_or_default()).map(|duration| (duration, None))
}

/// A label without control characters and surrounding spaces, at most `MAX_LABEL_CHARS`;
/// `None` when nothing is left.
pub fn clean_label(label: &str) -> Option<String> {
    let cleaned: String = label.chars().filter(|c| !c.is_control()).collect();
    let cleaned: String = cleaned.trim().chars().take(MAX_LABEL_CHARS).collect();
    let cleaned = cleaned.trim_end().to_string();
    (!cleaned.is_empty()).then_some(cleaned)
}

/// `0:59`, `12:05`, `1:02:03`: the remaining time rounded UP to the whole second, so a running
/// timer never shows 0:00.
pub fn format_remaining(remaining: Duration) -> String {
    let seconds = remaining.as_secs() + u64::from(remaining.subsec_nanos() > 0);
    let (hours, minutes, seconds) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
    if hours > 0 {
        format!("{hours}:{minutes:02}:{seconds:02}")
    } else {
        format!("{minutes}:{seconds:02}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn secs(text: &str) -> Result<u64, DurationError> {
        parse_duration(text).map(|duration| duration.as_secs())
    }

    #[test]
    fn every_form_reads() {
        assert_eq!(secs("25"), Ok(25 * 60), "a bare number is minutes");
        assert_eq!(secs("90s"), Ok(90));
        assert_eq!(secs("10m"), Ok(600));
        assert_eq!(secs("1h"), Ok(3600));
        assert_eq!(secs("1h20m"), Ok(4800));
        assert_eq!(secs("1h 20m 5s"), Ok(4805));
        assert_eq!(secs(" 1H20M "), Ok(4800), "case and spaces");
        assert_eq!(secs("1:30"), Ok(90));
        assert_eq!(secs("1:02:03"), Ok(3723));
        assert_eq!(secs("0:01"), Ok(1));
    }

    #[test]
    fn the_limits_are_one_second_and_one_day() {
        assert_eq!(secs("1s"), Ok(1), "the minimum");
        assert!(secs("0").is_err() && secs("0s").is_err() && secs("0:00").is_err());
        assert_eq!(secs("24h"), Ok(86_400), "the maximum");
        assert_eq!(secs("1440"), Ok(86_400));
        assert!(secs("24h1s").is_err() && secs("1441").is_err() && secs("24:00:01").is_err());
        assert!(secs("99999999999999999999").is_err(), "overflow");
        assert!(secs("18446744073709551615h").is_err(), "overflow in a unit");
    }

    #[test]
    fn garbage_is_refused_with_a_reason() {
        use DurationError::*;
        for (bad, error) in [
            ("", Empty),
            ("  ", Empty),
            ("0", TooShort),
            ("0:00", TooShort),
            ("24h1s", TooLong),
            ("99999999999999999999", TooLong),
            ("-5", NotAUnit('-')),
            ("-5m", NotAUnit('-')),
            ("5x", NotAUnit('x')),
            ("1.5", NotAUnit('.')),
            ("five", NotAUnit('f')),
            ("1h-2m", NotAUnit('-')),
            ("m", NotANumber(String::new())),
            (":30", NotANumber(String::new())),
            ("1:", NotANumber(String::new())),
            ("1:x", NotANumber("x".into())),
            ("5m5", NoUnitAtEnd("5m5".into())),
            ("1m1h", UnitOrder("1m1h".into())),
            ("1m1m", UnitOrder("1m1m".into())),
            ("1:60", ClockPartTooBig("1:60".into())),
            ("1:00:60", ClockPartTooBig("1:00:60".into())),
            ("1:2:3:4", NotAClock("1:2:3:4".into())),
        ] {
            assert_eq!(parse_duration(bad), Err(error), "{bad:?}");
        }
    }

    #[test]
    fn the_command_texts_of_the_errors_are_unchanged() {
        use DurationError::*;
        for (error, text) in [
            (Empty, "type a duration, such as 25, 10m, 1h20m or 1:30"),
            (TooShort, "a timer needs at least 1 second"),
            (TooLong, "a timer can run at most 24 hours"),
            (NotANumber("x".into()), "`x` is not a whole number"),
            (NotANumber(String::new()), "`` is not a whole number"),
            (
                ClockPartTooBig("1:60".into()),
                "`1:60`: minutes and seconds go up to 59",
            ),
            (
                NotAClock("1:2:3:4".into()),
                "`1:2:3:4` is not m:ss or h:mm:ss",
            ),
            (NotAUnit('x'), "`x` is not a unit; use h, m or s"),
            (
                UnitOrder("1m1h".into()),
                "`1m1h`: write each unit once, hours before minutes",
            ),
            (NoUnitAtEnd("5m5".into()), "`5m5` ends without a unit"),
        ] {
            assert_eq!(error.to_string(), text);
        }
    }

    #[test]
    fn a_label_may_follow_the_duration() {
        assert_eq!(
            parse_start("25 tea"),
            Ok((Duration::from_secs(1500), Some("tea".into())))
        );
        assert_eq!(
            parse_start("1h 20m 5s long call"),
            Ok((Duration::from_secs(4805), Some("long call".into())))
        );
        assert_eq!(parse_start("10m"), Ok((Duration::from_secs(600), None)));
        assert_eq!(
            parse_start("tea 25"),
            Err(DurationError::NotAUnit('t')),
            "the duration comes first"
        );
        assert_eq!(parse_start(""), Err(DurationError::Empty));
    }

    #[test]
    fn labels_are_trimmed_cut_and_cleaned() {
        assert_eq!(clean_label("  tea  "), Some("tea".into()));
        assert_eq!(
            clean_label("a\u{7}b\nc"),
            Some("abc".into()),
            "control characters go"
        );
        assert_eq!(clean_label("   "), None);
        let long = "x".repeat(MAX_LABEL_CHARS + 5);
        assert_eq!(clean_label(&long).unwrap().chars().count(), MAX_LABEL_CHARS);
        let exact = "ж".repeat(MAX_LABEL_CHARS);
        assert_eq!(
            clean_label(&exact),
            Some(exact.clone()),
            "multi-byte, exactly at the limit"
        );
    }

    #[test]
    fn remaining_time_rounds_up_to_the_whole_second() {
        assert_eq!(format_remaining(Duration::from_secs(59)), "0:59");
        assert_eq!(
            format_remaining(Duration::from_millis(1)),
            "0:01",
            "never 0:00 while running"
        );
        assert_eq!(format_remaining(Duration::from_millis(59_001)), "1:00");
        assert_eq!(format_remaining(Duration::from_secs(725)), "12:05");
        assert_eq!(format_remaining(Duration::from_secs(3599)), "59:59");
        assert_eq!(format_remaining(Duration::from_secs(3600)), "1:00:00");
        assert_eq!(format_remaining(Duration::from_secs(3723)), "1:02:03");
        assert_eq!(format_remaining(Duration::ZERO), "0:00");
    }
}
