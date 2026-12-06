//! How long a finished timer stays in the list: the `[timer] keep_done` setting.

use std::time::Duration;

const HOUR: Duration = Duration::from_secs(60 * 60);

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum KeepDone {
    Hour,
    #[default]
    Day,
    Week,
    Forever,
}

impl KeepDone {
    pub const ALL: [Self; 4] = [Self::Hour, Self::Day, Self::Week, Self::Forever];

    /// The config word.
    pub fn as_config(self) -> &'static str {
        match self {
            Self::Hour => "1h",
            Self::Day => "1d",
            Self::Week => "7d",
            Self::Forever => "forever",
        }
    }

    pub fn from_config(word: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|keep| keep.as_config() == word)
    }

    /// How long after its end a finished timer goes; `None` for `Forever`.
    pub fn duration(self) -> Option<Duration> {
        match self {
            Self::Hour => Some(HOUR),
            Self::Day => Some(HOUR * 24),
            Self::Week => Some(HOUR * 24 * 7),
            Self::Forever => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_word_reads_back_and_others_are_unknown() {
        for keep in KeepDone::ALL {
            assert_eq!(KeepDone::from_config(keep.as_config()), Some(keep));
        }
        for word in ["", "1", "7", "24h", "1D", "never", " 1d"] {
            assert_eq!(KeepDone::from_config(word), None, "{word:?}");
        }
        assert_eq!(KeepDone::default(), KeepDone::Day);
    }

    #[test]
    fn the_periods_grow_and_forever_has_none() {
        assert_eq!(KeepDone::Hour.duration(), Some(Duration::from_secs(3600)));
        assert_eq!(KeepDone::Day.duration(), Some(Duration::from_secs(86_400)));
        assert_eq!(
            KeepDone::Week.duration(),
            Some(Duration::from_secs(604_800))
        );
        assert_eq!(KeepDone::Forever.duration(), None);
    }
}
