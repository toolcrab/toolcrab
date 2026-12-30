//! What the error reports show to people: the About page's error group and the attention item,
//! as pure functions of the reports, so every case is testable without a window.

use toolcrab_ui::attention::{Item, Target, Tone};
use toolcrab_ui::{key, t, tn};

use super::{Filing, Report, issue_filing};

/// The attention source of the error reports.
pub const SOURCE: &str = "crash";
/// The summary's length in characters at most, so it stays one line.
pub const SUMMARY_MAX: usize = 160;

/// The About page's error group: the newest report and how many there are.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notice {
    pub newest: Report,
    /// The reports found, the newest included; at least 1.
    pub count: usize,
}

/// The group for `reports`; `None` without a report. The newest is the latest `time`; of equal
/// times the first in `reports` ([`super::pending`] lists them newest first).
pub fn notice(reports: &[Report]) -> Option<Notice> {
    let newest = reports.iter().rev().max_by_key(|report| report.time)?;
    Some(Notice {
        newest: newest.clone(),
        count: reports.len(),
    })
}

impl Notice {
    /// "location: message" on one line, cut to [`SUMMARY_MAX`] characters with "…".
    pub fn summary(&self) -> String {
        summary(&self.newest)
    }

    /// The GitHub issue form of the newest report and its details, with the lines of `log`.
    pub fn issue_filing(&self, log: &str) -> Filing {
        issue_filing(&self.newest, log)
    }

    /// "2 earlier reports"; `None` with one report.
    pub fn earlier_text(&self) -> Option<String> {
        let earlier = self.count.saturating_sub(1) as u64;
        (earlier > 0).then(|| tn!("settings.about.error.earlier", earlier))
    }

    /// "Dismiss" for one report, "Dismiss all" for several; both delete every shown report.
    pub fn dismiss_label(&self) -> String {
        if self.count > 1 {
            t!("settings.about.error.dismiss_all")
        } else {
            t!("settings.about.error.dismiss")
        }
    }
}

fn summary(report: &Report) -> String {
    let joined = if report.message.is_empty() {
        report.location.clone()
    } else {
        format!("{}: {}", report.location, report.message)
    };
    let line: String = joined
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    if line.chars().count() <= SUMMARY_MAX {
        return line;
    }
    let mut cut: String = line.chars().take(SUMMARY_MAX - 1).collect();
    cut.push('…');
    cut
}

/// The item while there is a report whose newest the About page has not shown in this run;
/// `seen`: the id of the newest report it showed.
pub fn attention_items(reports: &[Report], seen: Option<&str>) -> Vec<Item> {
    let unseen = notice(reports).is_some_and(|notice| seen != Some(notice.newest.id.as_str()));
    if !unseen {
        return Vec::new();
    }
    vec![Item {
        source: SOURCE,
        id: "crash.found",
        count: None,
        file: None,
        agent: None,
        tone: Tone::Warning,
        text: t!(key!("attention.crash.found")),
        target: Target::SettingsPage(crate::update::view::PAGE),
        activity: None,
        action: None,
        dismissible: true,
        version: None,
    }]
}

#[cfg(test)]
mod tests {
    use toolcrab_ui::i18n::{LANGUAGES, text_in};

    use super::*;

    fn report(id: &str, time: u64, message: &str) -> Report {
        Report {
            id: id.into(),
            path: format!("/tmp/{id}.txt").into(),
            time,
            version: "0.1.0".into(),
            os: "macOS 15.1 (aarch64)".into(),
            install: "app bundle".into(),
            thread: "worker".into(),
            location: "crates/toolcrab/src/x.rs:12:5".into(),
            message: message.into(),
            backtrace: String::new(),
        }
    }

    #[test]
    fn without_a_report_there_is_no_group_and_no_item() {
        assert_eq!(notice(&[]), None);
        assert!(attention_items(&[], None).is_empty());
        assert!(attention_items(&[], Some("10-1")).is_empty());
    }

    #[test]
    fn one_report_is_dismissed_alone_and_names_no_earlier_ones() {
        let one = notice(&[report("10-1", 10, "boom")]).unwrap();
        assert_eq!((one.newest.id.as_str(), one.count), ("10-1", 1));
        assert_eq!(one.summary(), "crates/toolcrab/src/x.rs:12:5: boom");
        assert_eq!(one.earlier_text(), None);
        assert_eq!(one.dismiss_label(), "Dismiss");
    }

    #[test]
    fn of_several_reports_the_newest_is_shown_and_all_are_dismissed() {
        let reports = [
            report("20-1", 20, "middle"),
            report("30-1", 30, "newest"),
            report("10-1", 10, "oldest"),
        ];
        let several = notice(&reports).unwrap();
        assert_eq!((several.newest.id.as_str(), several.count), ("30-1", 3));
        assert_eq!(several.earlier_text().as_deref(), Some("2 earlier reports"));
        assert_eq!(several.dismiss_label(), "Dismiss all");
        let two = notice(&reports[..2]).unwrap();
        assert_eq!(two.earlier_text().as_deref(), Some("1 earlier report"));
        let same_second = [report("30-1-2", 30, "second"), report("30-1", 30, "first")];
        assert_eq!(
            notice(&same_second).unwrap().newest.id,
            "30-1-2",
            "of equal times the first listed is the newest"
        );
    }

    #[test]
    fn the_summary_is_one_line_cut_at_the_limit_on_a_character() {
        let at_limit = "a".repeat(SUMMARY_MAX - "crates/toolcrab/src/x.rs:12:5: ".len());
        let fits = notice(&[report("1-1", 1, &at_limit)]).unwrap().summary();
        assert_eq!(fits.chars().count(), SUMMARY_MAX);
        assert!(!fits.ends_with('…'));
        let long = notice(&[report("1-1", 1, &"é".repeat(400))])
            .unwrap()
            .summary();
        assert_eq!(long.chars().count(), SUMMARY_MAX);
        assert!(long.ends_with("éé…"), "{long}");
        let lines = notice(&[report("1-1", 1, "first\nsecond\r\tthird")])
            .unwrap()
            .summary();
        assert_eq!(lines, "crates/toolcrab/src/x.rs:12:5: first second  third");
        let bare = notice(&[report("1-1", 1, "")]).unwrap().summary();
        assert_eq!(bare, "crates/toolcrab/src/x.rs:12:5");
    }

    #[test]
    fn the_issue_filing_is_the_newest_reports_and_its_link_is_the_blank_form() {
        let reports = [report("30-1", 30, "newest"), report("10-1", 10, "oldest")];
        let log = "2026-11-30T12:00:00Z WARN toolcrab: lost the tray";
        let filing = notice(&reports).unwrap().issue_filing(log);
        assert_eq!(filing, issue_filing(&reports[0], log));
        assert_eq!(
            filing.url,
            super::super::form_url(super::super::CRASH_TEMPLATE)
        );
        assert!(filing.details.contains("lost the tray"));
        assert!(filing.details.contains("newest") && !filing.details.contains("oldest"));
    }

    #[test]
    fn the_item_shows_until_the_newest_report_was_seen() {
        let reports = [report("30-1", 30, "newest"), report("10-1", 10, "oldest")];
        let items = attention_items(&reports, None);
        assert_eq!(items.len(), 1);
        let item = &items[0];
        assert_eq!((item.source, item.id), (SOURCE, "crash.found"));
        assert_eq!(item.tone, Tone::Warning);
        assert_eq!(item.target, Target::SettingsPage("about"));
        assert_eq!(
            item.text,
            "Toolcrab hit an error — see the report on the About page"
        );
        assert!(attention_items(&reports, Some("30-1")).is_empty());
        assert_eq!(
            attention_items(&reports, Some("10-1")).len(),
            1,
            "a report newer than the one seen brings the item back"
        );
    }

    #[test]
    fn every_error_report_text_reads_in_every_language() {
        let keys = [
            "settings.about.error.title",
            "settings.about.error.privacy",
            "settings.about.error.report",
            "settings.about.error.show",
            "settings.about.error.dismiss",
            "settings.about.error.dismiss_all",
            "settings.about.error.earlier.other",
            "attention.crash.found",
            "settings.about.log.title",
            "settings.about.log.description",
            "settings.about.log.show",
            "settings.about.log.open_folder",
            "settings.about.log.copy",
            "settings.about.log.copied",
            "settings.about.report.title",
            "settings.about.report.description",
            "settings.about.report.open",
            "settings.about.support.title",
            "settings.about.support.description",
            "settings.about.support.open",
        ];
        for language in LANGUAGES {
            for key in keys {
                let text = text_in(language.code, key, &[("count", &2)]);
                assert!(
                    !text.is_empty() && text != key,
                    "{key} in {}",
                    language.code
                );
                if language.code != "en" {
                    assert_ne!(
                        text,
                        text_in("en", key, &[("count", &2)]),
                        "{key} in {}",
                        language.code
                    );
                }
            }
        }
    }
}
