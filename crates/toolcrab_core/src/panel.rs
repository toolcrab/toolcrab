//! Where a feature's floating panel opens, as its settings store it.

/// Where a panel opens; a feature stores it as its config word.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PanelPlace {
    #[default]
    BottomCentre,
    /// By the text caret of the app in front, read once as the panel's work starts; at the
    /// bottom centre where the caret is unknown.
    Caret,
}

impl PanelPlace {
    pub const ALL: [Self; 2] = [Self::BottomCentre, Self::Caret];

    /// The config word.
    pub fn as_config(self) -> &'static str {
        match self {
            Self::BottomCentre => "bottom_centre",
            Self::Caret => "caret",
        }
    }

    pub fn from_config(word: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|place| place.as_config() == word)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_panel_place_words_round_trip_and_bottom_centre_is_the_default() {
        for place in PanelPlace::ALL {
            assert_eq!(PanelPlace::from_config(place.as_config()), Some(place));
        }
        assert_eq!(PanelPlace::default(), PanelPlace::BottomCentre);
        assert_eq!(PanelPlace::from_config("Caret"), None, "words are exact");
        assert_eq!(PanelPlace::from_config(""), None);
    }
}
