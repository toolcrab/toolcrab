//! The strip of times over the found files: one bar for each period with matches, also for one none
//! of whose files has a row.

use super::file_heading_name;
use super::files::{numbered, only_these_label};
use super::logic::{Asked, FileAnswer, FileHeading, Filter};
use super::times::Period;

/// The height of a bar for one match beside one for more.
const LEAST_HEIGHT: f32 = 0.25;

/// A period in the strip.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Bar {
    pub period: Period,
    /// All files in it that match, also those without a row; 0 only for the chosen one.
    pub count: usize,
    /// Whether its files alone are wanted.
    pub is_chosen: bool,
    /// The part of the full height, from 0 to 1: 0 without a match, 1 for the most matches.
    pub height: f32,
}

impl Bar {
    /// Its name to show, in `locale`: that of the heading of its period.
    pub fn name(&self, locale: &str) -> String {
        file_heading_name(FileHeading::Time(self.period), locale)
    }

    /// Its name for assistive technology, in `locale`: that of the heading of its period with the
    /// number, as a control unless it is the chosen one.
    pub fn spoken_name(&self, locale: &str) -> String {
        let heading = numbered(&self.name(locale), self.count);
        if self.is_chosen {
            heading
        } else {
            only_these_label(&heading, locale)
        }
    }
}

/// Whether the room of the strip above the list is kept for `asked`, with bars or without: no row may
/// move when an answer comes. Among all matches the strip is a row of the list (`Row::Strip`).
pub fn shows_strip(asked: &Asked) -> bool {
    asked.filter == Filter::Files && asked.asks_files()
}

/// The bars for `asked` where files are listed, the newest period first and `NoDate` last. Until
/// the answer for it is there they are those of `answer`, whatever name and choice of files it was
/// made for: a choice leaves out rows, but no count. None when it was made for other spans.
pub fn bars(answer: &FileAnswer, asked: &Asked) -> Vec<Bar> {
    let results = &answer.results;
    if !asked.asks_files() || results.spans != *answer.times.spans() {
        return Vec::new();
    }
    let most = results.counts.iter().copied().max().unwrap_or(0);
    let bar = |(span, count): (usize, &usize)| {
        let period = answer.times.period(span);
        let is_chosen = answer.only == Some(period);
        (*count > 0 || is_chosen).then(|| Bar {
            period,
            count: *count,
            is_chosen,
            height: height(*count, most),
        })
    };
    results.counts.iter().enumerate().filter_map(bar).collect()
}

/// The height of a bar for `count` matches where the largest number is `most`, by the logarithm:
/// a few matches stay visible beside thousands.
fn height(count: usize, most: usize) -> f32 {
    if count == 0 {
        0.0
    } else if count == most {
        1.0
    } else {
        let part = (count as f32).ln() / (most as f32).ln();
        LEAST_HEIGHT + (1.0 - LEAST_HEIGHT) * part
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::service::files::find::{MassKey, Only};
    use crate::service::files::search::FileResults;
    use crate::ui::times::Times;

    const NOVEMBER: Period = Period::Month {
        month: 11,
        year: None,
    };
    const COUNTS: [(Period, usize); 5] = [
        (Period::Today, 1),
        (Period::PastWeek, 12),
        (NOVEMBER, 3000),
        (Period::Year(2024), 40),
        (Period::NoDate, 2),
    ];

    /// The times seen from `day` December 2026.
    fn times(day: i64) -> Times {
        let now = 86_400 * toolcrab_core::calendar::days_from_civil(2026, 12, day);
        Times::at(now as u64, |_| 0)
    }

    /// The answer to "report" on 24 December 2026 with these numbers of matches and no row.
    fn answer(counted: &[(Period, usize)]) -> FileAnswer {
        let times = times(24);
        let mut counts = vec![0; times.spans().count()];
        for (period, count) in counted {
            counts[times.span(*period).expect("a period")] = *count;
        }
        let results = FileResults {
            generation: 7,
            text: "report".into(),
            spans: times.spans().clone(),
            counts,
            ..FileResults::default()
        };
        FileAnswer {
            results: Arc::new(results),
            newest: 7,
            times,
            ..FileAnswer::default()
        }
    }

    /// The bars for a plain text.
    fn bars(answer: &FileAnswer, filter: Filter, text: &str) -> Vec<Bar> {
        super::bars(answer, &Asked::plain(filter, text))
    }

    fn shown(answer: &FileAnswer) -> Vec<Bar> {
        bars(answer, Filter::Files, "report")
    }

    fn counted(bars: &[Bar]) -> Vec<(Period, usize)> {
        bars.iter().map(|bar| (bar.period, bar.count)).collect()
    }

    #[test]
    fn the_strip_has_its_room_where_files_alone_are_asked_for() {
        for filter in Filter::ALL {
            let is_files = filter == Filter::Files;
            let shows_strip = |text| shows_strip(&Asked::plain(filter, text));
            for text in ["r", "report", " 7 ", "звіт"] {
                assert_eq!(shows_strip(text), is_files, "{filter:?} {text}");
            }
            for text in ["", "  ", ".", "-/"] {
                assert!(!shows_strip(text), "{filter:?} {text}");
            }
        }
    }

    #[test]
    fn each_time_with_matches_has_a_bar_with_all_of_them_the_newest_first() {
        let answer = answer(&COUNTS);
        assert!(answer.results.rows.is_empty());
        assert_eq!(counted(&shown(&answer)), COUNTS);
        assert!(shown(&answer).iter().all(|bar| !bar.is_chosen));
    }

    #[test]
    fn without_matches_or_an_answer_there_is_no_bar() {
        assert!(shown(&answer(&[])).is_empty());
        assert!(shown(&FileAnswer::default()).is_empty());
    }

    #[test]
    fn the_chosen_time_has_its_bar_also_without_matches() {
        let mut answer = answer(&COUNTS);
        answer.only = Some(NOVEMBER);
        let chosen = |answer: &FileAnswer| -> Vec<(Period, usize)> {
            let mut bars = shown(answer);
            bars.retain(|bar| bar.is_chosen);
            counted(&bars)
        };
        assert_eq!(chosen(&answer), [(NOVEMBER, 3000)]);
        assert_eq!(counted(&shown(&answer)), COUNTS);

        answer.only = Some(Period::Yesterday);
        assert_eq!(chosen(&answer), [(Period::Yesterday, 0)]);
        let bars = shown(&answer);
        assert_eq!(bars.len(), COUNTS.len() + 1);
        assert_eq!((bars[1].period, bars[1].height), (Period::Yesterday, 0.0));
    }

    #[test]
    fn more_matches_make_a_higher_bar_and_one_match_is_still_seen() {
        let mut bars = shown(&answer(&COUNTS));
        bars.sort_by_key(|bar| bar.count);
        assert_eq!(bars[0].height, LEAST_HEIGHT);
        assert_eq!(bars[4].height, 1.0);
        assert!(bars.windows(2).all(|two| two[0].height < two[1].height));
        // 12 of 3000 by their share would be all but the least height.
        assert!(bars[2].height > 0.4);

        let ones = shown(&answer(&[(Period::Today, 1), (NOVEMBER, 1)]));
        assert!(ones.iter().all(|bar| bar.height == 1.0));
        assert_eq!(ones.len(), 2);
    }

    #[test]
    fn the_bars_of_the_last_answer_stay_until_the_new_one_is_there() {
        let old = answer(&COUNTS);
        let mut late = old.clone();
        late.newest += 1;
        assert_eq!(bars(&late, Filter::Files, "reports"), shown(&old));

        let mass = MassKey {
            folder: "/work/clone".into(),
            minute: 5,
        };
        for only in [Only::Span(0), Only::Mass(mass)] {
            Arc::make_mut(&mut late.results).only = Some(only);
            assert_eq!(bars(&late, Filter::Files, "reports"), shown(&old));
        }
    }

    #[test]
    fn an_answer_for_another_day_has_no_bars() {
        let mut answer = answer(&COUNTS);
        assert!(!shown(&answer).is_empty());
        answer.times = times(25);
        assert!(shown(&answer).is_empty());
        answer.only = Some(Period::Today);
        assert!(shown(&answer).is_empty(), "its number is not known");
    }

    #[test]
    fn only_a_text_that_asks_for_files_has_bars_also_among_all_matches() {
        let answer = answer(&COUNTS);
        for text in ["", "  "] {
            for filter in Filter::ALL {
                assert!(bars(&answer, filter, text).is_empty(), "{filter:?}");
            }
        }
        for filter in [Filter::Apps, Filter::Actions] {
            assert!(bars(&answer, filter, "report").is_empty(), "{filter:?}");
        }
        assert_eq!(bars(&answer, Filter::All, "report"), shown(&answer));
    }

    #[test]
    fn a_phrase_without_a_name_word_has_the_strip_and_its_bars() {
        let answer = answer(&COUNTS);
        for text in ["all pdf", "files from yesterday"] {
            let asked = Asked::new(Filter::Files, text, &answer.times);
            assert!(!asked.has_word() && shows_strip(&asked), "{text}");
            assert_eq!(super::bars(&answer, &asked), shown(&answer), "{text}");

            let among_all = Asked::new(Filter::All, text, &answer.times);
            assert!(!shows_strip(&among_all), "{text}");
        }
    }

    #[test]
    fn a_bar_is_named_as_the_heading_of_its_time() {
        let mut answer = answer(&COUNTS);
        answer.only = Some(NOVEMBER);
        let bars = shown(&answer);
        let names: Vec<String> = bars.iter().map(|bar| bar.name("en")).collect();
        let expected = ["Today", "Past 7 days", "November", "2024", "No date"];
        assert_eq!(names, expected);
        assert_eq!(
            bars[1].spoken_name("en"),
            "Past 7 days, 12. Show only these"
        );
        assert_eq!(bars[2].spoken_name("en"), "November, 3000");
    }
}
