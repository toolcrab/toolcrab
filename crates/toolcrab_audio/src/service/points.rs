//! The points of an equalizer (`EqChoice::Points`): one stored point, the list of them, and
//! their forms in `volumes.json`, in command arguments and on the audio thread. Pure logic.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use toolcrab_platform::equalizer::{BANDS, BandKind, EqBand, EqCurve, MAX_BAND_DB, MAX_HZ, MIN_HZ};

use super::volume::lenient_value;

/// The Q of a point given without one (a shelf takes its steepest instead).
const DEFAULT_Q: f32 = 1.0;

/// The kinds a point can have.
const KINDS: [BandKind; 3] = [BandKind::Peak, BandKind::LowShelf, BandKind::HighShelf];

/// The ids of the kinds a point can have.
pub fn kind_ids() -> [&'static str; 3] {
    KINDS.map(kind_id)
}

/// The id of a kind, for settings and commands.
fn kind_id(kind: BandKind) -> &'static str {
    match kind {
        BandKind::Peak => "peak",
        BandKind::LowShelf => "low_shelf",
        BandKind::HighShelf => "high_shelf",
    }
}

fn kind_from_id(id: &str) -> Result<BandKind, String> {
    KINDS
        .into_iter()
        .find(|kind| kind_id(*kind) == id)
        .ok_or_else(|| {
            format!(
                "unknown `kind` {id:?}; use one of: {}",
                kind_ids().join(", ")
            )
        })
}

/// One point: always within the ranges of `EqBand::clamped` (a shelf's Q up to one rounding
/// step above), on whole Hz, half dB and hundredths of Q.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EqPoint {
    kind: BandKind,
    hz: u16,
    half_db: i8,
    q_hundredths: u16,
}

impl EqPoint {
    /// `band` clamped, then rounded to the steps of a point; `None` when a value is not finite.
    pub fn new(band: EqBand) -> Option<Self> {
        let band = band.clamped()?;
        Some(Self {
            kind: band.kind,
            hz: band.hz.round() as u16,
            half_db: (band.db * 2.0).round() as i8,
            q_hundredths: hundredths(band.q),
        })
    }

    /// As `new`, but a value outside its range is an error that names the range.
    pub fn checked(band: EqBand) -> Result<Self, String> {
        let not_finite = || "`hz`, `db` and `q` must be finite numbers".to_string();
        let clamped = band.clamped().ok_or_else(not_finite)?;
        if band.hz != clamped.hz {
            return Err(format!("`hz` must be {MIN_HZ} to {MAX_HZ}"));
        }
        if band.db != clamped.db {
            return Err(format!("`db` must be -{MAX_BAND_DB} to {MAX_BAND_DB}"));
        }
        // Compared as stored: the steepest shelf, 1/√2, is offered as 0.71.
        if hundredths(band.q) != hundredths(clamped.q) {
            let limit = |q| f32::from(hundredths(clamped_q(band.kind, q))) / 100.0;
            return Err(format!(
                "`q` must be {} to {} for `kind` `{}`",
                limit(f32::MIN),
                limit(f32::MAX),
                kind_id(band.kind)
            ));
        }
        Self::new(band).ok_or_else(not_finite)
    }

    /// The values of the point as a band. A shelf's Q may lie a rounding step above
    /// `MAX_SHELF_Q`; `EqPoints::curve` brings it back.
    pub fn band(self) -> EqBand {
        EqBand {
            kind: self.kind,
            hz: f32::from(self.hz),
            db: f32::from(self.half_db) / 2.0,
            q: f32::from(self.q_hundredths) / 100.0,
        }
    }

    /// `{hz, db, q, kind}`, as in the file and in command results.
    pub fn to_json(self) -> Value {
        json!({
            "hz": self.hz,
            "db": f64::from(self.half_db) / 2.0,
            "q": f64::from(self.q_hundredths) / 100.0,
            "kind": kind_id(self.kind),
        })
    }
}

fn hundredths(q: f32) -> u16 {
    (q * 100.0).round() as u16
}

/// `q` within the range of `kind`.
fn clamped_q(kind: BandKind, q: f32) -> f32 {
    let band = EqBand {
        kind,
        hz: MIN_HZ,
        db: 0.0,
        q,
    };
    band.clamped().map_or(DEFAULT_Q, |band| band.q)
}

/// `number` as f32; beyond it the f32 limit of its sign, so that it is out of range like any
/// other large number and not infinite. NaN stays.
fn within_f32(number: f64) -> f32 {
    number.clamp(f32::MIN.into(), f32::MAX.into()) as f32
}

/// The band `{hz, db, q, kind}` names, its values not checked yet; `q` and `kind` may be left
/// out (1, a shelf's steepest, and `peak`). Other keys are ignored.
pub fn band_of_json(value: &Value) -> Result<EqBand, String> {
    let number = |key: &str| {
        let number = value[key].as_f64().map(within_f32);
        number.ok_or_else(|| format!("`{key}` must be a number"))
    };
    let given = |key: &str| value.get(key).is_some_and(|value| !value.is_null());
    if !value.is_object() {
        return Err("a point is an object with `hz` and `db`".to_string());
    }
    let kind = if given("kind") {
        let id = value["kind"].as_str().ok_or("`kind` must be a string")?;
        kind_from_id(id)?
    } else {
        BandKind::Peak
    };
    Ok(EqBand {
        kind,
        hz: number("hz")?,
        db: number("db")?,
        q: if given("q") {
            number("q")?
        } else {
            clamped_q(kind, DEFAULT_Q)
        },
    })
}

/// The band `hz:db[:q[:kind]]` names, as `band_of_json`.
pub fn band_of_text(text: &str) -> Result<EqBand, String> {
    let parts: Vec<&str> = text.split(':').map(str::trim).collect();
    let (hz, db, rest) = match parts[..] {
        [hz, db, ref rest @ ..] if rest.len() <= 2 => (hz, db, rest),
        _ => return Err(format!("{text:?} is not `hz:db[:q[:kind]]`")),
    };
    let number = |key: &str, word: &str| {
        word.parse()
            .map(within_f32)
            .map_err(|_| format!("`{key}` must be a number, not {word:?}"))
    };
    let kind = rest
        .get(1)
        .map_or(Ok(BandKind::Peak), |id| kind_from_id(id))?;
    Ok(EqBand {
        kind,
        hz: number("hz", hz)?,
        db: number("db", db)?,
        q: match rest.first() {
            Some(q) => number("q", q)?,
            None => clamped_q(kind, DEFAULT_Q),
        },
    })
}

/// The points of one equalizer in any order, `None` for an unused slot. A point keeps its slot
/// while it or another one changes: the tap glides each slot by itself, so sorting or closing a
/// gap would be heard. In the file a list, `null` for a gap; read leniently (a bad point
/// leaves its slot unused, a number out of range is brought into it however large, entries after
/// `BANDS` are cut, anything but a list is no points).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct EqPoints(pub [Option<EqPoint>; BANDS]);

impl EqPoints {
    /// `points` in the first slots; `None` when there are more than `BANDS`.
    pub fn of(points: &[EqPoint]) -> Option<Self> {
        (points.len() <= BANDS).then(|| Self(std::array::from_fn(|slot| points.get(slot).copied())))
    }

    /// `curve`'s bands as points, each in its slot; one that is not finite leaves it unused.
    pub fn from_curve(curve: &EqCurve) -> Self {
        Self(curve.bands.map(|band| band.and_then(EqPoint::new)))
    }

    pub fn is_empty(&self) -> bool {
        self.0.iter().all(Option::is_none)
    }

    /// What the tap plays: each point in its slot.
    pub fn curve(&self) -> EqCurve {
        EqCurve {
            bands: self.0.map(|point| point.map(EqPoint::band)),
        }
        .clamped()
    }

    /// The points an output at `sample_rate` Hz plays and those its filter leaves out
    /// (`EqBand::plays_at`), each in its slot; an unknown rate leaves out none.
    pub fn split_at_rate(&self, sample_rate: Option<f32>) -> (Self, Self) {
        let plays = self.curve().bands.map(|band| {
            band.is_some_and(|band| sample_rate.is_none_or(|rate| band.plays_at(rate)))
        });
        let only = |wanted: bool| {
            Self(std::array::from_fn(|slot| {
                self.0[slot].filter(|_| plays[slot] == wanted)
            }))
        };
        (only(true), only(false))
    }

    /// The points of the list `value`, read leniently (see `EqPoints`).
    pub(super) fn of_json(value: &Value) -> Self {
        let point = |value: &Value| band_of_json(value).ok().and_then(EqPoint::new);
        Self(std::array::from_fn(|slot| value.get(slot).and_then(point)))
    }

    /// The points without the unused slots, for command results.
    pub fn to_json(self) -> Value {
        self.0.into_iter().flatten().map(EqPoint::to_json).collect()
    }
}

impl Serialize for EqPoints {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let used = self.0.iter().rposition(Option::is_some);
        let slots = &self.0[..used.map_or(0, |last| last + 1)];
        serializer.collect_seq(slots.iter().map(|point| point.map(EqPoint::to_json)))
    }
}

impl<'de> Deserialize<'de> for EqPoints {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        lenient_value(deserializer).map(|value| Self::of_json(&value))
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use toolcrab_platform::equalizer::{MAX_Q, MAX_SHELF_Q, MIN_Q};

    fn peak(hz: f32, db: f32, q: f32) -> EqBand {
        EqBand {
            kind: BandKind::Peak,
            hz,
            db,
            q,
        }
    }

    fn shelf(q: f32) -> EqBand {
        EqBand {
            kind: BandKind::LowShelf,
            ..peak(100.0, 3.0, q)
        }
    }

    /// Peaks of Q 1 at each (Hz, dB), in the first slots.
    pub(crate) fn points(values: &[(f32, f32)]) -> EqPoints {
        let points = values
            .iter()
            .map(|&(hz, db)| EqPoint::new(peak(hz, db, 1.0)).unwrap());
        EqPoints::of(&points.collect::<Vec<_>>()).unwrap()
    }

    fn values(band: EqBand) -> (f32, f32, f32) {
        let band = EqPoint::new(band).unwrap().band();
        (band.hz, band.db, band.q)
    }

    #[test]
    fn a_point_is_clamped_and_rounded_to_its_steps() {
        for (given, kept) in [
            (20.0, 20.0),
            (19.0, 20.0),
            (20_000.0, 20_000.0),
            (20_001.0, 20_000.0),
            (99.4, 99.0),
            (99.5, 100.0),
            (-5.0, 20.0),
        ] {
            assert_eq!(values(peak(given, 0.0, 1.0)).0, kept, "{given} Hz");
        }
        for (given, kept) in [
            (0.24, 0.0),
            (0.25, 0.5),
            (0.26, 0.5),
            (-0.24, 0.0),
            (-0.25, -0.5),
            (3.3, 3.5),
            (12.0, 12.0),
            (12.5, 12.0),
            (-12.0, -12.0),
            (-12.5, -12.0),
        ] {
            assert_eq!(values(peak(1000.0, given, 1.0)).1, kept, "{given} dB");
        }
        for (given, kept) in [
            (MIN_Q, 0.3),
            (0.29, 0.3),
            (1.234, 1.23),
            (1.236, 1.24),
            (MAX_Q, 6.0),
            (6.01, 6.0),
        ] {
            assert_eq!(values(peak(1000.0, 0.0, given)).2, kept, "Q {given}");
        }
        for (given, kept) in [(0.5, 0.5), (MAX_SHELF_Q, 0.71), (0.71, 0.71), (6.0, 0.71)] {
            assert_eq!(values(shelf(given)).2, kept, "shelf Q {given}");
        }
        for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            for band in [
                peak(bad, 0.0, 1.0),
                peak(100.0, bad, 1.0),
                peak(100.0, 0.0, bad),
            ] {
                assert_eq!(EqPoint::new(band), None, "{band:?}");
                assert!(EqPoint::checked(band).unwrap_err().contains("finite"));
            }
        }
    }

    #[test]
    fn a_checked_point_takes_each_limit_and_names_the_range_one_step_outside() {
        for fits in [
            peak(20.0, 0.0, 1.0),
            peak(20_000.0, 0.0, 1.0),
            peak(100.0, -12.0, 1.0),
            peak(100.0, 12.0, 1.0),
            peak(100.0, 0.0, 0.3),
            peak(100.0, 0.0, 6.0),
            shelf(0.3),
            shelf(0.71),
            shelf(MAX_SHELF_Q),
        ] {
            assert_eq!(EqPoint::checked(fits).ok(), EqPoint::new(fits), "{fits:?}");
        }
        for (outside, range) in [
            (peak(19.0, 0.0, 1.0), "`hz` must be 20 to 20000"),
            (peak(20_001.0, 0.0, 1.0), "`hz` must be 20 to 20000"),
            (peak(100.0, -12.5, 1.0), "`db` must be -12 to 12"),
            (peak(100.0, 12.5, 1.0), "`db` must be -12 to 12"),
            (
                peak(100.0, 0.0, 0.29),
                "`q` must be 0.3 to 6 for `kind` `peak`",
            ),
            (
                peak(100.0, 0.0, 6.01),
                "`q` must be 0.3 to 6 for `kind` `peak`",
            ),
            (
                shelf(0.29),
                "`q` must be 0.3 to 0.71 for `kind` `low_shelf`",
            ),
            (
                shelf(0.72),
                "`q` must be 0.3 to 0.71 for `kind` `low_shelf`",
            ),
        ] {
            assert_eq!(EqPoint::checked(outside), Err(range.into()), "{outside:?}");
        }
    }

    #[test]
    fn q_is_checked_as_stored_and_hz_and_db_as_given() {
        for (fits, q) in [
            (peak(100.0, 0.0, 0.296), 0.3),
            (peak(100.0, 0.0, 6.004), 6.0),
            (shelf(0.296), 0.3),
            (shelf(0.714), 0.71),
        ] {
            let kept = EqPoint::checked(fits).map(|point| point.band().q);
            assert_eq!(kept, Ok(q), "{fits:?}");
        }
        for (outside, key) in [
            (peak(100.0, 0.0, 0.294), "`q`"),
            (peak(100.0, 0.0, 6.006), "`q`"),
            (shelf(0.294), "`q`"),
            (shelf(0.716), "`q`"),
            (peak(19.6, 0.0, 1.0), "`hz`"),
            (peak(20_000.4, 0.0, 1.0), "`hz`"),
            (peak(100.0, 12.1, 1.0), "`db`"),
            (peak(100.0, -12.1, 1.0), "`db`"),
        ] {
            let error = EqPoint::checked(outside).unwrap_err();
            assert!(error.starts_with(key), "{outside:?}: {error}");
        }
    }

    #[test]
    fn a_number_however_large_is_out_of_range_and_only_nan_is_not_finite() {
        let ranges = [
            "`hz` must be 20 to 20000",
            "`db` must be -12 to 12",
            "`q` must be 0.3 to 6 for `kind` `peak`",
        ];
        // Around the largest f32 (3.4028e38) and, in text, the largest f64 (1.7977e308).
        for number in [
            "1e30", "3.4e38", "3.5e38", "1e39", "1.7e308", "1.8e308", "1e999",
        ] {
            for number in [number.to_string(), format!("-{number}")] {
                for (field, range) in ranges.into_iter().enumerate() {
                    let mut words = ["100", "3", "1"];
                    words[field] = &number;
                    let text = words.join(":");
                    let checked = band_of_text(&text).and_then(EqPoint::checked);
                    assert_eq!(checked, Err(range.to_string()), "{text}");
                    let Ok(numbers) =
                        serde_json::from_str::<Value>(&format!("[{}]", words.join(",")))
                    else {
                        assert!(number.ends_with("1.8e308") || number.ends_with("1e999"));
                        continue;
                    };
                    let json = json!({ "hz": numbers[0], "db": numbers[1], "q": numbers[2] });
                    let band = band_of_json(&json).unwrap();
                    assert_eq!(EqPoint::checked(band), Err(range.to_string()), "{json}");
                    assert!(
                        EqPoint::new(band).is_some(),
                        "clamped from the file: {json}"
                    );
                }
            }
        }
        let error = band_of_text("NaN:3").and_then(EqPoint::checked);
        assert_eq!(
            error,
            Err("`hz`, `db` and `q` must be finite numbers".into())
        );
    }

    #[test]
    fn points_split_at_the_rate_keep_their_slots() {
        let given = points(&[
            (19_844.0, 3.0),
            (19_845.0, 3.0),
            (100.0, 3.0),
            (20_000.0, 3.0),
        ]);
        let mut played = given;
        (played.0[1], played.0[3]) = (None, None);
        let mut left_out = given;
        (left_out.0[0], left_out.0[2]) = (None, None);
        assert_eq!(given.split_at_rate(Some(44_100.0)), (played, left_out));
        for rate in [None, Some(48_000.0), Some(96_000.0)] {
            let all = (given, EqPoints::default());
            assert_eq!(given.split_at_rate(rate), all, "{rate:?}");
        }
    }

    #[test]
    fn a_point_in_text_needs_hz_and_db_and_may_name_q_and_kind() {
        let kind = |kind, q| EqBand {
            kind,
            ..peak(100.0, 3.0, q)
        };
        for (text, band) in [
            ("100:3", peak(100.0, 3.0, 1.0)),
            ("2500:-4.5:2", peak(2500.0, -4.5, 2.0)),
            (" 100 : 3 : 0.5 : low_shelf ", kind(BandKind::LowShelf, 0.5)),
            ("100:3:0.5:high_shelf", kind(BandKind::HighShelf, 0.5)),
            ("100:3:0.5:peak", peak(100.0, 3.0, 0.5)),
        ] {
            assert_eq!(band_of_text(text), Ok(band), "{text}");
        }
        for bad in [
            "",
            "100",
            "100:",
            ":3",
            "a:3",
            "100:b",
            "100:3:",
            "100:3:wide",
            "100:3:1:",
            "100:3:1:notch",
            "100:3:1:Peak",
            "100:3:1:peak:1",
            "100;3",
        ] {
            assert!(band_of_text(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn a_point_in_json_defaults_q_by_its_kind() {
        let q = |value: Value| band_of_json(&value).unwrap().q;
        assert_eq!(q(json!({ "hz": 100, "db": 3 })), 1.0);
        assert_eq!(
            q(json!({ "hz": 100, "db": 3, "q": null, "kind": null })),
            1.0
        );
        assert_eq!(
            q(json!({ "hz": 100, "db": 3, "kind": "high_shelf" })),
            MAX_SHELF_Q
        );
        for bad in [
            json!(null),
            json!([100, 3]),
            json!({ "db": 3 }),
            json!({ "hz": 100 }),
            json!({ "hz": "100", "db": 3 }),
            json!({ "hz": 100, "db": 3, "q": "1" }),
            json!({ "hz": 100, "db": 3, "kind": "notch" }),
            json!({ "hz": 100, "db": 3, "kind": 1 }),
        ] {
            assert!(band_of_json(&bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn every_kind_has_one_id() {
        for (id, kind) in [
            ("peak", BandKind::Peak),
            ("low_shelf", BandKind::LowShelf),
            ("high_shelf", BandKind::HighShelf),
        ] {
            assert_eq!(kind_id(kind), id);
            assert_eq!(kind_from_id(id), Ok(kind));
        }
    }

    #[test]
    fn the_kinds_are_offered_by_the_ids_commands_take() {
        assert_eq!(kind_ids(), ["peak", "low_shelf", "high_shelf"]);
        assert_eq!(
            band_of_text("100:3:1:notch"),
            Err("unknown `kind` \"notch\"; use one of: peak, low_shelf, high_shelf".into())
        );
    }

    #[test]
    fn a_curve_becomes_points_in_the_same_slots() {
        let mut curve = EqCurve::flat();
        assert_eq!(EqPoints::from_curve(&curve), EqPoints::default());
        curve.bands[0] = Some(peak(99.5, 3.3, 1.236));
        curve.bands[4] = Some(peak(100.0, f32::NAN, 1.0));
        curve.bands[BANDS - 1] = Some(shelf(6.0));
        let mut expected = [None; BANDS];
        expected[0] = Some(peak(100.0, 3.5, 1.24));
        expected[BANDS - 1] = Some(shelf(0.71));
        let points = EqPoints::from_curve(&curve);
        assert_eq!(points.0.map(|point| point.map(EqPoint::band)), expected);
    }

    #[test]
    fn points_are_empty_only_without_any_in_every_slot() {
        assert!(EqPoints::default().is_empty());
        for slot in [0, 4, BANDS - 1] {
            let mut points = EqPoints::default();
            // At 0 dB: a point that changes nothing is still one.
            points.0[slot] = EqPoint::new(peak(100.0, 0.0, 1.0));
            assert!(!points.is_empty(), "slot {slot}");
        }
        assert!(!points(&[(100.0, 3.0); BANDS]).is_empty());
    }

    #[test]
    fn each_point_keeps_its_slot_in_the_curve_and_through_the_file() {
        let point = |hz| EqPoint::new(peak(hz, 3.0, 1.0));
        let mut points = EqPoints::default();
        points.0[1] = point(5000.0);
        points.0[4] = point(80.0);
        let used = |points: &EqPoints| points.curve().bands.map(|band| band.map(|band| band.hz));
        let mut expected = [None; BANDS];
        expected[1] = Some(5000.0);
        expected[4] = Some(80.0);
        assert_eq!(used(&points), expected, "neither sorted nor closed up");
        let written = serde_json::to_value(points).unwrap();
        assert_eq!(written.as_array().unwrap().len(), 5, "{written}");
        assert_eq!(written[0], Value::Null);
        assert_eq!(serde_json::from_value::<EqPoints>(written).unwrap(), points);
        assert_eq!(points.to_json().as_array().unwrap().len(), 2, "no gaps");
        points.0[1] = None;
        expected[1] = None;
        assert_eq!(used(&points), expected, "a removed point moves no other");
        let one = EqPoint::new(peak(50.0, 1.0, 1.0)).unwrap();
        assert!(EqPoints::of(&[one; BANDS]).is_some());
        assert_eq!(EqPoints::of(&[one; BANDS + 1]), None);
    }

    #[test]
    fn a_shelf_plays_within_the_platforms_range() {
        let points = EqPoints::of(&[EqPoint::new(shelf(0.71)).unwrap()]).unwrap();
        assert_eq!(points.curve().bands[0].unwrap().q, MAX_SHELF_Q);
    }
}
