//! The times the found files stand under: the periods seen from today, and the cut points between
//! them that the file search counts by. Every cut point is the start of a local day, so all
//! requests of one day have equal ones.

use std::fmt;
use std::rc::Rc;

use toolcrab_core::calendar::{civil_from_days, date_text, days_from_civil, local_day};

use crate::service::files::find::{Between, Spans};

const DAY_SECONDS: i64 = 86_400;

/// A period as a heading names it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Period {
    /// Tomorrow too: the time of a file may be a little in the future.
    Today,
    Yesterday,
    /// The six days before yesterday.
    PastWeek,
    /// What is left of a month (1 to 12); `year` when it is not this one.
    Month {
        month: i64,
        year: Option<i64>,
    },
    /// What is left of a year.
    Year(i64),
    /// No time, one after tomorrow, or one before 1970.
    NoDate,
}

/// What a time that words name is called.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Name {
    /// As the heading of this period.
    Period(Period),
    /// By the dates of the first and the last of its days, as local day numbers.
    Days { first: i64, last: i64 },
}

/// A time as words name it: "december" is all of the month, also when [`Period::Today`] and others
/// took days of it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Named {
    pub name: Name,
    /// All of it; `None` when it has the name of a period whose span holds it all.
    pub between: Option<Between>,
}

/// The dates of the days `first` to `last`, or the one date when they are the same day.
pub fn days_text(first: i64, last: i64) -> String {
    let text = |day| {
        let (year, month, day) = civil_from_days(day);
        date_text(year, month, day)
    };
    if first == last {
        text(first)
    } else {
        format!("{} – {}", text(first), text(last))
    }
}

/// The seconds east of UTC at a time. Any two are equal: `Times` are compared by their days.
#[derive(Clone)]
struct Offset(Rc<dyn Fn(i64) -> i32>);

impl fmt::Debug for Offset {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Offset")
    }
}

impl PartialEq for Offset {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

impl Eq for Offset {}

/// The periods seen from one day. The default has only [`Period::NoDate`] and names no time.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Times {
    /// The local day number they are seen from.
    today: i64,
    spans: Spans,
    /// Those of `spans`, without the last one, which is `NoDate`.
    periods: Vec<Period>,
    /// The periods that words can name, the newest month first.
    named: Vec<Named>,
    /// `None` only in the default.
    offset: Option<Offset>,
}

impl Times {
    /// Those at `now`, in seconds since 1970; `offset` gives the seconds east of UTC at a time.
    pub fn at(now: u64, offset: impl Fn(i64) -> i32 + 'static) -> Self {
        let (end, starts) = cuts(now, &offset);
        let today = today(now, &offset);
        let named = named_times(today, end, &starts, &offset);
        let (starts, periods) = starts.into_iter().unzip();
        Self {
            today,
            spans: Spans::new(end, starts),
            periods,
            named,
            offset: Some(Offset(Rc::new(offset))),
        }
    }

    /// The local day number they are seen from, as [`today`] gives it.
    pub fn today(&self) -> i64 {
        self.today
    }

    /// What to ask the file search with.
    pub fn spans(&self) -> &Spans {
        &self.spans
    }

    /// The period of span `span` of [`Self::spans`].
    pub fn period(&self, span: usize) -> Period {
        self.periods.get(span).copied().unwrap_or(Period::NoDate)
    }

    /// The number of the span of `period`; `None` when no span is that period.
    pub fn span(&self, period: Period) -> Option<usize> {
        match period {
            Period::NoDate => Some(self.periods.len()),
            _ => self.periods.iter().position(|other| *other == period),
        }
    }

    /// All that `period` means in words: also for a month of the last twelve that has no span.
    /// `None` for a year, which [`Self::year`] gives, for [`Period::NoDate`] and for any other
    /// period not seen from here.
    pub fn named(&self, period: Period) -> Option<Named> {
        let mut named = self.named.iter();
        let name = Name::Period(period);
        named.find(|named| named.name == name).copied()
    }

    /// The newest month of this number (1 to 12) that has begun.
    pub fn newest_month(&self, month: i64) -> Option<Named> {
        let is_it = |name| matches!(name, Name::Period(Period::Month { month: other, .. }) if other == month);
        let mut named = self.named.iter();
        named.find(|named| is_it(named.name)).copied()
    }

    /// The local days `first` to `last`, called by their dates; without those after today. `None`
    /// when `first` is after `last` or after today, or before 1970.
    pub fn days(&self, first: i64, last: i64) -> Option<Named> {
        let last = last.min(self.today);
        Some(Named {
            name: Name::Days { first, last },
            between: Some(self.between(first, last)?),
        })
    }

    /// All of the year `year`, up to today. `None` for one to come and for one before 1970.
    pub fn year(&self, year: i64) -> Option<Named> {
        let first = days_from_civil(year, 1, 1);
        let last = days_from_civil(year + 1, 1, 1) - 1;
        Some(Named {
            name: Name::Period(Period::Year(year)),
            between: Some(self.between(first, last.min(self.today))?),
        })
    }

    /// The time of the local days `first` to `last`; to the end of the first period when `last` is
    /// today.
    fn between(&self, first: i64, last: i64) -> Option<Between> {
        let Offset(offset) = self.offset.as_ref()?;
        (0 <= first && first <= last).then(|| {
            let next = if last == self.today {
                last + 2
            } else {
                last + 1
            };
            Between {
                first: day_start(first, &**offset),
                last: day_start(next, &**offset) - 1,
            }
        })
    }
}

/// The local day number at `now`, kept within the years 1970 to 9999: a wrong clock must neither
/// overflow nor make a year for each of millions.
pub fn today(now: u64, offset: impl Fn(i64) -> i32) -> i64 {
    let seconds = i64::try_from(now).unwrap_or(i64::MAX);
    let day = local_day(now.saturating_mul(1000), offset(seconds));
    day.clamp(0, days_from_civil(9999, 12, 31))
}

/// The last second of the first period, and each period but `NoDate` with its first second, the
/// newest first. None is empty.
fn cuts(now: u64, offset: &impl Fn(i64) -> i32) -> (i64, Vec<(i64, Period)>) {
    let today = today(now, offset);
    let (this_year, ..) = civil_from_days(today);
    let mut first_days = vec![
        (today, Period::Today),
        (today - 1, Period::Yesterday),
        (today - 7, Period::PastWeek),
    ];
    first_days.extend(months(today).map(|(first, _, period)| (first, period)));
    let years = (1970..=this_year).rev();
    first_days.extend(years.map(|year| (days_from_civil(year, 1, 1), Period::Year(year))));

    let mut starts: Vec<(i64, Period)> = Vec::new();
    for (day, period) in first_days {
        let start = day_start(day.max(0), offset);
        if starts.last().is_none_or(|(later, _)| start < *later) {
            starts.push((start, period));
        }
    }
    (day_start(today + 2, offset) - 1, starts)
}

/// The month of the day `today` and the eleven before it, the newest first: each with its first day
/// and that of the month after it.
fn months(today: i64) -> impl Iterator<Item = (i64, i64, Period)> {
    let (this_year, this_month, _) = civil_from_days(today);
    (0..12).map(move |back| {
        let months = this_year * 12 + this_month - 1 - back;
        let year_and_month = |months: i64| (months.div_euclid(12), months.rem_euclid(12) + 1);
        let (year, month) = year_and_month(months);
        let (next_year, next_month) = year_and_month(months + 1);
        let period = Period::Month {
            month,
            year: (year != this_year).then_some(year),
        };
        let first = days_from_civil(year, month, 1);
        (first, days_from_civil(next_year, next_month, 1), period)
    })
}

/// The periods that words can name, seen from the day `today`, by the periods of [`cuts`].
fn named_times(
    today: i64,
    end: i64,
    starts: &[(i64, Period)],
    offset: &impl Fn(i64) -> i32,
) -> Vec<Named> {
    let days = starts
        .iter()
        .filter(|(_, period)| matches!(period, Period::Today | Period::Yesterday));
    let mut named: Vec<_> = days
        .map(|(_, period)| Named {
            name: Name::Period(*period),
            between: None,
        })
        .collect();
    named.push(Named {
        name: Name::Period(Period::PastWeek),
        between: Some(Between {
            first: day_start((today - 7).max(0), offset),
            last: end,
        }),
    });
    let months = months(today).filter(|(first, ..)| *first >= 0);
    named.extend(months.map(|(first_day, next_first_day, period)| {
        let first = day_start(first_day, offset);
        let last = if next_first_day > today {
            end
        } else {
            day_start(next_first_day, offset) - 1
        };
        // The same start is not enough: the newer periods may have taken the last days.
        let has_all = |two: &[(i64, Period)]| two[1] == (first, period) && two[0].0 - 1 == last;
        let between = (!starts.windows(2).any(has_all)).then_some(Between { first, last });
        let name = Name::Period(period);
        Named { name, between }
    }));
    named
}

/// The first second of the local day `day`, also when the clocks skip or repeat its midnight.
fn day_start(day: i64, offset: impl Fn(i64) -> i32) -> i64 {
    let midnight = day * DAY_SECONDS;
    // The offsets before and after a change of the clocks near this midnight.
    let around = [midnight - DAY_SECONDS, midnight + DAY_SECONDS];
    let [one, other] = around.map(|at| midnight - i64::from(offset(at)));
    let (early, late) = (one.min(other), one.max(other));
    if early + i64::from(offset(early)) >= midnight {
        early
    } else {
        late
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const KYIV_WINTER: i32 = 2 * 3600;

    /// The seconds since 1970 of a UTC date and time.
    fn utc(year: i64, month: i64, day: i64, hour: i64, minute: i64, second: i64) -> i64 {
        days_from_civil(year, month, day) * DAY_SECONDS + hour * 3600 + minute * 60 + second
    }

    fn noon(year: i64, month: i64, day: i64) -> i64 {
        utc(year, month, day, 12, 0, 0)
    }

    /// The period of `time` seen from `now`, by the rule of `Spans`.
    fn period_at(now: i64, offset: impl Fn(i64) -> i32, time: i64) -> Period {
        let (end, starts) = cuts(now as u64, &offset);
        let mut starts = starts.into_iter().filter(|_| time <= end);
        let found = starts.find(|(start, _)| *start <= time);
        found.map_or(Period::NoDate, |(_, period)| period)
    }

    fn month(month: i64) -> Period {
        Period::Month { month, year: None }
    }

    fn month_of(year: i64, month: i64) -> Period {
        let year = Some(year);
        Period::Month { month, year }
    }

    #[track_caller]
    fn check(now: i64, offset: impl Fn(i64) -> i32, expected: &[(i64, Period)]) {
        for (time, period) in expected {
            assert_eq!(period_at(now, &offset, *time), *period, "{time}");
        }
    }

    #[test]
    fn each_period_begins_and_ends_at_a_local_midnight() {
        let now = noon(2026, 12, 24);
        let midnight = |month, day| utc(2026, month, day, 0, 0, 0) - i64::from(KYIV_WINTER);
        check(
            now,
            |_| KYIV_WINTER,
            &[
                (now, Period::Today),
                (midnight(12, 24), Period::Today),
                (midnight(12, 24) - 1, Period::Yesterday),
                (midnight(12, 23), Period::Yesterday),
                (midnight(12, 23) - 1, Period::PastWeek),
                (midnight(12, 17), Period::PastWeek),
                (midnight(12, 17) - 1, month(12)),
                (midnight(12, 1), month(12)),
                (midnight(12, 1) - 1, month(11)),
                (midnight(1, 1), month(1)),
                (midnight(1, 1) - 1, Period::Year(2025)),
            ],
        );
    }

    fn between(first: i64, last: i64) -> Option<Between> {
        Some(Between { first, last })
    }

    fn seen_from(year: i64, month: i64, day: i64) -> Times {
        Times::at(noon(year, month, day) as u64, |_| 0)
    }

    /// The first second of a day in UTC.
    fn first_of(year: i64, month: i64, day: i64) -> i64 {
        utc(year, month, day, 0, 0, 0)
    }

    #[test]
    fn words_name_all_of_a_time_also_what_newer_periods_took() {
        let last_of = |year, month, day| first_of(year, month, day) + DAY_SECONDS - 1;
        let december = first_of(2026, 12, 1);
        let november = between(first_of(2026, 11, 1), last_of(2026, 11, 30));
        for (day, period, expected) in [
            (
                (2026, 12, 24),
                Period::PastWeek,
                between(first_of(2026, 12, 17), last_of(2026, 12, 25)),
            ),
            (
                (2026, 12, 24),
                month(12),
                between(december, last_of(2026, 12, 25)),
            ),
            (
                (2026, 12, 31),
                month(12),
                between(december, last_of(2027, 1, 1)),
            ),
            ((2026, 12, 24), month(11), None),
            ((2026, 12, 24), Period::Today, None),
            ((2026, 12, 24), Period::Yesterday, None),
            (
                (2026, 12, 3),
                month(12),
                between(december, last_of(2026, 12, 4)),
            ),
            ((2026, 12, 3), month(11), november),
            ((2026, 12, 7), month(11), november),
            ((2026, 12, 8), month(11), None),
            (
                (2026, 12, 1),
                month(12),
                between(december, last_of(2026, 12, 2)),
            ),
            (
                (2027, 1, 3),
                month_of(2026, 12),
                between(december, last_of(2026, 12, 31)),
            ),
            (
                (2027, 1, 3),
                month(1),
                between(first_of(2027, 1, 1), last_of(2027, 1, 4)),
            ),
            (
                (2028, 3, 1),
                month(2),
                between(first_of(2028, 2, 1), last_of(2028, 2, 29)),
            ),
        ] {
            let times = seen_from(day.0, day.1, day.2);
            let named = Named {
                name: Name::Period(period),
                between: expected,
            };
            assert_eq!(times.named(period), Some(named), "{day:?}");
            if let Period::Month { month, .. } = period {
                assert_eq!(times.newest_month(month), Some(named), "{day:?}");
            }
        }
        assert_eq!(seen_from(2026, 12, 3).span(month(12)), None);
    }

    #[test]
    fn only_the_times_that_words_can_name_are_named() {
        let times = seen_from(2026, 12, 24);
        for period in [Period::Year(2025), Period::NoDate, month_of(2025, 12)] {
            assert_eq!(times.named(period), None, "{period:?}");
        }
        assert_eq!(times.newest_month(0), None);
        assert_eq!(times.newest_month(13), None);
        let none = Times::default();
        for period in [Period::Today, Period::PastWeek, month(1), Period::NoDate] {
            assert_eq!(none.named(period), None, "{period:?}");
        }
        assert!((1..=12).all(|month| none.newest_month(month).is_none()));
    }

    #[test]
    fn a_named_month_begins_and_ends_at_local_midnights() {
        let autumn = utc(2026, 10, 25, 1, 0, 0);
        let kyiv = move |at| if at < autumn { 10_800 } else { 7200 };
        let times = Times::at(noon(2026, 11, 3) as u64, kyiv);
        let first = first_of(2026, 10, 1) - 10_800;
        let last = first_of(2026, 11, 1) - 7200 - 1;
        assert_eq!(
            times.newest_month(10).unwrap().between,
            between(first, last)
        );
        let week = times.named(Period::PastWeek).unwrap().between;
        let end = first_of(2026, 11, 5) - 7200 - 1;
        assert_eq!(week, between(first_of(2026, 10, 27) - 7200, end));
    }

    #[test]
    fn days_are_named_by_their_dates_and_a_year_by_its_number() {
        let times = seen_from(2026, 12, 24);
        let day = |year, month, day| days_from_civil(year, month, day);
        let today = times.today();
        let end = first_of(2026, 12, 26) - 1;
        for (first, last, text, expected) in [
            (
                day(2026, 12, 22),
                day(2026, 12, 22),
                "2026-12-22",
                between(first_of(2026, 12, 22), first_of(2026, 12, 23) - 1),
            ),
            (
                day(2025, 12, 30),
                day(2026, 1, 2),
                "2025-12-30 – 2026-01-02",
                between(first_of(2025, 12, 30), first_of(2026, 1, 3) - 1),
            ),
            (
                today,
                today + 5,
                "2026-12-24",
                between(first_of(2026, 12, 24), end),
            ),
            (0, 0, "1970-01-01", between(0, DAY_SECONDS - 1)),
        ] {
            let named = times.days(first, last).unwrap();
            assert_eq!(named.between, expected, "{text}");
            let Name::Days { first, last } = named.name else {
                panic!("{named:?}")
            };
            assert_eq!(days_text(first, last), text);
        }
        for (first, last) in [(-1, 5), (today + 1, today + 2), (5, 4)] {
            assert_eq!(times.days(first, last), None, "{first} to {last}");
        }
        for (year, expected) in [
            (2026, between(first_of(2026, 1, 1), end)),
            (
                2025,
                between(first_of(2025, 1, 1), first_of(2026, 1, 1) - 1),
            ),
        ] {
            let named = times.year(year).unwrap();
            assert_eq!(named.name, Name::Period(Period::Year(year)));
            assert_eq!(named.between, expected, "{year}");
        }
        assert_eq!((times.year(1969), times.year(2027)), (None, None));
        let none = Times::default();
        assert_eq!((none.days(0, 0), none.year(1970)), (None, None));
    }

    #[test]
    fn named_days_begin_and_end_at_local_midnights() {
        for zone in [-11 * 3600, 14 * 3600] {
            // 01:00 of the 24th there.
            let now = utc(2026, 12, 24, 1, 0, 0) - i64::from(zone);
            let times = Times::at(now as u64, move |_| zone);
            let today = times.today();
            assert_eq!(today, days_from_civil(2026, 12, 24), "{zone}");
            let first = first_of(2026, 12, 22) - i64::from(zone);
            let named = times.days(today - 2, today - 2).unwrap();
            assert_eq!(named.between, between(first, first + DAY_SECONDS - 1));
            let named = times.days(today - 2, today).unwrap();
            assert_eq!(named.between, between(first, first + 4 * DAY_SECONDS - 1));
        }
        // Kyiv: 25 hours on 25 October 2026.
        let autumn = utc(2026, 10, 25, 1, 0, 0);
        let times = Times::at(noon(2026, 10, 27) as u64, move |at| {
            if at < autumn { 10_800 } else { 7200 }
        });
        let changed = times.today() - 2;
        let first = first_of(2026, 10, 25) - 10_800;
        let last = first + 25 * 3600 - 1;
        let named = times.days(changed, changed).unwrap();
        assert_eq!(named.between, between(first, last));
    }

    #[test]
    fn a_time_without_a_stretch_of_its_own_is_all_in_its_span() {
        for day in 0..800 {
            let now = (noon(2026, 12, 24) + day * DAY_SECONDS) as u64;
            let times = Times::at(now, |_| 0);
            let (end, starts) = cuts(now, &|_| 0);
            assert_eq!(times.named.len(), 3 + 12, "{day}");
            for (first_day, next_first_day, period) in months(times.today()) {
                let named = times.named(period).unwrap();
                let first = first_day * DAY_SECONDS;
                let last = end.min(next_first_day * DAY_SECONDS - 1);
                let span = times.span(period).map(|span| {
                    let last = if span == 0 {
                        end
                    } else {
                        starts[span - 1].0 - 1
                    };
                    (starts[span].0, last)
                });
                let is_whole = span == Some((first, last));
                assert_eq!(named.between.is_none(), is_whole, "{day}: {period:?}");
                if let Some(between) = named.between {
                    assert_eq!(between.first, first, "{day}: {period:?}");
                }
            }
            for named in times.named.iter().filter(|named| named.between.is_none()) {
                let Name::Period(period) = named.name else {
                    panic!("{day}: {named:?}")
                };
                assert!(times.span(period).is_some(), "{day}: {named:?}");
            }
        }
    }

    #[test]
    fn a_time_in_the_future_is_today_until_the_end_of_tomorrow() {
        let end = utc(2026, 12, 26, 0, 0, 0);
        check(
            noon(2026, 12, 24),
            |_| 0,
            &[
                (end - 1, Period::Today),
                (end, Period::NoDate),
                (i64::MAX, Period::NoDate),
            ],
        );
    }

    #[test]
    fn a_time_before_1970_has_no_date() {
        check(
            noon(2026, 12, 24),
            |_| 0,
            &[
                (0, Period::Year(1970)),
                (-1, Period::NoDate),
                (i64::MIN, Period::NoDate),
            ],
        );
    }

    #[test]
    fn a_day_is_as_long_as_the_clocks_make_it() {
        // Kyiv: 23 hours on 29 March 2026, 25 hours on 25 October 2026.
        let (spring, autumn) = (utc(2026, 3, 29, 1, 0, 0), utc(2026, 10, 25, 1, 0, 0));
        let kyiv = |at| {
            if (spring..autumn).contains(&at) {
                10_800
            } else {
                7200
            }
        };
        for (day, hours) in [((3, 29), 23), ((10, 25), 25)] {
            let now = noon(2026, day.0, day.1 + 1);
            let first = utc(2026, day.0, day.1, 0, 0, 0);
            let first = first - i64::from(kyiv(first - DAY_SECONDS / 2));
            let next = first + hours * 3600;
            check(
                now,
                kyiv,
                &[
                    (first - 1, Period::PastWeek),
                    (first, Period::Yesterday),
                    (next - 1, Period::Yesterday),
                    (next, Period::Today),
                ],
            );
        }
    }

    #[test]
    fn a_day_whose_midnight_the_clocks_skip_or_repeat_begins_once() {
        let first = |change: i64, before: i32, after: i32| {
            let offset = move |at| if at < change { before } else { after };
            let (_, starts) = cuts((change + 12 * 3600) as u64, &offset);
            starts[0]
        };
        for zone in [-4 * 3600, 3 * 3600] {
            let midnight = utc(2026, 4, 5, 0, 0, 0) - i64::from(zone);
            let skipped = first(midnight, zone, zone + 3600);
            assert_eq!(skipped, (midnight, Period::Today), "00:00 is 01:00, {zone}");
            let again = first(midnight, zone, zone - 3600);
            let later = (midnight + 3600, Period::Today);
            assert_eq!(again, later, "00:00 is 23:00 again, {zone}");
            let repeated = first(midnight + 3600, zone, zone - 3600);
            assert_eq!(
                repeated,
                (midnight, Period::Today),
                "01:00 is 00:00, {zone}"
            );
        }
    }

    #[test]
    fn in_january_the_months_of_last_year_have_their_year() {
        check(
            noon(2027, 1, 2),
            |_| 0,
            &[
                (noon(2027, 1, 1), Period::Yesterday),
                (noon(2026, 12, 31), Period::PastWeek),
                (noon(2026, 12, 26), Period::PastWeek),
                (noon(2026, 12, 25), month_of(2026, 12)),
                (noon(2026, 2, 1), month_of(2026, 2)),
                (noon(2026, 1, 31), Period::Year(2026)),
                (noon(2025, 12, 31), Period::Year(2025)),
            ],
        );
    }

    #[test]
    fn periods_that_begin_together_leave_no_empty_one() {
        let now = noon(2028, 3, 1);
        check(
            now,
            |_| 0,
            &[
                (noon(2028, 2, 29), Period::Yesterday),
                (noon(2028, 2, 23), Period::PastWeek),
                (noon(2028, 2, 22), month(2)),
                (noon(2028, 1, 31), month(1)),
                (noon(2027, 4, 1), month_of(2027, 4)),
                (noon(2027, 3, 31), Period::Year(2027)),
            ],
        );
        for day in 0..800 {
            let (end, starts) = cuts((now + day * DAY_SECONDS) as u64, &|_| 0);
            assert_eq!(starts[0].1, Period::Today);
            assert!(starts[0].0 <= end);
            assert!(starts.windows(2).all(|two| two[0].0 > two[1].0), "{day}");
        }
        let (_, starts) = cuts(now as u64, &|_| 0);
        assert!(!starts.iter().any(|(_, period)| *period == month(3)));
    }

    #[test]
    fn one_day_has_one_set_of_cut_points_and_the_next_day_another() {
        let at = |time: i64| Times::at(time as u64, |_| KYIV_WINTER);
        let midnight = utc(2026, 12, 24, 0, 0, 0) - i64::from(KYIV_WINTER);
        let first = at(midnight);
        assert_eq!(first, at(midnight + 1));
        assert_eq!(first, at(midnight + DAY_SECONDS - 1));
        for other in [at(midnight - 1), at(midnight + DAY_SECONDS)] {
            assert_ne!(first.spans(), other.spans());
            assert_ne!(first.today(), other.today());
        }
    }

    #[test]
    fn any_clock_gives_its_periods() {
        for zone in [-12 * 3600, 0, 14 * 3600] {
            for now in [0, 1, i64::MAX as u64, u64::MAX] {
                let (end, starts) = cuts(now, &|_| zone);
                assert_eq!(starts[0].1, Period::Today, "{now} at {zone}");
                assert!(starts[0].0 <= end && starts.len() < 9000);
                let times = Times::at(now, move |_| zone);
                for between in times.named.iter().filter_map(|named| named.between) {
                    assert!(between.first <= between.last, "{now} at {zone}");
                }
            }
            let (_, starts) = cuts(0, &|_| zone);
            assert_eq!(starts.len(), 1, "nothing before 1970");
            let times = Times::at(0, move |_| zone);
            assert!(times.newest_month(1).is_some());
            assert_eq!(times.newest_month(12), None, "it began before 1970");
        }
    }

    #[test]
    fn each_span_has_its_period() {
        let times = Times::at(noon(2026, 12, 24) as u64, |_| 0);
        let count = times.spans().count();
        // Today, yesterday, the week, 12 months and 1970 to 2025; and no date.
        assert_eq!(count, 3 + 12 + 56 + 1);
        for span in 0..count {
            assert_eq!(times.span(times.period(span)), Some(span));
        }
        assert_eq!(times.period(count - 1), Period::NoDate);
        assert_eq!(times.span(month(13)), None);
        assert_eq!(Times::default().period(0), Period::NoDate);
        assert_eq!(Times::default().span(Period::NoDate), Some(0));
    }
}
