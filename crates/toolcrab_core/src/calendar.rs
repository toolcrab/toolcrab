//! Calendar days for lists grouped by day: the day a moment falls on in local time, whether
//! that is today or yesterday, its clock time, and the date arithmetic behind them. The offset
//! from UTC is passed in (`toolcrab_platform::utc_offset`), so the rules never read the clock.

use std::ops::Range;

const DAY_SECONDS: i64 = 86_400;

/// The day a moment falls on, as a day header names it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Day {
    Today,
    Yesterday,
    /// Any other day, also one after today (a clock set back).
    Date {
        year: i64,
        month: i64,
        day: i64,
    },
}

/// Local seconds since 1970-01-01 of `unix_ms`, `offset` seconds east of UTC.
fn local_seconds(unix_ms: u64, offset: i32) -> i64 {
    i64::try_from(unix_ms / 1000).unwrap_or(i64::MAX / 2) + i64::from(offset)
}

/// The local day number (days since 1970-01-01) of `unix_ms`, `offset` seconds east of UTC.
pub fn local_day(unix_ms: u64, offset: i32) -> i64 {
    local_seconds(unix_ms, offset).div_euclid(DAY_SECONDS)
}

/// The day of `unix_ms` at `offset`, seen from the local day number `today`.
pub fn day(unix_ms: u64, offset: i32, today: i64) -> Day {
    let day = local_day(unix_ms, offset);
    match today - day {
        0 => Day::Today,
        1 => Day::Yesterday,
        _ => {
            let (year, month, day) = civil_from_days(day);
            Day::Date { year, month, day }
        }
    }
}

/// The local clock time of `unix_ms` at `offset`, 24-hour `HH:MM`.
pub fn clock_time(unix_ms: u64, offset: i32) -> String {
    let seconds = local_seconds(unix_ms, offset).rem_euclid(DAY_SECONDS);
    format!("{:02}:{:02}", seconds / 3600, seconds / 60 % 60)
}

/// A date as `YYYY-MM-DD`.
pub fn date_text(year: i64, month: i64, day: i64) -> String {
    format!("{year:04}-{month:02}-{day:02}")
}

/// The runs of consecutive `items` on the same day, in order: each day with the range of its
/// items. A day that comes back after another one starts a new run.
pub fn runs<T>(items: &[T], day_of: impl Fn(&T) -> Day) -> Vec<(Day, Range<usize>)> {
    let mut runs: Vec<(Day, Range<usize>)> = Vec::new();
    for (index, item) in items.iter().enumerate() {
        let day = day_of(item);
        match runs.last_mut() {
            Some((last, range)) if *last == day => range.end = index + 1,
            _ => runs.push((day, index..index + 1)),
        }
    }
    runs
}

/// Year, month, day of a day count since 1970-01-01 (Howard Hinnant's algorithm).
pub fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let days = days + 719_468;
    let era = days.div_euclid(146_097);
    let day_of_era = days.rem_euclid(146_097);
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_index = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_index + 2) / 5 + 1;
    let month = if month_index < 10 {
        month_index + 3
    } else {
        month_index - 9
    };
    (year_of_era + era * 400 + i64::from(month <= 2), month, day)
}

/// The day count since 1970-01-01 of a date; the inverse of `civil_from_days` for real dates.
pub fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let year_of_era = year.rem_euclid(400);
    let month_index = if month > 2 { month - 3 } else { month + 9 };
    let day_of_year = (153 * month_index + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Unix ms of a UTC date and time.
    fn utc(year: i64, month: i64, day: i64, h: i64, m: i64, s: i64) -> u64 {
        let days = days_from_civil(year, month, day);
        ((days * DAY_SECONDS + h * 3600 + m * 60 + s) * 1000) as u64
    }

    const KYIV: i32 = 2 * 3600;
    const NEW_YORK: i32 = -5 * 3600;

    #[test]
    fn now_and_the_last_second_of_yesterday_are_one_second_and_one_day_apart() {
        let now = utc(2026, 11, 26, 9, 30, 0);
        let today = local_day(now, 0);
        assert_eq!(day(now, 0, today), Day::Today);
        assert_eq!(
            day(utc(2026, 11, 26, 0, 0, 0), 0, today),
            Day::Today,
            "midnight"
        );
        assert_eq!(
            day(utc(2026, 11, 25, 23, 59, 59), 0, today),
            Day::Yesterday,
            "one second before midnight"
        );
        assert_eq!(
            day(utc(2026, 11, 25, 23, 59, 59) + 999, 0, today),
            Day::Yesterday,
            "the last millisecond"
        );
        assert_eq!(
            day(utc(2026, 11, 25, 0, 0, 0), 0, today),
            Day::Yesterday,
            "yesterday's first second"
        );
        assert_eq!(
            day(utc(2026, 11, 24, 23, 59, 59), 0, today),
            Day::Date {
                year: 2026,
                month: 11,
                day: 24
            }
        );
    }

    #[test]
    fn the_day_turns_at_local_midnight_not_at_utc_midnight() {
        let now = utc(2026, 11, 26, 9, 0, 0);
        let today = local_day(now, KYIV);
        // 22:30 UTC on the 25th is 00:30 on the 26th in Kyiv, still the 25th in New York.
        let late = utc(2026, 11, 25, 22, 30, 0);
        assert_eq!(day(late, KYIV, today), Day::Today);
        assert_eq!(day(late, 0, local_day(now, 0)), Day::Yesterday);
        let early = utc(2026, 11, 26, 3, 0, 0);
        assert_eq!(
            day(early, NEW_YORK, local_day(now, NEW_YORK)),
            Day::Yesterday,
            "22:00 on the 25th in New York"
        );
        assert_eq!(clock_time(late, KYIV), "00:30");
        assert_eq!(clock_time(early, NEW_YORK), "22:00");
        assert_eq!(clock_time(early, 5 * 3600 + 45 * 60), "08:45", "Nepal");
    }

    #[test]
    fn a_week_ago_and_across_a_new_year_are_dates() {
        let now = utc(2027, 1, 2, 12, 0, 0);
        let today = local_day(now, 0);
        assert_eq!(day(utc(2027, 1, 1, 8, 0, 0), 0, today), Day::Yesterday);
        assert_eq!(
            day(utc(2026, 12, 31, 23, 59, 59), 0, today),
            Day::Date {
                year: 2026,
                month: 12,
                day: 31
            },
            "the old year"
        );
        assert_eq!(
            day(now - 7 * 86_400_000, 0, today),
            Day::Date {
                year: 2026,
                month: 12,
                day: 26
            }
        );
        assert_eq!(date_text(2026, 12, 26), "2026-12-26");
        assert_eq!(date_text(987, 1, 2), "0987-01-02");
    }

    #[test]
    fn a_moment_after_today_is_a_date_and_the_epoch_is_one() {
        let now = utc(2026, 11, 26, 9, 0, 0);
        let today = local_day(now, 0);
        assert_eq!(
            day(utc(2026, 11, 27, 0, 0, 0), 0, today),
            Day::Date {
                year: 2026,
                month: 11,
                day: 27
            }
        );
        assert_eq!(
            day(0, 0, today),
            Day::Date {
                year: 1970,
                month: 1,
                day: 1
            }
        );
        assert_eq!(
            day(0, NEW_YORK, today),
            Day::Date {
                year: 1969,
                month: 12,
                day: 31
            },
            "west of UTC the epoch is the evening before"
        );
        assert_eq!(clock_time(0, NEW_YORK), "19:00");
        assert_eq!(clock_time(u64::MAX, 0).len(), 5, "no overflow");
    }

    #[test]
    fn runs_group_consecutive_days_and_keep_the_order() {
        let none: Vec<Day> = Vec::new();
        assert!(runs(&none, |day| *day).is_empty());
        let date = Day::Date {
            year: 2026,
            month: 11,
            day: 1,
        };
        let days = [
            Day::Today,
            Day::Today,
            Day::Yesterday,
            date,
            date,
            Day::Today,
        ];
        assert_eq!(
            runs(&days, |day| *day),
            [
                (Day::Today, 0..2),
                (Day::Yesterday, 2..3),
                (date, 3..5),
                (Day::Today, 5..6),
            ]
        );
        assert_eq!(runs(&[Day::Today], |day| *day), [(Day::Today, 0..1)]);
    }

    #[test]
    fn civil_dates_round_trip_at_known_points() {
        for (days, date) in [
            (0, (1970, 1, 1)),
            (-1, (1969, 12, 31)),
            (11_016, (2000, 2, 29)),
            (11_017, (2000, 3, 1)),
            (19_722, (2023, 12, 31)),
            (19_723, (2024, 1, 1)),
            (47_482, (2100, 1, 1)),
        ] {
            assert_eq!(civil_from_days(days), date, "{days}");
            assert_eq!(days_from_civil(date.0, date.1, date.2), days, "{date:?}");
        }
    }
}
