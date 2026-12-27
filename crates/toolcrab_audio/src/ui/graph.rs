//! The numbers of the equalizer's "Points" graph, without gpui: frequency on a log scale from
//! left to right, gain from bottom to top, one handle per band of the curve.
//!
//! The graph edits the `EqCurve` that is played and stored, so nothing is converted. A point is
//! named by its slot in `EqCurve::bands` and keeps it for its whole life: the filter glides slot
//! by slot. Only `by_frequency` orders the points. An edit returns the new curve; one that names
//! an empty slot or gives a number that is not finite changes nothing.

use toolcrab_platform::equalizer::{
    BandKind, EqBand, EqCurve, EqGains, MAX_BAND_DB, MAX_HZ, MIN_HZ, response_db,
};
use toolcrab_ui::{i18n, key};

use super::logic::{
    BALANCE_ROW_HEIGHT, EQ_LABEL_HEIGHT, EQ_VALUE_WIDTH, PANEL_MAX_WIDTH, ROW_PART_GAP, band_label,
    band_value_text, signed_db_in,
};

/// The sample rate the curve is drawn for, in Hz.
pub const CURVE_RATE: f32 = 48_000.0;
/// The scale goes on this far above +`MAX_BAND_DB` and below −`MAX_BAND_DB`, so a handle at the
/// limit is whole and overlapping boosts still show.
pub const HEADROOM_DB: f32 = 3.0;
/// The steps per dB a point's gain is written in.
const TENTHS: f64 = 10.0;
/// The gain step of the mouse and the keyboard, in dB.
pub const DB_STEP: f32 = 0.5;
/// The keyboard's frequency steps per octave.
pub const STEPS_PER_OCTAVE: f32 = 12.0;
/// The small keyboard steps in a large one: 2 dB, a third of an octave.
pub const LARGE_STEP: f32 = 4.0;
/// The keyboard's step of the Width control, as a share of it. Not less: a shelf's width is
/// stored in steps that a smaller one could round back to.
pub const WIDTH_STEP: f32 = 0.05;
/// The width of a new point: one octave, as a slider's band.
pub const NEW_POINT_Q: f32 = std::f32::consts::SQRT_2;

/// The radius of a drawn handle.
pub const HANDLE_RADIUS: f32 = 8.0;
/// A press this close to a handle's centre takes it.
pub const HIT_RADIUS: f32 = 16.0;

/// Height of the plot itself, the same at every width.
pub const PLOT_HEIGHT: f32 = 160.0;
/// Height of the whole graph: the plot and the frequencies under it.
pub const GRAPH_HEIGHT: f32 = PLOT_HEIGHT + EQ_LABEL_HEIGHT;
/// The lines under the graph: the selected point's values, the buttons that add and remove
/// points, then the kind and the width of the selected one.
pub const CONTROL_LINES: f32 = 4.0;
/// Height of the graph with the lines under it.
pub const GRAPH_BODY_HEIGHT: f32 =
    GRAPH_HEIGHT + CONTROL_LINES * (ROW_PART_GAP + BALANCE_ROW_HEIGHT);
/// Room at each side of the plot for the half of a handle that overhangs its end.
pub const PLOT_SIDE_ROOM: f32 = 12.0;
/// Room for the gain labels, left of the plot and its side room.
pub const SCALE_WIDTH: f32 = EQ_VALUE_WIDTH;

/// The frequencies with a vertical line, in Hz.
pub const GRID_HZ: [f32; 10] = [
    20.0, 50.0, 100.0, 200.0, 500.0, 1000.0, 2000.0, 5000.0, 10_000.0, 20_000.0,
];
/// The gains with a horizontal line, in dB, top to bottom.
pub const GRID_DB: [i8; 5] = [12, 6, 0, -6, -12];

/// The curve is computed once per this many pixels, for at most `PANEL_MAX_WIDTH` of them.
const SAMPLE_PIXELS: f32 = 2.0;
const MAX_SAMPLE_STEPS: usize = (PANEL_MAX_WIDTH / SAMPLE_PIXELS) as usize;

/// The plot's box, in the coordinates of the mouse and the paint calls.
#[derive(Copy, Clone, PartialEq, Debug)]
pub struct Plot {
    pub left: f32,
    pub top: f32,
    /// More than 0.
    pub width: f32,
    /// More than 0.
    pub height: f32,
}

impl Plot {
    /// The plot of a graph whose top left corner is (`left`, `top`) and that is `width` wide,
    /// its gain labels and side room included.
    pub fn in_graph(left: f32, top: f32, width: f32) -> Self {
        Self {
            left: left + SCALE_WIDTH + PLOT_SIDE_ROOM,
            top,
            width: (width - SCALE_WIDTH - 2.0 * PLOT_SIDE_ROOM).max(1.0),
            height: PLOT_HEIGHT,
        }
    }

    /// Where `hz` is, within the plot.
    pub fn x(&self, hz: f32) -> f32 {
        let share = (hz / MIN_HZ).ln() / (MAX_HZ / MIN_HZ).ln();
        self.left + self.width * share.clamp(0.0, 1.0)
    }

    /// The frequency at `x`; left or right of the plot, the one at its end.
    pub fn hz(&self, x: f32) -> f32 {
        let share = ((x - self.left) / self.width).clamp(0.0, 1.0);
        MIN_HZ * (MAX_HZ / MIN_HZ).powf(share)
    }

    /// Where `db` is; beyond the scale, the plot's edge.
    pub fn y(&self, db: f32) -> f32 {
        let top_db = MAX_BAND_DB + HEADROOM_DB;
        let share = (top_db - db) / (2.0 * top_db);
        self.top + self.height * share.clamp(0.0, 1.0)
    }

    /// The gain at `y`, headroom included; above or below the plot, the one at its edge.
    pub fn db(&self, y: f32) -> f32 {
        let top_db = MAX_BAND_DB + HEADROOM_DB;
        let share = ((y - self.top) / self.height).clamp(0.0, 1.0);
        top_db - 2.0 * top_db * share
    }

    /// Whether the plot is under (`x`, `y`), its edges included.
    pub fn contains(&self, (x, y): (f32, f32)) -> bool {
        (self.left..=self.left + self.width).contains(&x)
            && (self.top..=self.top + self.height).contains(&y)
    }

    /// The centre of `band`'s handle.
    pub fn handle(&self, band: &EqBand) -> (f32, f32) {
        (self.x(band.hz), self.y(band.db))
    }
}

/// The curve as a line of (x, y), left to right over the whole plot. Every point's own frequency
/// is on it, so a narrow peak reaches its handle at any width.
pub fn curve_line(curve: &EqCurve, plot: &Plot) -> Vec<(f32, f32)> {
    let steps = ((plot.width / SAMPLE_PIXELS).ceil() as usize).clamp(1, MAX_SAMPLE_STEPS);
    let mut line: Vec<(f32, f32)> = (0..=steps)
        .map(|step| plot.left + plot.width * (step as f32 / steps as f32))
        .map(|x| (x, plot.hz(x)))
        .chain(
            curve
                .bands
                .iter()
                .flatten()
                .map(|band| (plot.x(band.hz), band.hz)),
        )
        .collect();
    line.sort_by(|a, b| a.0.total_cmp(&b.0));
    for (_, value) in &mut line {
        *value = plot.y(response_db(curve, *value, CURVE_RATE));
    }
    line
}

/// The areas between `line`, a `curve_line` of `plot`, and 0 dB: one outline for each stretch
/// above or below it, left to right. Each starts and ends on 0 dB and closes along it, so none
/// crosses itself or another; where the line is at 0 dB there is none.
pub fn fill_outlines(line: &[(f32, f32)], plot: &Plot) -> Vec<Vec<(f32, f32)>> {
    let zero = plot.y(0.0);
    let side = |point: &(f32, f32)| point.1.total_cmp(&zero);
    let mut outlines = Vec::new();
    let mut rest = line;
    let mut start = line.first().map_or(plot.left, |point| point.0);
    for run in line.chunk_by(|a, b| side(a) == side(b)) {
        rest = &rest[run.len()..];
        let last = run[run.len() - 1];
        let end = rest.first().map_or(last.0, |next| {
            last.0 + (next.0 - last.0) * ((zero - last.1) / (next.1 - last.1))
        });
        if side(&last).is_ne() {
            let mut outline = Vec::with_capacity(run.len() + 2);
            outline.push((start, zero));
            outline.extend_from_slice(run);
            outline.push((end, zero));
            outlines.push(outline);
        }
        start = end;
    }
    outlines
}

/// The vertical lines: x and the label under each.
pub fn frequency_grid(plot: &Plot) -> [(f32, String); GRID_HZ.len()] {
    GRID_HZ.map(|hz| (plot.x(hz), band_label(hz)))
}

/// The horizontal lines, top to bottom: y and the label beside each.
pub fn gain_grid(plot: &Plot) -> [(f32, String); GRID_DB.len()] {
    GRID_DB.map(|db| (plot.y(f32::from(db)), band_value_text(db)))
}

/// The slots in use, lowest frequency first, equal ones by slot: the Tab order, the numbers in
/// labels and the drawing order (the selected handle goes on top of all).
pub fn by_frequency(curve: &EqCurve) -> Vec<usize> {
    let mut points: Vec<(usize, f32)> = curve
        .bands
        .iter()
        .enumerate()
        .filter_map(|(slot, band)| Some((slot, (*band)?.hz)))
        .collect();
    points.sort_by(|a, b| a.1.total_cmp(&b.1));
    points.into_iter().map(|(slot, _)| slot).collect()
}

/// The point after `slot` in frequency order, or before it unless `forward`; `None` at the end
/// and for an empty slot.
pub fn neighbour(curve: &EqCurve, slot: usize, forward: bool) -> Option<usize> {
    let order = by_frequency(curve);
    let at = order.iter().position(|&other| other == slot)?;
    let next = if forward { at + 1 } else { at.checked_sub(1)? };
    order.get(next).copied()
}

/// A handle taken by the mouse.
#[derive(Copy, Clone, PartialEq, Debug)]
pub struct Grab {
    pub slot: usize,
    /// From the mouse to the handle's centre, so a handle taken off its centre does not jump.
    pub offset: (f32, f32),
}

/// The handle nearest to the mouse, at most `HIT_RADIUS` from its centre. Of handles equally
/// near: the `selected` one, else the one drawn on top (last in `by_frequency`).
pub fn hit(
    curve: &EqCurve,
    plot: &Plot,
    (x, y): (f32, f32),
    selected: Option<usize>,
) -> Option<Grab> {
    selected
        .into_iter()
        .chain(by_frequency(curve).into_iter().rev())
        .filter_map(|slot| {
            let band = curve.bands.get(slot)?.as_ref()?;
            let (handle_x, handle_y) = plot.handle(band);
            let offset = (handle_x - x, handle_y - y);
            Some((Grab { slot, offset }, offset.0.hypot(offset.1)))
        })
        .filter(|&(_, distance)| distance <= HIT_RADIUS)
        // The first of equal ones wins.
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(grab, _)| grab)
}

/// The point of `grab` moved to the mouse, within the ranges: whole hertz, `DB_STEP` steps.
pub fn drag(curve: &EqCurve, plot: &Plot, grab: Grab, (x, y): (f32, f32)) -> EqCurve {
    edit(curve, grab.slot, |band| {
        band.hz = plot.hz(x + grab.offset.0).round();
        band.db = snap_db(plot.db(y + grab.offset.1));
    })
}

/// A new peak, `NEW_POINT_Q` wide, at (`hz`, `db`) rounded as `drag` does, in the first free
/// slot, which is returned too. `None` when all `BANDS` are in use or a number is not finite.
pub fn add(curve: &EqCurve, hz: f32, db: f32) -> Option<(EqCurve, usize)> {
    let slot = curve.bands.iter().position(Option::is_none)?;
    let band = EqBand {
        kind: BandKind::Peak,
        hz: hz.round(),
        db: snap_db(db),
        q: NEW_POINT_Q,
    };
    let mut next = *curve;
    next.bands[slot] = Some(band.clamped()?);
    Some((next, slot))
}

/// `add` at the mouse.
pub fn add_at(curve: &EqCurve, plot: &Plot, (x, y): (f32, f32)) -> Option<(EqCurve, usize)> {
    add(curve, plot.hz(x), plot.db(y))
}

/// The frequency for a point added without the mouse: the middle, on the log scale, of the
/// widest stretch without points.
pub fn free_hz(curve: &EqCurve) -> f32 {
    let mut stops: Vec<f32> = curve.bands.iter().flatten().map(|band| band.hz).collect();
    stops.extend([MIN_HZ, MAX_HZ]);
    stops.sort_by(f32::total_cmp);
    let widest = stops
        .windows(2)
        .max_by(|a, b| (a[1] / a[0]).total_cmp(&(b[1] / b[0])));
    widest.map_or(MIN_HZ, |ends| (ends[0] * ends[1]).sqrt())
}

/// Without the point in `slot`; the others keep their slots.
pub fn remove(curve: &EqCurve, slot: usize) -> EqCurve {
    let mut next = *curve;
    if let Some(band) = next.bands.get_mut(slot) {
        *band = None;
    }
    next
}

/// With another kind of point in `slot`. A peak narrower than the steepest shelf becomes that
/// shelf, and stays that wide when it is made a peak again.
pub fn set_kind(curve: &EqCurve, slot: usize, kind: BandKind) -> EqCurve {
    edit(curve, slot, |band| band.kind = kind)
}

/// What the Width control shows for `band`: 0 for the narrowest (for a shelf the steepest) its
/// kind allows, 1 for the widest, even on the log scale. Read it again after `set_kind`: the
/// kinds have different ranges.
pub fn width_share(band: &EqBand) -> f32 {
    let (widest, narrowest) = q_limits(band.kind);
    ((narrowest / band.q).ln() / (narrowest / widest).ln()).clamp(0.0, 1.0)
}

/// With the point in `slot` as wide as `share` of the Width control, see `width_share`.
pub fn set_width(curve: &EqCurve, slot: usize, share: f32) -> EqCurve {
    edit(curve, slot, |band| {
        let (widest, narrowest) = q_limits(band.kind);
        band.q = narrowest * (widest / narrowest).powf(share.clamp(0.0, 1.0));
    })
}

/// The point in `slot` one keyboard step (`LARGE_STEP` of them when `large`) wider or narrower,
/// within the range of its kind.
pub fn step_width(curve: &EqCurve, slot: usize, wider: bool, large: bool) -> EqCurve {
    let Some(Some(band)) = curve.bands.get(slot) else {
        return *curve;
    };
    let step = WIDTH_STEP * if large { LARGE_STEP } else { 1.0 };
    let step = if wider { step } else { -step };
    set_width(curve, slot, width_share(band) + step)
}

/// An arrow key on the selected point.
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub enum Nudge {
    Left,
    Right,
    Up,
    Down,
}

/// The point in `slot` moved by one keyboard step (`LARGE_STEP` of them when `large`), within
/// the ranges and rounded as `drag` does.
pub fn nudge(curve: &EqCurve, slot: usize, nudge: Nudge, large: bool) -> EqCurve {
    let steps = if large { LARGE_STEP } else { 1.0 };
    let ratio = 2f32.powf(steps / STEPS_PER_OCTAVE);
    edit(curve, slot, |band| match nudge {
        Nudge::Left => band.hz = (band.hz / ratio).round(),
        Nudge::Right => band.hz = (band.hz * ratio).round(),
        Nudge::Up => band.db = snap_db(band.db + steps * DB_STEP),
        Nudge::Down => band.db = snap_db(band.db - steps * DB_STEP),
    })
}

/// The sliders as points that sound the same. A slider at 0 dB gives no point: the graph shows
/// only what changes the sound, and slots stay free for new points.
pub fn points_of_sliders(gains: EqGains) -> EqCurve {
    let mut curve = EqCurve::from(gains);
    for slot in &mut curve.bands {
        *slot = slot.filter(|band| band.db != 0.0);
    }
    curve
}

/// What a point's accessibility label says.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct PointLabel {
    /// The point's place in `by_frequency`, from 1.
    pub number: usize,
    pub kind: BandKind,
    /// As `hz_text`.
    pub hz: String,
    /// As `db_text`.
    pub db: String,
}

/// The label of the point in `slot`; `None` when the slot is empty.
pub fn point_label(curve: &EqCurve, slot: usize) -> Option<PointLabel> {
    let band = (*curve.bands.get(slot)?)?;
    let at = by_frequency(curve)
        .iter()
        .position(|&other| other == slot)?;
    Some(PointLabel {
        number: at + 1,
        kind: band.kind,
        hz: hz_text(band.hz),
        db: db_text(band.db),
    })
}

/// A point's frequency: "999 Hz", "1 kHz", "1.05 kHz", "10.6 kHz". Fine enough that every
/// keyboard step changes it.
pub fn hz_text(hz: f32) -> String {
    hz_text_in(&i18n::locale(), hz)
}

/// `hz_text` in `locale`.
fn hz_text_in(locale: &str, hz: f32) -> String {
    let hz = hz.round();
    if hz < 1000.0 {
        return i18n::text_in(locale, key!("audio.equalizer.hz"), &[("value", &hz)]);
    }
    let khz = if hz < 10_000.0 {
        (hz / 10.0).round() / 100.0
    } else {
        (hz / 100.0).round() / 10.0
    };
    i18n::text_in(locale, key!("audio.equalizer.khz"), &[("value", &khz)])
}

/// A point's gain to a tenth, with a real minus sign: "+4.5 dB", "0 dB", "−0.5 dB".
pub fn db_text(db: f32) -> String {
    signed_db_in(&i18n::locale(), f64::from(db), TENTHS)
}

/// `curve` with the point in `slot` changed and clamped.
fn edit(curve: &EqCurve, slot: usize, change: impl FnOnce(&mut EqBand)) -> EqCurve {
    let mut next = *curve;
    if let Some(Some(band)) = next.bands.get_mut(slot) {
        let mut changed = *band;
        change(&mut changed);
        *band = changed.clamped().unwrap_or(*band);
    }
    next
}

/// `db` on the nearest `DB_STEP`; halfway, away from 0.
fn snap_db(db: f32) -> f32 {
    // Adding 0.0 turns a rounded -0 into 0.
    (db / DB_STEP).round() * DB_STEP + 0.0
}

/// The Q of the widest and of the narrowest band of `kind`.
fn q_limits(kind: BandKind) -> (f32, f32) {
    let limit = |q| {
        let band = EqBand {
            kind,
            hz: MIN_HZ,
            db: 0.0,
            q,
        };
        band.clamped().map_or(q, |band| band.q)
    };
    (limit(0.0), limit(f32::MAX))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::service::EqPoints;
    use crate::ui::logic::ROW_PADDING;
    use toolcrab_platform::equalizer::{BAND_HZ, BANDS, MAX_Q, MAX_SHELF_Q, MIN_Q};
    use toolcrab_platform::sizes::PANEL_WIDTHS;
    use toolcrab_ui::tokens;

    /// Three decades over 300 px: 100 px each. 30 dB over 300 px: 10 px each.
    const PLOT: Plot = Plot {
        left: 100.0,
        top: 50.0,
        width: 300.0,
        height: 300.0,
    };
    /// The y of 0 dB in `PLOT`.
    const ZERO_Y: f32 = 200.0;

    fn band(kind: BandKind, hz: f32, db: f32, q: f32) -> EqBand {
        EqBand { kind, hz, db, q }
    }

    fn peak(hz: f32, db: f32) -> EqBand {
        band(BandKind::Peak, hz, db, NEW_POINT_Q)
    }

    fn curve(points: &[(usize, EqBand)]) -> EqCurve {
        let mut curve = EqCurve::flat();
        for &(slot, band) in points {
            curve.bands[slot] = Some(band);
        }
        curve
    }

    fn full() -> EqCurve {
        EqCurve::from(EqGains([1.0; BANDS]))
    }

    #[track_caller]
    fn close(got: f32, wanted: f32, tolerance: f32) {
        assert!((got - wanted).abs() <= tolerance, "{got} is not {wanted}");
    }

    /// A grab of `slot` at its centre.
    fn grab(slot: usize) -> Grab {
        Grab {
            slot,
            offset: (0.0, 0.0),
        }
    }

    #[test]
    fn frequencies_run_left_to_right_on_a_log_scale() {
        for (hz, x) in [
            (20.0, 100.0),
            (200.0, 200.0),
            (632.4555, 250.0),
            (2000.0, 300.0),
            (20_000.0, 400.0),
        ] {
            close(PLOT.x(hz), x, 0.01);
            close(PLOT.hz(x), hz, hz * 1e-4);
        }
        assert_eq!((PLOT.x(5.0), PLOT.x(48_000.0)), (100.0, 400.0));
        close(PLOT.hz(99.0), 20.0, 0.01);
        close(PLOT.hz(-1e6), 20.0, 0.01);
        close(PLOT.hz(401.0), 20_000.0, 0.1);
    }

    #[test]
    fn gains_run_bottom_to_top_with_headroom() {
        for (db, y) in [
            (15.0, 50.0),
            (12.0, 80.0),
            (4.5, 155.0),
            (0.0, ZERO_Y),
            (-12.0, 320.0),
            (-15.0, 350.0),
        ] {
            close(PLOT.y(db), y, 0.001);
            close(PLOT.db(y), db, 0.001);
        }
        assert_eq!((PLOT.y(40.0), PLOT.y(-40.0)), (50.0, 350.0));
        assert_eq!((PLOT.db(0.0), PLOT.db(1000.0)), (15.0, -15.0));
    }

    #[test]
    fn a_position_survives_the_way_there_and_back_at_every_width() {
        for width in [248.0, 296.0, 720.0] {
            let plot = Plot { width, ..PLOT };
            for step in 0..=100 {
                let hz = 20.0 * 1000f32.powf(step as f32 / 100.0);
                close(plot.x(plot.hz(plot.x(hz))), plot.x(hz), 0.01);
                close(plot.hz(plot.x(hz)), hz, hz * 1e-3);
            }
        }
    }

    #[test]
    fn the_graph_fits_the_popovers() {
        assert_eq!(GRAPH_HEIGHT, 176.0);
        for (panel, width) in PANEL_WIDTHS.into_iter().zip([248.0, 296.0, 248.0]) {
            let graph = panel - 2.0 * tokens::PANEL_PADDING - 2.0 * ROW_PADDING;
            let plot = Plot::in_graph(10.0, 20.0, graph);
            assert_eq!(
                plot,
                Plot {
                    left: 50.0,
                    top: 20.0,
                    width,
                    height: PLOT_HEIGHT
                }
            );
            assert_eq!(plot.left + plot.width + PLOT_SIDE_ROOM, 10.0 + graph);
            // A whole handle at the limits, and every gain step on a pixel of its own.
            assert!(plot.y(MAX_BAND_DB) - plot.top >= HANDLE_RADIUS);
            assert!(plot.top + plot.height - plot.y(-MAX_BAND_DB) >= HANDLE_RADIUS);
            assert!(plot.y(0.0) - plot.y(DB_STEP) >= 1.0);
            // "200" in small text is about 20 px wide.
            for pair in frequency_grid(&plot).windows(2) {
                assert!(pair[1].0 - pair[0].0 >= 24.0, "{pair:?}");
            }
        }
        assert_eq!(Plot::in_graph(0.0, 0.0, 0.0).width, 1.0);
        assert_eq!(Plot::in_graph(0.0, 0.0, 54.0).width, 2.0);
    }

    #[test]
    fn the_body_has_room_for_the_graph_and_the_four_lines_under_it() {
        // Each line is 22 px high with a gap of 4 px above it.
        assert_eq!(GRAPH_BODY_HEIGHT, 176.0 + 4.0 * 26.0);
    }

    #[test]
    fn the_plot_is_under_the_mouse_up_to_its_edges() {
        for (at, inside) in [
            ((250.0, ZERO_Y), true),
            ((100.0, 50.0), true),
            ((400.0, 350.0), true),
            ((99.9, ZERO_Y), false),
            ((400.1, ZERO_Y), false),
            ((250.0, 49.9), false),
            ((250.0, 350.1), false),
            ((99.9, 350.1), false),
        ] {
            assert_eq!(PLOT.contains(at), inside, "{at:?}");
        }
    }

    #[test]
    fn the_grid_has_its_lines_and_labels() {
        let lines = frequency_grid(&PLOT);
        assert_eq!(
            lines.each_ref().map(|(_, label)| label.as_str()),
            [
                "20", "50", "100", "200", "500", "1k", "2k", "5k", "10k", "20k"
            ]
        );
        close(lines[0].0, 100.0, 0.01);
        close(lines[3].0, 200.0, 0.01);
        close(lines[9].0, 400.0, 0.01);
        let lines = gain_grid(&PLOT);
        assert_eq!(
            lines.each_ref().map(|(_, label)| label.as_str()),
            ["+12", "+6", "0", "−6", "−12"]
        );
        for ((y, _), wanted) in lines.iter().zip([80.0, 140.0, 200.0, 260.0, 320.0]) {
            close(*y, wanted, 0.001);
        }
    }

    #[test]
    fn a_flat_curve_is_a_line_at_zero() {
        for flat in [EqCurve::flat(), curve(&[(4, peak(1000.0, 0.0))])] {
            let line = curve_line(&flat, &PLOT);
            assert!(line.iter().all(|&(_, y)| y == ZERO_Y));
            assert_eq!(line[0].0, 100.0);
            assert_eq!(line.last().unwrap().0, 400.0);
        }
    }

    #[test]
    fn the_curve_has_a_sample_every_other_pixel_up_to_a_cap() {
        for (width, samples) in [
            (1.0, 2),
            (2.0, 2),
            (3.0, 3),
            (248.0, 125),
            (718.0, 360),
            (720.0, 361),
            (5000.0, 361),
        ] {
            let plot = Plot { width, ..PLOT };
            assert_eq!(curve_line(&EqCurve::flat(), &plot).len(), samples);
        }
        let line = curve_line(&curve(&[(0, peak(700.0, 3.0))]), &PLOT);
        assert_eq!(line.len(), 152);
        assert!(line.is_sorted_by(|a, b| a.0 <= b.0));
        close(line[1].0, 102.0, 0.001);
    }

    #[test]
    fn a_peak_reaches_its_handle_however_narrow() {
        for (hz, db, q) in [
            (632.4555, 6.0, NEW_POINT_Q),
            (1013.0, 12.0, MAX_Q),
            (1013.0, -12.0, MAX_Q),
        ] {
            let curve = curve(&[(3, band(BandKind::Peak, hz, db, q))]);
            let line = curve_line(&curve, &PLOT);
            let (x, y) = PLOT.handle(&curve.bands[3].unwrap());
            let at = line.iter().find(|point| point.0 == x).unwrap();
            close(at.1, y, 0.1);
            // Nothing passes the handle, and both ends are back near 0 dB.
            let far = |y: f32| (y - ZERO_Y).abs();
            assert!(line.iter().all(|point| far(point.1) <= far(y) + 0.1));
            assert!(far(line[0].1) < 1.0 && far(line.last().unwrap().1) < 1.0);
        }
    }

    #[test]
    fn a_low_shelf_lifts_the_left_side_only() {
        let shelf = band(BandKind::LowShelf, 632.4555, 6.0, MAX_SHELF_Q);
        let line = curve_line(&curve(&[(0, shelf)]), &PLOT);
        close(line[0].1, 140.0, 0.5);
        close(line.last().unwrap().1, ZERO_Y, 0.5);
    }

    #[test]
    fn a_curve_beyond_the_scale_stays_in_the_plot() {
        let twice = curve(&[(0, peak(1000.0, 12.0)), (1, peak(1000.0, 12.0))]);
        let top = |curve: &EqCurve| {
            curve_line(curve, &PLOT)
                .into_iter()
                .map(|(_, y)| y)
                .fold(f32::MAX, f32::min)
        };
        assert_eq!(top(&twice), PLOT.top);
    }

    /// Checks what holds for every fill: each point is on `line` or on 0 dB, in order and within
    /// the plot, each outline is on one side and closed on 0 dB, and all points of `line` off
    /// 0 dB are used once.
    #[track_caller]
    fn fill_of(line: &[(f32, f32)]) -> Vec<Vec<(f32, f32)>> {
        let outlines = fill_outlines(line, &PLOT);
        let mut used = Vec::new();
        for outline in &outlines {
            let (first, last) = (outline[0], outline[outline.len() - 1]);
            assert_eq!((first.1, last.1), (ZERO_Y, ZERO_Y));
            let inner = &outline[1..outline.len() - 1];
            assert!(!inner.is_empty());
            assert!(
                inner.iter().all(|point| point.1 < ZERO_Y)
                    || inner.iter().all(|point| point.1 > ZERO_Y)
            );
            used.extend_from_slice(inner);
        }
        let off_zero: Vec<_> = line.iter().copied().filter(|at| at.1 != ZERO_Y).collect();
        assert_eq!(used, off_zero);
        let xs: Vec<f32> = outlines.iter().flatten().map(|point| point.0).collect();
        assert!(xs.is_sorted());
        assert!(xs.iter().all(|x| (100.0..=400.0).contains(x)));
        outlines
    }

    #[test]
    fn a_flat_curve_has_no_fill() {
        for flat in [EqCurve::flat(), curve(&[(4, peak(1000.0, 0.0))])] {
            assert!(fill_of(&curve_line(&flat, &PLOT)).is_empty());
        }
        assert!(fill_of(&[]).is_empty());
    }

    #[test]
    fn a_boost_or_a_cut_is_one_fill_from_edge_to_edge() {
        for db in [6.0, -6.0] {
            // A shelf at each end keeps the whole curve off 0 dB.
            let shelves = curve(&[
                (0, band(BandKind::LowShelf, 632.4555, db, MAX_SHELF_Q)),
                (1, band(BandKind::HighShelf, 632.4555, db, MAX_SHELF_Q)),
            ]);
            let line = curve_line(&shelves, &PLOT);
            let outlines = fill_of(&line);
            assert_eq!(outlines.len(), 1);
            let outline = &outlines[0];
            assert_eq!(outline[0], (100.0, ZERO_Y));
            assert_eq!(outline[outline.len() - 1], (400.0, ZERO_Y));
            assert_eq!(outline.len(), line.len() + 2);
            assert!(outline[1..=line.len()].iter().all(|&(_, y)| if db > 0.0 {
                y < ZERO_Y
            } else {
                y > ZERO_Y
            }));
        }
    }

    #[test]
    fn a_curve_that_crosses_zero_has_a_fill_on_each_side() {
        let low = (0, band(BandKind::LowShelf, 200.0, 6.0, MAX_SHELF_Q));
        let cut = (1, peak(1000.0, -9.0));
        let high = (2, band(BandKind::HighShelf, 5000.0, 6.0, MAX_SHELF_Q));
        let once = curve(&[
            low,
            (1, band(BandKind::HighShelf, 2000.0, -6.0, MAX_SHELF_Q)),
        ]);
        for (curve, above) in [
            (once, vec![true, false]),
            (curve(&[low, cut, high]), vec![true, false, true]),
        ] {
            let outlines = fill_of(&curve_line(&curve, &PLOT));
            let sides: Vec<bool> = outlines.iter().map(|o| o[1].1 < ZERO_Y).collect();
            assert_eq!(sides, above);
            assert_eq!(outlines[0][0].0, 100.0);
            assert_eq!(outlines.last().unwrap().last().unwrap().0, 400.0);
            for pair in outlines.windows(2) {
                assert_eq!(pair[0].last(), pair[1].first(), "they meet at the crossing");
            }
        }
    }

    #[test]
    fn a_crossing_is_where_the_line_meets_zero() {
        // 10 above to 30 below: a quarter of the way.
        let line = [(100.0, 190.0), (140.0, 230.0)];
        assert_eq!(
            fill_of(&line),
            [
                vec![(100.0, ZERO_Y), (100.0, 190.0), (110.0, ZERO_Y)],
                vec![(110.0, ZERO_Y), (140.0, 230.0), (140.0, ZERO_Y)],
            ]
        );
        // From 0 dB, back to it, along it, off again, and across on a sample.
        let line = [
            (100.0, ZERO_Y),
            (110.0, 190.0),
            (120.0, ZERO_Y),
            (130.0, ZERO_Y),
            (140.0, 210.0),
            (150.0, ZERO_Y),
            (160.0, 190.0),
            (170.0, ZERO_Y),
        ];
        assert_eq!(
            fill_of(&line),
            [
                vec![(100.0, ZERO_Y), (110.0, 190.0), (120.0, ZERO_Y)],
                vec![(130.0, ZERO_Y), (140.0, 210.0), (150.0, ZERO_Y)],
                vec![(150.0, ZERO_Y), (160.0, 190.0), (170.0, ZERO_Y)],
            ]
        );
    }

    #[test]
    fn a_press_takes_a_handle_up_to_the_radius() {
        const { assert!(HIT_RADIUS >= 12.0 && HIT_RADIUS >= HANDLE_RADIUS) };
        let curve = curve(&[(2, peak(20.0, 0.0))]);
        for (press, slot) in [
            ((100.0, ZERO_Y), Some(2)),
            ((100.0 + HIT_RADIUS, ZERO_Y), Some(2)),
            ((100.0, ZERO_Y - HIT_RADIUS), Some(2)),
            ((100.0 + HIT_RADIUS + 1.0, ZERO_Y), None),
            ((100.0, ZERO_Y + HIT_RADIUS + 1.0), None),
            // Within the radius on each axis, outside it on the diagonal.
            ((112.0, ZERO_Y + 12.0), None),
        ] {
            assert_eq!(hit(&curve, &PLOT, press, None).map(|grab| grab.slot), slot);
        }
        // Selected or not, a far handle and an empty or absent slot are not taken.
        for selected in [2, 5, BANDS] {
            assert_eq!(hit(&curve, &PLOT, (300.0, ZERO_Y), Some(selected)), None);
        }
    }

    #[test]
    fn the_nearest_handle_wins_then_the_selected_then_the_top_one() {
        let slot = |curve: &EqCurve, press, selected| {
            hit(curve, &PLOT, press, selected).map(|grab| grab.slot)
        };
        // Handles at y 200 and 180.
        let near = curve(&[(1, peak(20.0, 0.0)), (6, peak(20.0, 2.0))]);
        assert_eq!(slot(&near, (100.0, 191.0), None), Some(1));
        assert_eq!(slot(&near, (100.0, 189.0), None), Some(6));
        assert_eq!(slot(&near, (100.0, 189.0), Some(1)), Some(6));
        let same = curve(&[
            (1, peak(500.0, 3.0)),
            (4, peak(500.0, 3.0)),
            (6, peak(500.0, 3.0)),
        ]);
        let spot = PLOT.handle(&same.bands[1].unwrap());
        assert_eq!(slot(&same, spot, None), Some(6));
        assert_eq!(slot(&same, spot, Some(1)), Some(1));
        assert_eq!(slot(&same, spot, Some(4)), Some(4));
        assert_eq!(slot(&same, spot, Some(9)), Some(6), "an empty slot");
    }

    #[test]
    fn a_handle_taken_off_its_centre_does_not_jump() {
        let start = curve(&[(3, peak(200.0, 4.5))]);
        let taken = hit(&start, &PLOT, (207.0, 160.0), None).unwrap();
        close(taken.offset.0, -7.0, 0.01);
        close(taken.offset.1, -5.0, 0.01);
        assert_eq!(drag(&start, &PLOT, taken, (207.0, 160.0)), start);
        let moved = drag(&start, &PLOT, taken, (307.0, 110.0)).bands[3].unwrap();
        assert_eq!((moved.hz, moved.db), (2000.0, 9.5));
    }

    #[test]
    fn a_drag_stops_at_the_four_edges() {
        let shelf = band(BandKind::HighShelf, 1000.0, 1.0, 0.5);
        let start = curve(&[(3, shelf), (5, peak(50.0, 2.0))]);
        for (mouse, hz, db) in [
            ((-50.0, ZERO_Y), 20.0, 0.0),
            ((900.0, ZERO_Y), 20_000.0, 0.0),
            ((200.0, -900.0), 200.0, 12.0),
            ((200.0, 900.0), 200.0, -12.0),
            // In the headroom.
            ((200.0, 70.0), 200.0, 12.0),
            ((200.0, 330.0), 200.0, -12.0),
        ] {
            let end = drag(&start, &PLOT, grab(3), mouse);
            assert_eq!(end.bands[3], Some(EqBand { hz, db, ..shelf }));
            assert_eq!(end.bands[5], start.bands[5]);
        }
    }

    #[test]
    fn a_drag_gives_whole_hertz_and_half_decibels() {
        let start = curve(&[(0, peak(1000.0, 0.0))]);
        let drag_db = |db: f32| {
            let end = drag(&start, &PLOT, grab(0), (200.0, ZERO_Y - 10.0 * db));
            end.bands[0].unwrap().db
        };
        for (db, snapped) in [
            (3.2, 3.0),
            (3.3, 3.5),
            (3.7, 3.5),
            (3.8, 4.0),
            (-3.2, -3.0),
            (-3.3, -3.5),
        ] {
            assert_eq!(drag_db(db), snapped, "{db}");
        }
        for (db, snapped) in [
            (1.24, 1.0),
            (1.25, 1.5),
            (1.26, 1.5),
            (-1.24, -1.0),
            (-1.25, -1.5),
            (-1.26, -1.5),
        ] {
            assert_eq!(snap_db(db), snapped, "{db}");
        }
        assert!(snap_db(-0.1).is_sign_positive());
        for x in [133.3, 211.7, 390.1] {
            let hz = drag(&start, &PLOT, grab(0), (x, ZERO_Y)).bands[0]
                .unwrap()
                .hz;
            assert_eq!(hz.fract(), 0.0);
            close(hz, PLOT.hz(x), 0.5);
        }
    }

    #[test]
    fn an_edit_of_nothing_or_to_nowhere_changes_nothing() {
        let start = curve(&[(0, peak(1000.0, 3.0))]);
        for slot in [1, BANDS] {
            assert_eq!(drag(&start, &PLOT, grab(slot), (200.0, 90.0)), start);
            assert_eq!(nudge(&start, slot, Nudge::Up, false), start);
            assert_eq!(set_kind(&start, slot, BandKind::LowShelf), start);
            assert_eq!(set_width(&start, slot, 0.5), start);
            assert_eq!(remove(&start, slot), start);
            assert_eq!(point_label(&start, slot), None);
            assert_eq!(neighbour(&start, slot, true), None);
        }
        assert_eq!(drag(&start, &PLOT, grab(0), (f32::NAN, 90.0)), start);
        assert_eq!(set_width(&start, 0, f32::NAN), start);
        assert_eq!(add(&start, 100.0, f32::NAN), None);
    }

    #[test]
    fn crossing_keeps_the_slot_and_changes_the_order() {
        let start = curve(&[(2, peak(100.0, 3.0)), (7, peak(1000.0, -3.0))]);
        assert_eq!(by_frequency(&start), [2, 7]);
        let end = drag(&start, &PLOT, grab(2), (PLOT.x(5000.0), ZERO_Y));
        assert_eq!(by_frequency(&end), [7, 2]);
        assert_eq!(end.bands[7], start.bands[7]);
        close(end.bands[2].unwrap().hz, 5000.0, 1.0);
        let number = |curve, slot| point_label(curve, slot).unwrap().number;
        assert_eq!((number(&start, 2), number(&start, 7)), (1, 2));
        assert_eq!((number(&end, 2), number(&end, 7)), (2, 1));
    }

    #[test]
    fn neighbours_follow_the_frequency_and_stop_at_the_ends() {
        let curve = curve(&[
            (0, peak(5000.0, 0.0)),
            (3, peak(100.0, 0.0)),
            (5, peak(100.0, 0.0)),
            (9, peak(30.0, 0.0)),
        ]);
        assert_eq!(by_frequency(&curve), [9, 3, 5, 0], "equal ones by slot");
        let walk = |forward| [9, 3, 5, 0].map(|slot| neighbour(&curve, slot, forward));
        assert_eq!(walk(true), [Some(3), Some(5), Some(0), None]);
        assert_eq!(walk(false), [None, Some(9), Some(3), Some(5)]);
        assert!(by_frequency(&EqCurve::flat()).is_empty());
    }

    #[test]
    fn a_new_point_is_a_peak_in_the_first_free_slot() {
        let start = curve(&[(0, peak(100.0, 3.0)), (2, peak(50.0, 3.0))]);
        let (end, slot) = add_at(&start, &PLOT, (200.2, 153.0)).unwrap();
        assert_eq!(slot, 1);
        assert_eq!(end.bands[1], Some(peak(201.0, 4.5)));
        assert_eq!(
            (end.bands[0], end.bands[2]),
            (start.bands[0], start.bands[2])
        );
        let (end, slot) = add(&end, 90_000.0, -90.0).unwrap();
        assert_eq!((slot, end.bands[3]), (3, Some(peak(20_000.0, -12.0))));
        assert_eq!(
            Some(NEW_POINT_Q),
            EqCurve::from(EqGains::flat()).bands[0].map(|band| band.q)
        );
    }

    #[test]
    fn the_tenth_point_fits_and_the_eleventh_does_not() {
        let mut nine = full();
        nine.bands[6] = None;
        let (ten, slot) = add(&nine, 440.0, 1.0).unwrap();
        assert_eq!((slot, by_frequency(&ten).len()), (6, 10));
        assert_eq!(add(&ten, 440.0, 1.0), None);
        assert_eq!(add_at(&ten, &PLOT, (200.0, 100.0)), None);
    }

    #[test]
    fn removing_leaves_the_others_in_their_slots() {
        let start = curve(&[(1, peak(100.0, 3.0)), (4, peak(1000.0, 3.0))]);
        let one = remove(&start, 1);
        assert_eq!(one, curve(&[(4, peak(1000.0, 3.0))]));
        assert!(!one.is_flat());
        let none = remove(&one, 4);
        assert!(none.is_flat());
        assert_eq!(none, EqCurve::flat());
    }

    #[test]
    fn a_point_without_the_mouse_goes_into_the_widest_gap() {
        close(free_hz(&EqCurve::flat()), 632.4555, 0.1);
        // Just right and just left of the middle.
        close(free_hz(&curve(&[(0, peak(640.0, 0.0))])), 113.14, 0.1);
        close(free_hz(&curve(&[(0, peak(620.0, 0.0))])), 3521.36, 0.1);
        let high = curve(&[(0, peak(200.0, 0.0)), (1, peak(50.0, 0.0))]);
        close(free_hz(&high), 2000.0, 0.1);
        let ends = curve(&[(0, peak(20.0, 0.0)), (1, peak(20_000.0, 0.0))]);
        close(free_hz(&ends), 632.4555, 0.1);
        // Ten in a row never land on each other.
        let mut curve = EqCurve::flat();
        for _ in 0..BANDS {
            (curve, _) = add(&curve, free_hz(&curve), 0.0).unwrap();
        }
        let hz: Vec<f32> = by_frequency(&curve)
            .into_iter()
            .map(|slot| curve.bands[slot].unwrap().hz)
            .collect();
        assert_eq!(hz.len(), BANDS);
        assert!(hz.windows(2).all(|pair| pair[1] / pair[0] > 1.3), "{hz:?}");
    }

    #[test]
    fn a_narrow_peak_made_a_shelf_gets_the_steepest_shelf() {
        let start = curve(&[(3, band(BandKind::Peak, 80.0, 3.0, 3.0))]);
        let share = |curve: &EqCurve| width_share(&curve.bands[3].unwrap());
        close(share(&start), 0.2314, 0.001);
        let shelf = set_kind(&start, 3, BandKind::LowShelf);
        assert_eq!(
            shelf.bands[3],
            Some(band(BandKind::LowShelf, 80.0, 3.0, MAX_SHELF_Q))
        );
        assert_eq!(share(&shelf), 0.0);
        let back = set_kind(&shelf, 3, BandKind::Peak).bands[3].unwrap();
        assert_eq!((back.kind, back.q), (BandKind::Peak, MAX_SHELF_Q));
        // One a shelf may have stays.
        let wide = curve(&[(3, band(BandKind::Peak, 80.0, 3.0, 0.5))]);
        let shelf = set_kind(&wide, 3, BandKind::HighShelf).bands[3].unwrap();
        assert_eq!((shelf.kind, shelf.q), (BandKind::HighShelf, 0.5));
    }

    #[test]
    fn the_width_control_covers_the_range_of_each_kind() {
        for (kind, narrowest) in [
            (BandKind::Peak, MAX_Q),
            (BandKind::LowShelf, MAX_SHELF_Q),
            (BandKind::HighShelf, MAX_SHELF_Q),
        ] {
            let start = curve(&[(8, band(kind, 80.0, 3.0, 0.4))]);
            for (share, q) in [
                (0.0, narrowest),
                (0.5, (narrowest * MIN_Q).sqrt()),
                (1.0, MIN_Q),
                (-1.0, narrowest),
                (2.0, MIN_Q),
            ] {
                let end = set_width(&start, 8, share).bands[8].unwrap();
                close(end.q, q, 1e-4);
                assert_eq!((end.kind, end.hz, end.db), (kind, 80.0, 3.0));
                close(width_share(&end), share.clamp(0.0, 1.0), 1e-4);
            }
        }
    }

    #[test]
    fn a_keyboard_step_is_a_twelfth_of_an_octave_or_half_a_decibel() {
        let start = curve(&[(0, peak(1000.0, 3.0)), (1, peak(700.0, 1.0))]);
        for (key, large, hz, db) in [
            (Nudge::Left, false, 944.0, 3.0),
            (Nudge::Right, false, 1059.0, 3.0),
            (Nudge::Up, false, 1000.0, 3.5),
            (Nudge::Down, false, 1000.0, 2.5),
            (Nudge::Left, true, 794.0, 3.0),
            (Nudge::Right, true, 1260.0, 3.0),
            (Nudge::Up, true, 1000.0, 5.0),
            (Nudge::Down, true, 1000.0, 1.0),
        ] {
            let end = nudge(&start, 0, key, large);
            assert_eq!(end.bands[0], Some(peak(hz, db)), "{key:?} {large}");
            assert_eq!(end.bands[1], start.bands[1]);
        }
        // From between two steps: onto one.
        let between = curve(&[(0, peak(1000.0, 1.3))]);
        let db = |key| nudge(&between, 0, key, false).bands[0].unwrap().db;
        assert_eq!((db(Nudge::Up), db(Nudge::Down)), (2.0, 1.0));
    }

    #[test]
    fn keyboard_steps_stop_at_the_ends_and_never_stick() {
        for (key, hz, db, end) in [
            (Nudge::Left, 20.0, 0.0, (20.0, 0.0)),
            (Nudge::Right, 20_000.0, 0.0, (20_000.0, 0.0)),
            (Nudge::Up, 500.0, 12.0, (500.0, 12.0)),
            (Nudge::Down, 500.0, -12.0, (500.0, -12.0)),
            // The last step is cut short.
            (Nudge::Left, 21.0, 0.0, (20.0, 0.0)),
            (Nudge::Right, 19_500.0, 0.0, (20_000.0, 0.0)),
            (Nudge::Up, 500.0, 11.5, (500.0, 12.0)),
            (Nudge::Down, 500.0, -11.5, (500.0, -12.0)),
        ] {
            for large in [false, true] {
                let band = nudge(&curve(&[(0, peak(hz, db))]), 0, key, large).bands[0].unwrap();
                assert_eq!((band.hz, band.db), end, "{key:?} {large}");
            }
        }
        // Every step on the way moves the point and changes its text.
        for (key, from, to) in [
            (Nudge::Right, 20.0, 20_000.0),
            (Nudge::Left, 20_000.0, 20.0),
        ] {
            let mut at = curve(&[(0, peak(from, 0.0))]);
            let mut steps = 0;
            while at.bands[0].unwrap().hz != to {
                let next = nudge(&at, 0, key, false);
                let text = |curve| point_label(curve, 0).unwrap().hz;
                assert_ne!(text(&at), text(&next));
                at = next;
                steps += 1;
                assert!(steps < 130, "stuck");
            }
            assert!(steps > 110, "{steps}");
        }
    }

    #[test]
    fn point_texts_read_in_hertz_and_decibels() {
        for (hz, text) in [
            (20.0, "20 Hz"),
            (31.25, "31 Hz"),
            (999.0, "999 Hz"),
            (999.4, "999 Hz"),
            (999.6, "1 kHz"),
            (1000.0, "1 kHz"),
            (1050.0, "1.05 kHz"),
            (1200.0, "1.2 kHz"),
            (9990.0, "9.99 kHz"),
            (9999.0, "10 kHz"),
            (10_000.0, "10 kHz"),
            (12_345.0, "12.3 kHz"),
            (20_000.0, "20 kHz"),
        ] {
            assert_eq!(hz_text(hz), text);
        }
        for (db, text) in [
            (-12.0, "−12 dB"),
            (-0.5, "−0.5 dB"),
            (-0.04, "0 dB"),
            (0.0, "0 dB"),
            (0.04, "0 dB"),
            (0.5, "+0.5 dB"),
            (1.26, "+1.3 dB"),
            (4.5, "+4.5 dB"),
            (12.0, "+12 dB"),
        ] {
            assert_eq!(db_text(db), text);
        }
        let shelf = band(BandKind::HighShelf, 1200.0, 4.5, 0.5);
        let curve = curve(&[(0, shelf), (4, peak(60.0, -1.0))]);
        assert_eq!(
            point_label(&curve, 0),
            Some(PointLabel {
                number: 2,
                kind: BandKind::HighShelf,
                hz: "1.2 kHz".to_string(),
                db: "+4.5 dB".to_string(),
            })
        );
    }

    #[test]
    fn a_points_frequency_takes_its_unit_from_the_language() {
        for (locale, hz, text) in [
            ("en", 999.0, "999 Hz"),
            ("en", 1000.0, "1 kHz"),
            ("ru", 999.0, "999 Гц"),
            ("ru", 1000.0, "1 кГц"),
            ("ru", 1050.0, "1.05 кГц"),
            ("uk", 20.0, "20 Гц"),
            ("uk", 9999.0, "10 кГц"),
            ("uk", 12_345.0, "12.3 кГц"),
            ("ja", 500.0, "500 Hz"),
        ] {
            assert_eq!(hz_text_in(locale, hz), text, "{locale} {hz}");
        }
    }

    #[test]
    fn only_moved_sliders_become_points() {
        assert_eq!(points_of_sliders(EqGains::flat()), EqCurve::flat());
        let mut one = EqGains::flat();
        one.0[6] = -4.0;
        assert_eq!(points_of_sliders(one), curve(&[(6, peak(2000.0, -4.0))]));
        let all = EqGains([5.0, 4.0, 3.0, 1.0, -1.0, -1.0, 1.0, 3.0, 4.0, 5.0]);
        let points = points_of_sliders(all);
        assert_eq!(points, EqCurve::from(all));
        assert_eq!(by_frequency(&points).len(), BANDS);
        // The sound is that of the sliders.
        let some = EqGains([5.0, 0.0, 3.0, 0.0, 0.0, -1.0, 0.0, 3.0, 0.0, 5.0]);
        for hz in BAND_HZ {
            assert_eq!(
                response_db(&points_of_sliders(some), hz, CURVE_RATE),
                response_db(&some.into(), hz, CURVE_RATE)
            );
        }
    }

    #[test]
    fn a_keyboard_step_of_the_width_goes_to_both_ends_and_never_sticks() {
        for kind in [BandKind::Peak, BandKind::LowShelf, BandKind::HighShelf] {
            let share = |curve: &EqCurve| width_share(&curve.bands[2].unwrap());
            let start = set_width(&curve(&[(2, band(kind, 80.0, 3.0, 0.5))]), 2, 0.5);
            for (wider, large, wanted) in [
                (true, false, 0.55),
                (false, false, 0.45),
                (true, true, 0.7),
                (false, true, 0.3),
            ] {
                close(share(&step_width(&start, 2, wider, large)), wanted, 1e-3);
            }
            for (wider, end) in [(true, 1.0), (false, 0.0)] {
                let mut now = start;
                for step in 0.. {
                    assert!(step <= 20, "{kind:?} sticks at {}", share(&now));
                    // As it comes back from the service.
                    let next = EqPoints::from_curve(&step_width(&now, 2, wider, false)).curve();
                    if next == now {
                        break;
                    }
                    assert_eq!(share(&next) > share(&now), wider);
                    now = next;
                }
                assert_eq!(share(&now), end, "{kind:?}");
                assert_eq!(step_width(&now, 2, wider, true), now);
                assert_ne!(step_width(&now, 2, !wider, false), now);
            }
            assert_eq!(step_width(&start, 3, true, false), start, "an empty slot");
            assert_eq!(step_width(&start, BANDS, true, false), start);
        }
    }
}
