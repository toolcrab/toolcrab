//! The order of the items: for a typed query, and for the empty field.

use std::cmp::Reverse;

use super::fold::fold;
use super::score::{Query, score_prepared};
use super::usage::Usage;
use super::{Item, SourceId};

/// The most items [`Home::most_used`] holds.
pub const MAX_MOST_USED: usize = 8;

/// The time in which an open loses half its weight: 30 days, in seconds.
const HALF_LIFE: u64 = 30 * 24 * 60 * 60;

/// What the empty field shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Home<'a> {
    /// At most [`MAX_MOST_USED`] items with a [`weight`] above 0, the heaviest first.
    pub most_used: Vec<&'a Item>,
    /// Every app by title, those of `most_used` too.
    pub all: Vec<&'a Item>,
}

/// How much `count` opens, the last at `last_used`, weigh at `now` (both unix seconds):
/// `count × 2³¹`, halved for every full 30 days since then and falling in a straight line
/// between two halvings. 0 only for `count` 0 or opens long past (a single one after 32 half
/// lives, about 2.6 years). A `last_used` in the future counts as now.
pub fn weight(count: u32, last_used: u64, now: u64) -> u64 {
    let age = now.saturating_sub(last_used);
    let halvings = (age / HALF_LIFE).min(63);
    let weight = (u64::from(count) << 31) >> halvings;
    let fall = u128::from(weight / 2) * u128::from(age % HALF_LIFE) / u128::from(HALF_LIFE);
    weight - fall as u64
}

/// The items that match `query`, best first: by score, then usage weight at `now` (unix
/// seconds), then folded title ([`title_order`]), then key. A blank query gives every item, by usage.
pub fn ranked<'a>(
    query: &str,
    items: impl IntoIterator<Item = &'a Item>,
    usage: &Usage,
    now: u64,
) -> Vec<&'a Item> {
    let query = Query::new(query);
    let mut matches: Vec<_> = items
        .into_iter()
        .filter_map(|item| Some((score_prepared(&query, item)?, item)))
        .collect();
    matches.sort_by_cached_key(|&(score, item)| {
        let weight = weight_of(item, usage, now);
        (Reverse((score, weight)), by_title(item))
    });
    matches.into_iter().map(|(_, item)| item).collect()
}

/// The empty field's groups at `now` (unix seconds).
pub fn home<'a>(items: impl IntoIterator<Item = &'a Item>, usage: &Usage, now: u64) -> Home<'a> {
    let mut all: Vec<&Item> = items.into_iter().collect();
    all.sort_by_cached_key(|&item| by_title(item));
    let mut used: Vec<_> = all
        .iter()
        .map(|&item| (weight_of(item, usage, now), item))
        .filter(|&(weight, _)| weight > 0)
        .collect();
    // Stable, so equal weights stay in title order.
    used.sort_by_key(|&(weight, _)| Reverse(weight));
    used.truncate(MAX_MOST_USED);
    all.retain(|item| item.source == SourceId::Apps);
    Home {
        most_used: used.into_iter().map(|(_, item)| item).collect(),
        all,
    }
}

fn weight_of(item: &Item, usage: &Usage, now: u64) -> u64 {
    usage
        .get(&item.key)
        .map_or(0, |used| weight(used.count, used.last_used, now))
}

fn by_title(item: &Item) -> (String, &str) {
    (title_order(&item.title), &item.key)
}

/// What titles are sorted by: the folded `title`, each run of ASCII digits in it by its number
/// ("5" before "10"; "05" is the same as "5"). A digit run becomes a `0`, its length without
/// leading zeros as one character, and its digits, so a run stays where a digit sorts and a
/// longer number comes after a shorter one.
fn title_order(title: &str) -> String {
    let folded = fold(title);
    let mut order = String::with_capacity(folded.len() + 2);
    let mut rest = folded.as_str();
    while let Some(start) = rest.find(|c: char| c.is_ascii_digit()) {
        let (before, run) = rest.split_at(start);
        let end = run.find(|c: char| !c.is_ascii_digit()).unwrap_or(run.len());
        let number = run[..end].trim_start_matches('0');
        let length = u32::try_from(number.len()).ok().and_then(char::from_u32);
        order.push_str(before);
        order.push('0');
        order.push(length.unwrap_or(char::MAX));
        order.push_str(number);
        rest = &run[end..];
    }
    order.push_str(rest);
    order
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::service::tests::{action_item, item};

    const NOW: u64 = 1_800_000_000;

    fn keys(items: &[&Item]) -> Vec<String> {
        items.iter().map(|item| item.key.clone()).collect()
    }

    fn opened(opens: &[(&str, u32)]) -> Usage {
        let mut usage = Usage::default();
        for &(key, count) in opens {
            for _ in 0..count {
                usage.record(key, NOW);
            }
        }
        usage
    }

    #[test]
    fn the_weight_halves_every_thirty_days_and_never_rises_with_age() {
        let fresh = weight(4, NOW, NOW);
        assert_eq!(weight(4, NOW - HALF_LIFE, NOW), fresh / 2);
        assert_eq!(weight(4, NOW - 2 * HALF_LIFE, NOW), fresh / 4);
        assert_eq!(weight(4, NOW - HALF_LIFE / 2, NOW), fresh / 4 * 3);
        assert_eq!(weight(2, NOW, NOW), weight(4, NOW - HALF_LIFE, NOW));
        let mut last = fresh;
        for age in (0..40 * HALF_LIFE).step_by(HALF_LIFE as usize / 7) {
            let weight = weight(4, NOW - age, NOW);
            assert!(weight <= last, "at {age}");
            last = weight;
        }
        assert_eq!(last, 0);
    }

    #[test]
    fn the_weight_at_its_limits() {
        assert_eq!(weight(0, NOW, NOW), 0);
        assert!(weight(1, NOW - 32 * HALF_LIFE + 1, NOW) > 0);
        assert_eq!(weight(1, NOW - 32 * HALF_LIFE, NOW), 0);
        assert_eq!(weight(u32::MAX, 0, u64::MAX), 0);
        assert!(weight(u32::MAX, NOW, NOW) > weight(u32::MAX - 1, NOW, NOW));
        assert!(weight(u32::MAX, NOW - 1, NOW) < weight(u32::MAX, NOW, NOW));
        assert_eq!(weight(3, u64::MAX, 0), weight(3, NOW, NOW), "clock back");
    }

    #[test]
    fn a_better_match_comes_before_a_more_used_one() {
        let items = [
            item("xcode", "Xcode", &[]),
            item("slack", "Slack", &[]),
            item("code", "Code", &[]),
        ];
        let usage = opened(&[("xcode", 9), ("slack", 9)]);
        assert_eq!(
            keys(&ranked("code", &items, &usage, NOW)),
            ["code", "xcode"]
        );
        assert!(ranked("nothing", &items, &usage, NOW).is_empty());
        assert!(ranked("code", &[], &usage, NOW).is_empty());
    }

    #[test]
    fn equal_scores_go_by_usage_then_title_then_key() {
        let items = [
            item("4", "note Ёлка", &[]),
            item("3", "Note Жук", &[]),
            item("6", "NOTE дом", &[]),
            item("5", "Note Дом", &[]),
            item("2", "Note Яма", &[]),
            item("1", "Note Яма 2", &[]),
        ];
        let usage = opened(&[("2", 1), ("1", 2)]);
        let expected = ["1", "2", "5", "6", "4", "3"];
        assert_eq!(keys(&ranked("note", &items, &usage, NOW)), expected);
        assert_eq!(keys(&ranked(" ", &items, &usage, NOW)), expected);
        let mut reversed = items;
        reversed.reverse();
        assert_eq!(
            keys(&ranked("note", &reversed, &usage, NOW)),
            expected,
            "whatever the order of the input"
        );
    }

    /// Sorts `titles`, given in the wrong order, as the empty field does.
    fn sorted(titles: &[&str]) -> Vec<String> {
        let items: Vec<Item> = titles
            .iter()
            .rev()
            .zip(0..)
            .map(|(title, n)| item(&format!("{n:03}"), title, &[]))
            .collect();
        let home = home(&items, &Usage::default(), NOW);
        home.all.iter().map(|item| item.title.clone()).collect()
    }

    #[test]
    fn titles_with_accents_go_among_those_without() {
        let titles = [
            "Dia",
            "Éclair",
            "Finder",
            "Łatka",
            "Mail",
            "Гала",
            "Ґанок",
            "Гра",
        ];
        assert_eq!(sorted(&titles), titles);
    }

    #[test]
    fn titles_go_by_their_numbers() {
        let long = "9".repeat(60_000);
        let longer = format!("Run 1{long}");
        let long = format!("Run {long}");
        for titles in [
            &[
                "5 minute timer",
                "10 minute timer",
                "15 minute timer",
                "25 minute timer",
                "45 minute timer",
            ][..],
            &["Player", "Player 2", "Player 10", "player 11", "Player X"],
            &["0", "1", "9", "10", "100"],
            &["v1.2", "v1.10", "v2.1", "v10.0"],
            &["Note 007", "NOTE 8", "note 0009", "Note 10"],
            &["Alpha", "beta", "Gamma"],
            &[
                "2 Ёжика",
                "10 ежей",
                "App 1",
                "Файл 2",
                "файл 10",
                "写真2",
                "写真10",
            ],
            // Digits of other scripts are letters here.
            &["A 9", "A 10", "A ٣"],
            &["a!", "a5", "a10", "ab"],
            &["Run 18446744073709551616", "Run 99999999999999999999"],
            &["Run 7", &long, &longer],
        ] {
            assert!(sorted(titles) == titles, "{:.80}", titles.join(", "));
        }
    }

    #[test]
    fn equal_numbers_go_by_the_text_after_them_then_by_key() {
        assert_eq!(title_order("Take 05"), title_order("take 5"));
        assert_eq!(title_order("0"), title_order("000"));
        assert_ne!(title_order("0"), title_order(""));
        assert_ne!(title_order("1 0"), title_order("10"));
        let items = [item("b", "Take 5", &[]), item("a", "Take 05", &[])];
        let usage = Usage::default();
        assert_eq!(keys(&home(&items, &usage, NOW).all), ["a", "b"]);
        assert_eq!(keys(&ranked("take", &items, &usage, NOW)), ["a", "b"]);
        assert_eq!(
            sorted(&["Take 05 a", "Take 5 b"]),
            ["Take 05 a", "Take 5 b"]
        );
    }

    #[test]
    fn matches_of_equal_score_go_by_their_numbers_too() {
        let titles = ["10 minute timer", "15 minute timer", "5 minute timer"];
        let items = titles.map(|title| action_item(title, title));
        let ranked = ranked("minute", &items, &Usage::default(), NOW);
        let ranked: Vec<_> = ranked.iter().map(|item| item.title.as_str()).collect();
        assert_eq!(ranked, [titles[2], titles[0], titles[1]]);
    }

    #[test]
    fn a_recent_open_outweighs_more_but_older_ones() {
        let items = [item("old", "Note A", &[]), item("new", "Note B", &[])];
        let mut usage = opened(&[("new", 2)]);
        for _ in 0..3 {
            usage.record("old", NOW - HALF_LIFE);
        }
        assert_eq!(keys(&ranked("note", &items, &usage, NOW)), ["new", "old"]);
        assert_eq!(keys(&home(&items, &usage, NOW).most_used), ["new", "old"]);
    }

    #[test]
    fn home_shows_up_to_eight_used_items_and_always_all() {
        let items: Vec<Item> = (0..10)
            .rev()
            .map(|n| item(&n.to_string(), &format!("App {n}"), &[]))
            .collect();
        let all: Vec<String> = (0..10).map(|n| n.to_string()).collect();
        for used in [0, 1, 8, 9] {
            let opens: Vec<(&str, u32)> = all[..used]
                .iter()
                .zip(1..)
                .map(|(key, count)| (key.as_str(), count))
                .collect();
            let home = home(&items, &opened(&opens), NOW);
            let mut expected = all[..used].to_vec();
            expected.reverse();
            expected.truncate(8);
            assert_eq!(keys(&home.most_used), expected, "{used} used");
            assert_eq!(keys(&home.all), all, "{used} used");
        }
    }

    #[test]
    fn an_action_goes_among_the_apps_by_score_then_usage_then_title() {
        let items = [
            item("app", "Timer", &[]),
            action_item("a", "Timer"),
            action_item("b", "Timer 5"),
            item("other", "My Timer", &[]),
        ];
        let order = |usage: &[(&str, u32)]| keys(&ranked("timer", &items, &opened(usage), NOW));
        let unused = ["action:a", "app", "action:b", "other"];
        assert_eq!(order(&[]), unused, "one title: by key");
        assert_eq!(order(&[("app", 1)])[..2], ["app", "action:a"]);
        assert_eq!(
            order(&[("app", 1), ("action:a", 2)])[..2],
            ["action:a", "app"]
        );
        assert_eq!(
            order(&[("other", 9)]),
            unused,
            "usage lifts no worse match, whatever its source"
        );
    }

    #[test]
    fn home_mixes_actions_into_the_most_used_only() {
        let apps = (0..5).map(|n| item(&n.to_string(), &format!("App {n}"), &[]));
        let actions = (0..5).map(|n| action_item(&n.to_string(), &format!("Action {n}")));
        let items: Vec<Item> = apps.zip(actions).flat_map(|(a, b)| [a, b]).collect();
        for used in [0, 1, 8, 9] {
            let opens: Vec<(&str, u32)> = items[..used]
                .iter()
                .zip(1..)
                .map(|(item, count)| (item.key.as_str(), count))
                .collect();
            let home = home(&items, &opened(&opens), NOW);
            let expected: Vec<&Item> = items[..used].iter().rev().take(8).collect();
            assert_eq!(home.most_used, expected, "{used} used");
            assert_eq!(keys(&home.all), ["0", "1", "2", "3", "4"], "{used} used");
        }
    }

    #[test]
    fn home_breaks_ties_by_title_and_leaves_out_what_is_gone_or_long_past() {
        let items = [
            item("b", "beta", &[]),
            item("a", "Alpha", &[]),
            item("past", "Past", &[]),
        ];
        let mut usage = opened(&[("a", 1), ("b", 1), ("gone", 5)]);
        usage.record("past", 0);
        let home = home(&items, &usage, NOW);
        assert_eq!(keys(&home.most_used), ["a", "b"]);
        assert_eq!(keys(&home.all), ["a", "b", "past"]);
        assert!(ranked("gone", &items, &usage, NOW).is_empty());
    }
}
