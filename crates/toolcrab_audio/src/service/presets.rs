//! The user's own equalizer presets (`EqChoice::Saved`): one list for all apps and the master,
//! its rules for names and its form in `volumes.json`. Pure logic.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use toolcrab_platform::equalizer::{BANDS, EqCurve, EqGains};

use super::points::EqPoints;
use super::volume::{EqChoice, EqSetting, curve_of_json, lenient_value};

/// The most presets the user can save; a longer list in the file is kept whole.
pub const MAX_PRESETS: usize = 12;

/// The longest name, in characters.
pub const MAX_NAME_CHARS: usize = 24;

/// What a preset plays: ten sliders or points, never both.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SavedCurve {
    /// Whole dB per band (`BAND_HZ` order), each within ±12.
    Bands([i8; BANDS]),
    /// The points of the curve; none is a flat one.
    Points(EqPoints),
}

impl SavedCurve {
    /// What `eq` plays; a built-in preset as its ten bands in whole dB.
    pub fn playing(eq: EqSetting) -> Self {
        match eq.choice {
            EqChoice::Points => Self::Points(eq.points),
            EqChoice::Saved(saved) => saved.curve,
            EqChoice::Preset(_) | EqChoice::Custom => Self::Bands(eq.bands()),
        }
    }

    /// The ten sliders; all zeros for points.
    pub fn bands(self) -> [i8; BANDS] {
        match self {
            Self::Bands(bands) => bands,
            Self::Points(_) => [0; BANDS],
        }
    }

    /// The points; none for ten sliders.
    pub fn points(self) -> EqPoints {
        match self {
            Self::Bands(_) => EqPoints::default(),
            Self::Points(points) => points,
        }
    }

    /// What the tap plays.
    pub fn curve(self) -> EqCurve {
        match self {
            Self::Bands(bands) => EqGains(bands.map(f32::from)).into(),
            Self::Points(points) => points.curve(),
        }
    }
}

/// A preset as an equalizer that uses it holds it: with its curve, so what plays is known
/// without the list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SavedEq {
    pub id: u32,
    pub curve: SavedCurve,
}

/// One preset of the list.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Preset {
    /// Never given to another preset in one run; an equalizer stores it as `saved:<id>`.
    pub id: u32,
    pub name: String,
    #[serde(flatten)]
    pub curve: SavedCurve,
}

impl Preset {
    /// The preset as the choice of an equalizer.
    pub fn saved(&self) -> SavedEq {
        SavedEq {
            id: self.id,
            curve: self.curve,
        }
    }

    /// The preset in `value`; `None` without an id, a valid name, or exactly one of `bands` and
    /// `points`.
    fn of_json(value: &Value) -> Option<Self> {
        let curve = match (value.get("bands"), value.get("points")) {
            (Some(bands), None) => SavedCurve::Bands(curve_of_json(bands)?),
            (None, Some(points)) if points.is_array() => {
                SavedCurve::Points(EqPoints::of_json(points))
            }
            _ => return None,
        };
        Some(Self {
            id: value["id"].as_u64()?.try_into().ok()?,
            name: clean(value["name"].as_str()?).ok()?,
            curve,
        })
    }
}

/// Why a preset is not saved or renamed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PresetError {
    /// Nothing but whitespace and invisible characters.
    Empty,
    /// Longer than `MAX_NAME_CHARS`.
    TooLong,
    /// A control character in the name.
    Control,
    /// Another preset has this name; its spelling.
    Taken(String),
    /// The name is one of the caller's reserved names.
    Reserved,
    /// `MAX_PRESETS` are saved already.
    Full,
    /// No preset has this id.
    Unknown,
}

/// Characters that draw nothing: zero-width ones, direction marks, the soft hyphen, the Hangul
/// filler. Not the variation selectors, which end many emoji.
fn is_invisible(c: char) -> bool {
    matches!(
        c,
        '\u{AD}'
            | '\u{61C}'
            | '\u{180E}'
            | '\u{200B}'..='\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2060}'..='\u{206F}'
            | '\u{3164}'
            | '\u{FEFF}'
    )
}

/// `name` without whitespace and invisible characters at its ends, with each run of whitespace
/// inside made one space.
fn clean(name: &str) -> Result<String, PresetError> {
    let name = name.trim_matches(|c: char| c.is_whitespace() || is_invisible(c));
    let name = name.split_whitespace().collect::<Vec<_>>().join(" ");
    if name.is_empty() {
        Err(PresetError::Empty)
    } else if name.chars().any(char::is_control) {
        Err(PresetError::Control)
    } else if name.chars().count() > MAX_NAME_CHARS {
        Err(PresetError::TooLong)
    } else {
        Ok(name)
    }
}

/// The form names are compared in: upper case first, so `ß` is `ss`, `ς` is `σ` and `ı` is `i`.
/// The Turkish `İ` stays different from `i`.
fn fold(name: &str) -> String {
    name.to_uppercase().to_lowercase()
}

/// The user's presets in the order they were made; ids and names (ignoring case) are unique.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Presets {
    list: Vec<Preset>,
    /// The highest id ever in this list: a new preset gets a higher one, so an undo never meets
    /// a deleted preset's id on another preset. Only after `u32::MAX` can a free id come back.
    last_id: u32,
}

impl Presets {
    /// The presets in the order they were made.
    pub fn list(&self) -> &[Preset] {
        &self.list
    }

    /// No presets: the file is written without the key then.
    pub(super) fn is_empty(&self) -> bool {
        self.list.is_empty()
    }

    /// This list, read from the file again, with no id free that `earlier` in this run gave.
    pub(super) fn after(mut self, earlier: &Self) -> Self {
        self.last_id = self.last_id.max(earlier.last_id);
        self
    }

    /// The preset with this id; `None` once it is deleted.
    pub fn get(&self, id: u32) -> Option<&Preset> {
        self.list.iter().find(|preset| preset.id == id)
    }

    /// The preset named `name` (cleaned, ignoring case).
    pub fn by_name(&self, name: &str) -> Option<&Preset> {
        let wanted = fold(&clean(name).ok()?);
        self.list.iter().find(|preset| fold(&preset.name) == wanted)
    }

    /// Adds a preset. `reserved` are names no preset may take (ignoring case): the ids commands
    /// use and the labels on screen. A taken name is told before a full list, since replacing
    /// that preset is still possible.
    pub fn save(
        &mut self,
        name: &str,
        curve: SavedCurve,
        reserved: &[String],
    ) -> Result<SavedEq, PresetError> {
        let name = self.free_name(name, None, reserved)?;
        if self.list.len() >= MAX_PRESETS {
            return Err(PresetError::Full);
        }
        let preset = Preset {
            id: self.next_id(),
            name,
            curve,
        };
        let saved = preset.saved();
        self.add(preset);
        Ok(saved)
    }

    /// Gives the preset `id` another curve; its id, name and place stay. `None`: no such preset.
    pub fn replace(&mut self, id: u32, curve: SavedCurve) -> Option<SavedEq> {
        let index = self.position(id)?;
        let preset = &mut self.list[index];
        preset.curve = curve;
        Some(preset.saved())
    }

    /// Renames the preset `id`; its own name in another case is free to it. `reserved` as in
    /// `save`.
    pub fn rename(&mut self, id: u32, name: &str, reserved: &[String]) -> Result<(), PresetError> {
        let index = self.position(id).ok_or(PresetError::Unknown)?;
        self.list[index].name = self.free_name(name, Some(id), reserved)?;
        Ok(())
    }

    /// Takes the preset `id` out of the list. `None`: no such preset.
    pub fn remove(&mut self, id: u32) -> Option<Preset> {
        let index = self.position(id)?;
        Some(self.list.remove(index))
    }

    /// `choice` with the curve this list has for it; `None` for a saved preset it does not have.
    pub fn resolve(&self, choice: EqChoice) -> Option<EqChoice> {
        match choice {
            EqChoice::Saved(saved) => self.get(saved.id).map(|preset| preset.saved().into()),
            choice => Some(choice),
        }
    }

    fn position(&self, id: u32) -> Option<usize> {
        self.list.iter().position(|preset| preset.id == id)
    }

    /// `name` cleaned, when the preset `own` (or a new one) may have it.
    fn free_name(
        &self,
        name: &str,
        own: Option<u32>,
        reserved: &[String],
    ) -> Result<String, PresetError> {
        let name = clean(name)?;
        match self.by_name(&name) {
            Some(preset) if Some(preset.id) == own => Ok(name),
            Some(preset) => Err(PresetError::Taken(preset.name.clone())),
            None if reserved.iter().any(|other| fold(other) == fold(&name)) => {
                Err(PresetError::Reserved)
            }
            None => Ok(name),
        }
    }

    fn next_id(&self) -> u32 {
        // Only a file written by hand has the last id; then the lowest free one serves.
        self.last_id.checked_add(1).unwrap_or_else(|| {
            (1..u32::MAX)
                .find(|id| self.get(*id).is_none())
                .unwrap_or_default()
        })
    }

    fn add(&mut self, preset: Preset) {
        self.last_id = self.last_id.max(preset.id);
        self.list.push(preset);
    }
}

impl Serialize for Presets {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.list.serialize(serializer)
    }
}

/// Read leniently: a bad entry, a repeated id and a repeated name are left out, anything but a
/// list is no presets.
impl<'de> Deserialize<'de> for Presets {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = lenient_value(deserializer)?;
        let mut presets = Self::default();
        for preset in value
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Preset::of_json)
        {
            if presets.get(preset.id).is_none() && presets.by_name(&preset.name).is_none() {
                presets.add(preset);
            }
        }
        Ok(presets)
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::service::points::tests::points;
    use toolcrab_platform::equalizer::EqPreset;

    const NIGHT: SavedCurve = SavedCurve::Bands([-3, 4, 0, 0, 0, 12, -12, 0, 1, 2]);

    pub(crate) fn desk() -> SavedCurve {
        SavedCurve::Points(points(&[(100.0, 3.0), (2500.0, -4.5)]))
    }

    /// "Night" (ten sliders, id 1) and "Desk" (points, id 2).
    pub(crate) fn night_and_desk() -> Presets {
        let mut presets = Presets::default();
        assert_eq!(presets.save("Night", NIGHT, &[]).unwrap().id, 1);
        assert_eq!(presets.save("Desk", desk(), &[]).unwrap().id, 2);
        presets
    }

    fn full(count: usize) -> Presets {
        let list: Vec<_> = (1..=count)
            .map(|id| serde_json::json!({"id": id, "name": format!("P{id}"), "points": []}))
            .collect();
        read(&serde_json::to_string(&list).unwrap())
    }

    fn read(text: &str) -> Presets {
        serde_json::from_str(text).unwrap()
    }

    fn names(presets: &Presets) -> Vec<(u32, &str)> {
        let list = presets.list().iter();
        list.map(|preset| (preset.id, preset.name.as_str()))
            .collect()
    }

    #[test]
    fn a_name_has_1_to_24_characters_not_bytes_and_single_spaces() {
        let ok = |name: &str| Ok(name.to_string());
        for (name, kept) in [
            ("", Err(PresetError::Empty)),
            (" \t\n\u{a0}", Err(PresetError::Empty)),
            ("a", ok("a")),
            ("  Late \t\n  night ", ok("Late night")),
            (&"x".repeat(24), ok(&"x".repeat(24))),
            (&format!(" {} ", "x".repeat(24)), ok(&"x".repeat(24))),
            (&"x".repeat(25), Err(PresetError::TooLong)),
            (&"ї".repeat(24), ok(&"ї".repeat(24))),
            (&"ї".repeat(25), Err(PresetError::TooLong)),
            (&"🎧".repeat(24), ok(&"🎧".repeat(24))),
            (&"🎧".repeat(25), Err(PresetError::TooLong)),
            ("a\u{7}b", Err(PresetError::Control)),
            ("\u{7f}", Err(PresetError::Control)),
            (&"\u{0}".repeat(25), Err(PresetError::Control)),
        ] {
            let mut presets = Presets::default();
            let saved = presets.save(name, NIGHT, &[]).map(|saved| saved.id);
            assert_eq!(saved, kept.clone().map(|_| 1), "{name:?}");
            let listed: Vec<_> = kept.iter().map(|name| (1, name.as_str())).collect();
            assert_eq!(names(&presets), listed, "{name:?}");
        }
    }

    #[test]
    fn invisible_characters_are_no_name_and_are_trimmed_only_at_the_ends() {
        let kept = |name: &str| clean(name).map(|name| name.escape_unicode().to_string());
        let same = |name: &str| Ok(name.escape_unicode().to_string());
        for blank in [
            "\u{200B}", "\u{200C}", "\u{200D}", "\u{2060}", "\u{FEFF}", "\u{AD}", "\u{3164}",
        ] {
            assert_eq!(kept(blank), Err(PresetError::Empty), "{blank:?}");
            let mixed = format!(" {blank} \u{200B}\t{blank}");
            assert_eq!(kept(&mixed), Err(PresetError::Empty), "{mixed:?}");
            let around = format!("{blank} Night \u{200B}{blank}");
            assert_eq!(kept(&around), same("Night"), "{around:?}");
        }
        assert_eq!(kept("\u{200B}Night\u{200B}"), same("Night"));
        let longest = "x".repeat(24);
        assert_eq!(kept(&format!("\u{200B}{longest}\u{AD}")), same(&longest));
        for whole in [
            "My \u{1F469}\u{200D}\u{1F680} mix",
            "\u{1F469}\u{200D}\u{1F680}",
            "\u{2764}\u{FE0F}",
        ] {
            assert_eq!(kept(whole), same(whole), "{whole:?}");
        }
        assert_eq!(kept("\u{200B}\u{7}"), Err(PresetError::Control));
    }

    #[test]
    fn names_of_other_alphabets_match_in_any_case() {
        for (name, other, one_name) in [
            ("Straße", "STRASSE", true),
            ("ΣΑΣ", "σασ", true),
            ("ΣΑΣ", "σας", true),
            ("IŞIK", "ışık", true),
            ("Мой", "МОЙ", true),
            ("Night", "nIGHT", true),
            ("Straße", "Strase", false),
            ("Мой", "Мои", false),
        ] {
            for (name, other) in [(name, other), (other, name)] {
                let mut presets = Presets::default();
                presets.save(name, NIGHT, &[]).unwrap();
                let saved = presets.save(other, NIGHT, &[]).map(|saved| saved.id);
                let taken = Err(PresetError::Taken(name.into()));
                assert_eq!(
                    saved,
                    if one_name { taken } else { Ok(2) },
                    "{name} {other}"
                );
            }
        }
    }

    #[test]
    fn a_name_is_taken_whatever_its_case_and_spaces() {
        let mut presets = Presets::default();
        for name in ["Late Night", "Ніч"] {
            presets.save(name, NIGHT, &[]).unwrap();
        }
        let before = presets.clone();
        for (name, taken) in [
            ("late night", "Late Night"),
            (" LATE   NIGHT ", "Late Night"),
            ("НІЧ", "Ніч"),
        ] {
            let refused = Err(PresetError::Taken(taken.into()));
            assert_eq!(presets.save(name, desk(), &[]), refused, "{name}");
            assert_eq!(presets.by_name(name).unwrap().name, taken);
        }
        assert_eq!(presets, before, "a refused name changes nothing");
        assert_eq!(presets.by_name("LateNight"), None);
        assert_eq!(presets.by_name(""), None);
        assert_eq!(presets.save("LateNight", desk(), &[]).unwrap().id, 3);
    }

    #[test]
    fn every_reserved_name_is_refused_in_any_case() {
        let ids = EqChoice::ids().into_iter().chain(["default", "saved"]);
        let reserved: Vec<String> = ids
            .chain(["Свій", "Bass boost"])
            .map(String::from)
            .collect();
        let mut presets = night_and_desk();
        let before = presets.clone();
        for name in &reserved {
            for name in [name.to_uppercase(), format!(" {name} ")] {
                let refused = Err(PresetError::Reserved);
                assert_eq!(presets.save(&name, NIGHT, &reserved), refused, "{name}");
                assert_eq!(
                    presets.rename(1, &name, &reserved),
                    Err(PresetError::Reserved)
                );
            }
        }
        assert_eq!(presets, before);
        assert!(presets.save("Rocks", NIGHT, &reserved).is_ok());
        assert!(
            presets.save("Rock", NIGHT, &[]).is_ok(),
            "only the caller's"
        );
        assert_eq!(
            presets.save("rock", NIGHT, &reserved),
            Err(PresetError::Taken("Rock".into())),
            "a preset that has the name can still be replaced"
        );
    }

    #[test]
    fn the_twelfth_preset_is_the_last_and_a_longer_list_is_kept() {
        let mut presets = full(11);
        assert_eq!(presets.save("Twelfth", NIGHT, &[]).unwrap().id, 12);
        for mut presets in [presets, full(12), full(13)] {
            let before = presets.clone();
            assert_eq!(presets.save("More", NIGHT, &[]), Err(PresetError::Full));
            let taken = PresetError::Taken("P1".into());
            assert_eq!(presets.save("p1", NIGHT, &[]), Err(taken), "told first");
            assert_eq!(presets, before);
            assert!(presets.replace(1, NIGHT).is_some());
            assert_eq!(presets.rename(1, "More", &[]), Ok(()));
        }
        let mut long = full(13);
        assert_eq!(long.list().len(), 13);
        long.remove(1);
        assert_eq!(long.save("More", NIGHT, &[]), Err(PresetError::Full));
        long.remove(2);
        assert_eq!(long.save("More", NIGHT, &[]).unwrap().id, 14);
    }

    #[test]
    fn a_replaced_preset_keeps_its_id_name_and_place() {
        let mut presets = night_and_desk();
        let saved = SavedEq {
            id: 1,
            curve: desk(),
        };
        assert_eq!(presets.replace(1, desk()), Some(saved));
        assert_eq!(names(&presets), [(1, "Night"), (2, "Desk")]);
        assert_eq!(presets.get(1).unwrap().curve, desk());
        let before = presets.clone();
        assert_eq!(presets.replace(3, NIGHT), None);
        assert_eq!(presets, before);
    }

    #[test]
    fn a_rename_changes_only_the_name_and_its_own_name_is_free() {
        let mut presets = night_and_desk();
        assert_eq!(presets.rename(1, " NIGHT ", &["night".into()]), Ok(()));
        assert_eq!(names(&presets), [(1, "NIGHT"), (2, "Desk")]);
        assert_eq!(presets.get(1).unwrap().curve, NIGHT);
        let before = presets.clone();
        for (id, name, refused) in [
            (1, "desk", PresetError::Taken("Desk".into())),
            (1, " ", PresetError::Empty),
            (3, "Free", PresetError::Unknown),
            (3, "Desk", PresetError::Unknown),
        ] {
            assert_eq!(presets.rename(id, name, &[]), Err(refused), "{id} {name}");
        }
        assert_eq!(presets, before);
        assert_eq!(presets.rename(2, "Evening", &[]), Ok(()));
        assert_eq!(names(&presets), [(1, "NIGHT"), (2, "Evening")]);
    }

    #[test]
    fn a_removed_id_is_not_given_again() {
        let mut presets = night_and_desk();
        assert_eq!(presets.remove(3), None);
        assert_eq!(presets.remove(2).unwrap().name, "Desk");
        assert_eq!(presets.remove(2), None);
        assert_eq!(names(&presets), [(1, "Night")]);
        assert_eq!(presets.save("Desk", desk(), &[]).unwrap().id, 3);
        presets.remove(1);
        presets.remove(3);
        assert!(presets.is_empty());
        assert_eq!(presets.save("Night", NIGHT, &[]).unwrap().id, 4);
        let mut read = read(r#"[{"id":9,"name":"A","points":[]},{"id":4,"name":"B","points":[]}]"#);
        assert_eq!(
            read.save("C", NIGHT, &[]).unwrap().id,
            10,
            "above the highest"
        );
    }

    #[test]
    fn after_the_highest_possible_id_a_free_one_is_taken() {
        let list = format!(
            r#"[{{"id":1,"name":"A","points":[]}},{{"id":{},"name":"B","points":[]}}]"#,
            u32::MAX
        );
        let mut presets = read(&list);
        assert_eq!(presets.list().len(), 2);
        assert_eq!(presets.save("C", NIGHT, &[]).unwrap().id, 2);
        assert_eq!(presets.save("D", NIGHT, &[]).unwrap().id, 3);
    }

    #[test]
    fn both_kinds_are_written_and_read_back() {
        let presets = night_and_desk();
        let json = serde_json::to_value(&presets).unwrap();
        assert_eq!(
            json,
            serde_json::json!([
                {"id": 1, "name": "Night", "bands": [-3, 4, 0, 0, 0, 12, -12, 0, 1, 2]},
                {"id": 2, "name": "Desk", "points": [
                    {"hz": 100, "db": 3.0, "q": 1.0, "kind": "peak"},
                    {"hz": 2500, "db": -4.5, "q": 1.0, "kind": "peak"},
                ]},
            ])
        );
        assert_eq!(read(&json.to_string()), presets);
    }

    #[test]
    fn a_bad_entry_drops_only_itself() {
        let zeros = "[0,0,0,0,0,0,0,0,0,0]";
        for bad in [
            "null".to_string(),
            "7".into(),
            "[]".into(),
            "{}".into(),
            format!(r#"{{"name":"X","bands":{zeros}}}"#),
            format!(r#"{{"id":-1,"name":"X","bands":{zeros}}}"#),
            format!(r#"{{"id":1.5,"name":"X","bands":{zeros}}}"#),
            format!(r#"{{"id":4294967296,"name":"X","bands":{zeros}}}"#),
            format!(r#"{{"id":"7","name":"X","bands":{zeros}}}"#),
            format!(r#"{{"id":7,"bands":{zeros}}}"#),
            format!(r#"{{"id":7,"name":7,"bands":{zeros}}}"#),
            format!(r#"{{"id":7,"name":" ","bands":{zeros}}}"#),
            format!(r#"{{"id":7,"name":"{}","bands":{zeros}}}"#, "x".repeat(25)),
            r#"{"id":7,"name":"X"}"#.into(),
            r#"{"id":7,"name":"X","bands":[0,0,0,0,0,0,0,0,0]}"#.into(),
            r#"{"id":7,"name":"X","bands":[0,0,0,0,0,0,0,0,0,0,0]}"#.into(),
            r#"{"id":7,"name":"X","bands":[0,0,0,0,"1",0,0,0,0,0]}"#.into(),
            r#"{"id":7,"name":"X","points":{"hz":100,"db":1}}"#.into(),
            format!(r#"{{"id":7,"name":"X","bands":{zeros},"points":[]}}"#),
            format!(r#"{{"id":1,"name":"Same id","bands":{zeros}}}"#),
            format!(r#"{{"id":7,"name":" nIGHT ","bands":{zeros}}}"#),
        ] {
            let text = format!(
                r#"[{{"id":1,"name":"Night","bands":{zeros}}},{bad},{{"id":8,"name":"Last","points":[]}}]"#
            );
            assert_eq!(names(&read(&text)), [(1, "Night"), (8, "Last")], "{bad}");
        }
        for not_a_list in ["null", "7", r#""x""#, "{}", r#"{"id":1}"#] {
            assert!(read(not_a_list).is_empty(), "{not_a_list}");
        }
    }

    #[test]
    fn stored_values_are_brought_into_range_and_names_are_cleaned() {
        let presets = read(
            r#"[{"id":3,"name":"  A   b ","bands":[99,-99,1.6,1e999,-1e999,0,0,0,0,0],"new":1},
                {"id":4,"name":"C","points":[{"hz":100,"db":1e999},null,{"hz":1e999,"db":2}]}]"#,
        );
        assert_eq!(names(&presets), [(3, "A b"), (4, "C")]);
        assert_eq!(
            presets.get(3).unwrap().curve.bands(),
            [12, -12, 2, 12, -12, 0, 0, 0, 0, 0]
        );
        let slots = presets.get(4).unwrap().curve.points().0;
        let bands = slots.map(|point| point.map(|point| (point.band().hz, point.band().db)));
        assert_eq!(
            bands[..3],
            [Some((100.0, 12.0)), None, Some((20_000.0, 2.0))]
        );
        assert_eq!(bands[3..], [None; BANDS - 3]);
    }

    #[test]
    fn what_plays_is_saved_as_sliders_or_points_and_not_what_is_only_kept() {
        let kept = EqSetting::default()
            .with_points(points(&[(1000.0, 6.0)]))
            .with_curve([5; BANDS]);
        assert_eq!(SavedCurve::playing(kept), SavedCurve::Bands([5; BANDS]));
        let rock = SavedCurve::playing(kept.with_choice(EqPreset::Rock));
        assert_eq!(rock.bands()[..4], [5, 4, 3, 1]);
        assert_eq!(rock.points(), EqPoints::default());
        assert_eq!(
            SavedCurve::playing(kept.with_choice(EqChoice::Points)),
            SavedCurve::Points(kept.points)
        );
        for curve in [NIGHT, desk()] {
            let playing = kept.with_choice(SavedEq { id: 1, curve });
            assert_eq!(SavedCurve::playing(playing), curve);
        }
    }

    #[test]
    fn a_saved_choice_gets_the_curve_of_the_list_and_an_unknown_one_none() {
        let presets = night_and_desk();
        let saved = |id, curve| EqChoice::Saved(SavedEq { id, curve });
        assert_eq!(presets.resolve(saved(2, NIGHT)), Some(saved(2, desk())));
        assert_eq!(presets.resolve(saved(3, NIGHT)), None);
        for own in [EqPreset::Rock.into(), EqChoice::Custom, EqChoice::Points] {
            assert_eq!(presets.resolve(own), Some(own));
        }
    }
}
