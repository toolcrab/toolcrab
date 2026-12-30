//! What one popover row shows, computed from an entry. Pure functions, no GPUI.

use std::path::PathBuf;

use toolcrab_platform::AppId;
use toolcrab_ui::i18n;

use crate::commands::{one_line, preview};
use crate::service::{Entry, EntryKind, Origin};

use super::secret_logic::shown_text;

/// The data of one row.
#[derive(Debug, Clone, PartialEq)]
pub struct Row {
    pub id: String,
    pub content: RowContent,
    pub pinned: bool,
    /// Relative age, e.g. `5 m`; empty when the time is unknown.
    pub age: String,
    /// The entry has formatting (it offers "without formatting").
    pub rich: bool,
    /// The app a text was copied in, when known ([`Entry::app`]).
    pub source_app: Option<AppId>,
    /// A likely password whose text is hidden now.
    pub masked: bool,
    /// Copied on select ([`Origin::Selection`]).
    pub selection: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub enum RowContent {
    /// One line of text.
    Text(String),
    /// One line holding the URL.
    Link(String),
    /// Thumbnail source (while the feature runs) and `W × H` when known.
    Image {
        path: Option<PathBuf>,
        size: Option<String>,
    },
    /// File names, comma-separated.
    Files(String),
}

/// The row for `entry`. `image_path` is the stored PNG of an image entry; `revealed`: the
/// window shows this likely password's text.
pub fn row(entry: &Entry, image_path: Option<PathBuf>, now: u64, revealed: bool) -> Row {
    let shown = || one_line(shown_text(entry, revealed).unwrap_or_default());
    let content = match &entry.kind {
        EntryKind::Text { .. } => RowContent::Text(shown()),
        EntryKind::Link { .. } => RowContent::Link(shown()),
        EntryKind::Image { width, height, .. } => RowContent::Image {
            path: image_path,
            size: width
                .zip(*height)
                .map(|(width, height)| i18n::pixels(width, height)),
        },
        EntryKind::Files { .. } => RowContent::Files(preview(&entry.kind)),
    };
    Row {
        id: entry.id.clone(),
        content,
        pinned: entry.pinned,
        age: relative_time(entry.created_at, now),
        rich: entry.has_rich(),
        source_app: entry.app().cloned(),
        masked: entry.is_likely_secret() && !revealed,
        selection: entry.origin == Some(Origin::Selection),
    }
}

const MINUTE: u64 = 60;
const HOUR: u64 = 60 * MINUTE;
const DAY: u64 = 24 * HOUR;

/// Age of `then` at `now` (both unix seconds): `now` under a minute (also for a time in the
/// future), then `N m`, `N h`, `N d` up to a week, then the date `YYYY-MM-DD` (UTC). An
/// unknown time (`0`) gives an empty string.
pub fn relative_time(then: u64, now: u64) -> String {
    if then == 0 {
        return String::new();
    }
    let age = now.saturating_sub(then);
    match age {
        _ if age < 7 * DAY => i18n::age(age),
        _ => date(then),
    }
}

/// `YYYY-MM-DD` of a unix time, in UTC (days-to-civil conversion by Howard Hinnant).
fn date(unix: u64) -> String {
    let days = (unix / DAY) as i64 + 719_468;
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
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02}")
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: u64 = 1_800_000_000;

    #[test]
    fn under_a_minute_is_now() {
        assert_eq!(relative_time(NOW, NOW), "now");
        assert_eq!(relative_time(NOW - 59, NOW), "now");
    }

    #[test]
    fn minutes_from_60_seconds_to_59_minutes() {
        assert_eq!(relative_time(NOW - 60, NOW), "1 m");
        assert_eq!(relative_time(NOW - 119, NOW), "1 m");
        assert_eq!(relative_time(NOW - 5 * 60, NOW), "5 m");
        assert_eq!(relative_time(NOW - (59 * 60 + 59), NOW), "59 m");
    }

    #[test]
    fn hours_from_60_minutes_to_23_hours() {
        assert_eq!(relative_time(NOW - 60 * 60, NOW), "1 h");
        assert_eq!(relative_time(NOW - 3 * HOUR, NOW), "3 h");
        assert_eq!(relative_time(NOW - (DAY - 1), NOW), "23 h");
    }

    #[test]
    fn days_from_24_hours_to_6_days() {
        assert_eq!(relative_time(NOW - DAY, NOW), "1 d");
        assert_eq!(relative_time(NOW - 2 * DAY, NOW), "2 d");
        assert_eq!(relative_time(NOW - (7 * DAY - 1), NOW), "6 d");
    }

    #[test]
    fn each_age_unit_reads_as_one_text_for_any_count() {
        for (key, unit) in [
            ("format.age.minutes", "m"),
            ("format.age.hours", "h"),
            ("format.age.days", "d"),
        ] {
            for count in [0, 1, 2, 59] {
                assert_eq!(
                    i18n::plural_in("en", key, count, &[]),
                    format!("{count} {unit}"),
                    "{key}"
                );
            }
        }
    }

    #[test]
    fn a_week_or_more_is_a_date() {
        // 1_800_000_000 = 2027-01-15 08:00 UTC.
        assert_eq!(relative_time(NOW - 7 * DAY, NOW), "2027-01-08");
        assert_eq!(relative_time(1_700_000_000, NOW), "2023-11-14");
    }

    #[test]
    fn date_conversion_at_known_points() {
        for (unix, want) in [
            (1, "1970-01-01"),
            (86_399, "1970-01-01"),
            (86_400, "1970-01-02"),
            (951_782_400, "2000-02-29"),
            (951_868_800, "2000-03-01"),
            (1_704_067_199, "2023-12-31"),
            (1_704_067_200, "2024-01-01"),
            (4_102_444_800, "2100-01-01"),
        ] {
            assert_eq!(date(unix), want, "{unix}");
        }
    }

    #[test]
    fn future_time_is_now() {
        assert_eq!(relative_time(NOW + 1, NOW), "now");
        assert_eq!(relative_time(NOW + 10 * DAY, NOW), "now");
    }

    #[test]
    fn unknown_time_is_empty() {
        assert_eq!(relative_time(0, NOW), "");
        assert_eq!(relative_time(0, 0), "");
    }

    fn entry(kind: EntryKind) -> Entry {
        Entry {
            id: "id-1".into(),
            kind,
            created_at: NOW - 90,
            pinned: true,
            source_app: None,
            rich: None,
            secret: None,
            origin: None,
        }
    }

    #[test]
    fn text_row_is_one_line_preview() {
        let row = row(
            &entry(EntryKind::Text {
                text: "  a\nb\tc  ".into(),
            }),
            None,
            NOW,
            false,
        );
        assert_eq!(
            row,
            Row {
                id: "id-1".into(),
                content: RowContent::Text("a b c".into()),
                pinned: true,
                age: "1 m".into(),
                rich: false,
                source_app: None,
                masked: false,
                selection: false,
            }
        );
    }

    #[test]
    fn only_a_copy_on_select_is_marked_as_selected() {
        let mut selected = entry(EntryKind::Text { text: "x".into() });
        assert!(!row(&selected, None, NOW, false).selection);
        selected.origin = Some(Origin::Selection);
        assert!(row(&selected, None, NOW, false).selection);
    }

    #[test]
    fn a_row_knows_whether_its_entry_has_formatting() {
        let mut formatted = entry(EntryKind::Text { text: "x".into() });
        assert!(!row(&formatted, None, NOW, false).rich);
        formatted.rich = Some(crate::service::RichFiles {
            rtf: None,
            html: Some("a.html".into()),
        });
        assert!(row(&formatted, None, NOW, false).rich);
        formatted.rich = Some(crate::service::RichFiles::default());
        assert!(
            !row(&formatted, None, NOW, false).rich,
            "an empty set is no formatting"
        );
    }

    #[test]
    fn long_text_row_is_cut_with_an_ellipsis() {
        let text = "ж".repeat(300);
        let RowContent::Text(line) =
            row(&entry(EntryKind::Text { text }), None, NOW, false).content
        else {
            panic!("not text");
        };
        assert_eq!(line.chars().count(), crate::commands::PREVIEW_CHARS + 1);
        assert!(line.ends_with('…'));
    }

    #[test]
    fn link_row_is_marked_as_link() {
        let row = row(
            &entry(EntryKind::Link {
                url: "https://a.b/c".into(),
            }),
            None,
            NOW,
            false,
        );
        assert_eq!(row.content, RowContent::Link("https://a.b/c".into()));
    }

    #[test]
    fn image_row_has_path_and_size() {
        let kind = EntryKind::Image {
            file: "x.png".into(),
            sha256: "h".into(),
            width: Some(640),
            height: Some(480),
        };
        let row = row(&entry(kind), Some(PathBuf::from("/i/x.png")), NOW, false);
        assert_eq!(
            row.content,
            RowContent::Image {
                path: Some(PathBuf::from("/i/x.png")),
                size: Some("640 × 480".into())
            }
        );
    }

    #[test]
    fn image_row_without_size_or_path() {
        for (width, height) in [(None, None), (Some(1), None), (None, Some(1))] {
            let kind = EntryKind::Image {
                file: "x.png".into(),
                sha256: "h".into(),
                width,
                height,
            };
            assert_eq!(
                row(&entry(kind), None, NOW, false).content,
                RowContent::Image {
                    path: None,
                    size: None
                },
                "{width:?} {height:?}"
            );
        }
    }

    #[test]
    fn files_row_lists_file_names() {
        let kind = EntryKind::Files {
            paths: vec!["/a/report.pdf".into(), "/b/фото.png".into()],
        };
        assert_eq!(
            row(&entry(kind), None, NOW, false).content,
            RowContent::Files("report.pdf, фото.png".into())
        );
    }

    #[test]
    fn a_likely_row_shows_the_mask_until_revealed() {
        let mut likely = entry(EntryKind::Text {
            text: "line one\nline two".into(),
        });
        likely.secret = Some(crate::service::SecretMark::Likely);
        let masked = row(&likely, None, NOW, false);
        assert_eq!(
            masked.content,
            RowContent::Text(crate::commands::MASK.into())
        );
        assert!(masked.masked);
        let shown = row(&likely, None, NOW, true);
        assert_eq!(shown.content, RowContent::Text("line one line two".into()));
        assert!(!shown.masked);
        likely.kind = EntryKind::Link {
            url: "https://a.b/?token=x".into(),
        };
        assert_eq!(
            row(&likely, None, NOW, false).content,
            RowContent::Link(crate::commands::MASK.into())
        );
        likely.secret = Some(crate::service::SecretMark::Kept);
        assert!(!row(&likely, None, NOW, false).masked);
    }
}
