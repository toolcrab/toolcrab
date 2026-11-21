//! What the monitor shows: the cards and the quick-strip texts (in the UI language), the model
//! lines, the CLI rows and table (English) and the sizes. Pure, no GPUI.

use toolcrab_ui::{QuickKind, QuickShape, i18n, t, tokens};

use crate::service::history::{HISTORY_CAPACITY, Metric};
use crate::service::layout::{CardId, Row as LayoutRow};
use crate::service::snapshot::{Pressure, Snapshot, clamp_percent, share};
use toolcrab_ui::i18n::bytes as format_bytes;

/// Longer model names are cut with an ellipsis.
pub const MAX_NAME_CHARS: usize = 40;
pub const ROW_HEIGHT: f32 = 30.0;
pub const MODEL_ROW_HEIGHT: f32 = 20.0;
/// The parts of a card.
pub const CARD_PADDING: f32 = 8.0;
pub const CARD_HEADER: f32 = 22.0;
pub const CARD_GAP: f32 = 8.0;
pub const INNER_GAP: f32 = 4.0;
pub const GRAPH_HEIGHT: f32 = 36.0;
pub const BAR_HEIGHT: f32 = 4.0;
pub const SWAP_LINE: f32 = 16.0;
/// Graph bars: this wide, one sample per pitch, the newest at the right edge.
pub const GRAPH_BAR: f32 = 2.0;
pub const GRAPH_PITCH: f32 = 3.0;
/// A card's compact form in the island's widget panel: the title-and-value line, then the
/// graph in the rest of the widget.
pub const WIDGET_LINE: f32 = 14.0;
pub const WIDGET_GRAPH: f32 =
    tokens::WIDGET_HEIGHT - 2.0 * tokens::WIDGET_PADDING - WIDGET_LINE - INNER_GAP;
const _: () = assert!(WIDGET_GRAPH >= 10.0);

/// How a value is coloured.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    Normal,
    Warning,
    Danger,
}

impl Tone {
    pub fn of(pressure: Pressure) -> Tone {
        match pressure {
            Pressure::Normal => Tone::Normal,
            Pressure::Warning => Tone::Warning,
            Pressure::Critical => Tone::Danger,
        }
    }
}

/// One load row of the CLI table: label, value text, the bar's fill (0–1; `None`: no value, no
/// bar fill).
#[derive(Debug, Clone, PartialEq)]
pub struct Row {
    pub label: &'static str,
    pub value: String,
    pub fill: Option<f32>,
    pub tone: Tone,
}

fn percent_text(percent: f64) -> String {
    format!("{:.0}%", clamp_percent(percent))
}

fn fill(percent: f64) -> f32 {
    (clamp_percent(percent) / 100.0) as f32
}

/// GPU (when `gpu`: the session has GPU load), CPU, memory and (when there is swap) swap, in
/// English.
pub fn rows(snapshot: &Snapshot, gpu: bool) -> Vec<Row> {
    let gpu_row = Row {
        label: "GPU",
        value: snapshot.gpu_percent.map_or("—".into(), percent_text),
        fill: snapshot.gpu_percent.map(fill),
        tone: Tone::Normal,
    };
    let mut rows: Vec<Row> = gpu.then_some(gpu_row).into_iter().collect();
    rows.extend([
        Row {
            label: "CPU",
            value: percent_text(snapshot.cpu_percent),
            fill: Some(fill(snapshot.cpu_percent)),
            tone: Tone::Normal,
        },
        Row {
            label: "Memory",
            value: format!(
                "{} of {}",
                format_bytes(snapshot.memory_used),
                format_bytes(snapshot.memory_total)
            ),
            fill: Some(fill(snapshot.memory_percent())),
            tone: Tone::of(snapshot.pressure),
        },
    ]);
    if snapshot.swap_total > 0 {
        rows.push(Row {
            label: "Swap",
            value: format!(
                "{} of {}",
                format_bytes(snapshot.swap_used),
                format_bytes(snapshot.swap_total)
            ),
            fill: Some(fill(crate::service::snapshot::share(
                snapshot.swap_used,
                snapshot.swap_total,
            ))),
            tone: Tone::Normal,
        });
    }
    rows
}

/// One loaded model: runner, name (cut to `MAX_NAME_CHARS`) and size when known.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelLine {
    pub runner: &'static str,
    pub name: String,
    pub size: Option<String>,
}

/// The model lines; none when the switch is off or no runner reported a model.
pub fn model_lines(snapshot: &Snapshot, show_models: bool) -> Vec<ModelLine> {
    if !show_models {
        return Vec::new();
    }
    snapshot
        .models
        .iter()
        .map(|model| ModelLine {
            runner: model.runner.label(),
            name: shorten(&model.name),
            size: model.size_bytes.map(format_bytes),
        })
        .collect()
}

fn shorten(name: &str) -> String {
    if name.chars().count() <= MAX_NAME_CHARS {
        return name.to_string();
    }
    let kept: String = name.chars().take(MAX_NAME_CHARS - 1).collect();
    format!("{kept}…")
}

/// A share for the UI, clamped to 0–100.
fn percent_label(percent: f64) -> String {
    i18n::percent(clamp_percent(percent))
}

/// `GPU 37%`, or `GPU —` without a value.
pub fn gpu_indicator(snapshot: Option<&Snapshot>) -> String {
    match snapshot.and_then(|snapshot| snapshot.gpu_percent) {
        Some(percent) => t!("monitor.quick.gpu.text", value = percent_label(percent)),
        None => t!("monitor.quick.gpu.none"),
    }
}

/// `RAM 61%` and its pressure colour (`RAM —` before the first snapshot).
pub fn memory_indicator(snapshot: Option<&Snapshot>) -> (String, Tone) {
    match snapshot {
        Some(snapshot) => (
            t!(
                "monitor.quick.memory.text",
                value = percent_label(snapshot.memory_percent())
            ),
            Tone::of(snapshot.pressure),
        ),
        None => (t!("monitor.quick.memory.none"), Tone::Normal),
    }
}

/// The widest indicator text ("GPU 100%", "RAM 100%").
pub const INDICATOR_CHARS: usize = 8;

/// The fixed width of an indicator: room for the widest text in the monospaced digits, the
/// icon and the padding, so the strip never moves when a number changes.
pub fn indicator_width() -> f32 {
    let text = INDICATOR_CHARS as f32 * tokens::QUICK_CHAR_WIDTH;
    (text + 14.0 + 2.0 * tokens::QUICK_GAP + 4.0).max(tokens::QUICK_INDICATOR_MIN_WIDTH)
}

/// An indicator's shape in the quick strip.
pub fn indicator_shape() -> QuickShape {
    QuickShape {
        kind: QuickKind::Indicator,
        width: indicator_width(),
    }
}

/// How many samples a graph `width` wide shows: one bar per pitch, at most the capacity.
pub fn visible_samples(width: f32) -> usize {
    if width.is_nan() || width < GRAPH_BAR {
        return 0;
    }
    let count = ((width - GRAPH_BAR) / GRAPH_PITCH).floor() as usize + 1;
    count.min(HISTORY_CAPACITY)
}

/// The bars of a graph `width` × `height` for `values` (oldest first, percent): (x, y,
/// width, height) each, the newest at the right edge, growing up from the bottom.
pub fn graph_bars(values: &[f64], width: f32, height: f32) -> Vec<(f32, f32, f32, f32)> {
    let count = visible_samples(width).min(values.len());
    values[values.len() - count..]
        .iter()
        .rev()
        .enumerate()
        .map(|(index, value)| {
            let bar = height * fill(*value);
            let x = width - GRAPH_BAR - index as f32 * GRAPH_PITCH;
            (x, height - bar, GRAPH_BAR, bar)
        })
        .collect()
}

/// What one card shows.
#[derive(Debug, Clone, PartialEq)]
pub struct Card {
    pub id: CardId,
    /// The title's key, looked up when drawn.
    pub title_key: &'static str,
    pub value: String,
    pub value_tone: Tone,
    pub metric: Metric,
    /// The fill (0–1) of the thin bar under the header (empty without a value).
    pub bar: f32,
    /// The swap line inside the memory card (none without swap).
    pub swap: Option<(String, f32)>,
    /// The loaded models inside the GPU card.
    pub models: Vec<ModelLine>,
}

/// The key of card `id`'s title.
pub fn card_title_key(id: CardId) -> &'static str {
    match id {
        CardId::Gpu => toolcrab_ui::key!("monitor.card.gpu"),
        CardId::Cpu => toolcrab_ui::key!("monitor.card.cpu"),
        CardId::Memory => toolcrab_ui::key!("monitor.card.memory"),
    }
}

pub fn card(id: CardId, snapshot: &Snapshot, show_models: bool) -> Card {
    let title_key = card_title_key(id);
    match id {
        CardId::Gpu => Card {
            id,
            title_key,
            value: snapshot
                .gpu_percent
                .map_or_else(|| t!("monitor.card.no_value"), percent_label),
            value_tone: Tone::Normal,
            metric: Metric::Gpu,
            bar: snapshot.gpu_percent.map_or(0.0, fill),
            swap: None,
            models: model_lines(snapshot, show_models),
        },
        CardId::Cpu => Card {
            id,
            title_key,
            value: percent_label(snapshot.cpu_percent),
            value_tone: Tone::Normal,
            metric: Metric::Cpu,
            bar: fill(snapshot.cpu_percent),
            swap: None,
            models: Vec::new(),
        },
        CardId::Memory => Card {
            id,
            title_key,
            value: t!(
                "monitor.card.memory_value",
                used = format_bytes(snapshot.memory_used),
                total = format_bytes(snapshot.memory_total)
            ),
            value_tone: Tone::of(snapshot.pressure),
            metric: Metric::Memory,
            bar: fill(snapshot.memory_percent()),
            swap: (snapshot.swap_total > 0).then(|| {
                (
                    t!(
                        "monitor.card.swap",
                        used = format_bytes(snapshot.swap_used),
                        total = format_bytes(snapshot.swap_total)
                    ),
                    fill(share(snapshot.swap_used, snapshot.swap_total)),
                )
            }),
            models: Vec::new(),
        },
    }
}

/// A card's height: padding, header, bar and graph (the same in every card, so cards side
/// by side line up), then the swap line and the models.
pub fn card_height(card: &Card) -> f32 {
    let mut height =
        2.0 * CARD_PADDING + CARD_HEADER + INNER_GAP + BAR_HEIGHT + INNER_GAP + GRAPH_HEIGHT;
    if card.swap.is_some() {
        height += INNER_GAP + SWAP_LINE + INNER_GAP + BAR_HEIGHT;
    }
    if !card.models.is_empty() {
        height += INNER_GAP + card.models.len() as f32 * MODEL_ROW_HEIGHT;
    }
    height
}

/// The height of the rows: each row as tall as its taller card, with gaps between rows.
pub fn section_height(rows: &[LayoutRow], height_of: impl Fn(CardId) -> f32) -> f32 {
    if rows.is_empty() {
        return ROW_HEIGHT;
    }
    let rows_height: f32 = rows
        .iter()
        .map(|row| match row {
            LayoutRow::Full(card) => height_of(*card),
            LayoutRow::Pair(left, right) => height_of(*left).max(height_of(*right)),
        })
        .sum();
    rows_height + (rows.len() - 1) as f32 * CARD_GAP
}

/// The status as a small text table, for the CLI (the GPU row when `gpu`, as `rows`).
pub fn table(snapshot: &Snapshot, gpu: bool) -> String {
    let pressure = match snapshot.pressure {
        Pressure::Normal => "",
        Pressure::Warning => "  (memory pressure: warning)",
        Pressure::Critical => "  (memory pressure: critical)",
    };
    let mut lines: Vec<String> = rows(snapshot, gpu)
        .into_iter()
        .map(|row| {
            let note = if row.label == "Memory" { pressure } else { "" };
            format!("{:<7} {}{note}", row.label, row.value)
        })
        .collect();
    for line in model_lines(snapshot, true) {
        let size = line
            .size
            .map(|size| format!("  {size}"))
            .unwrap_or_default();
        lines.push(format!("{:<7} {}{size}", line.runner, line.name));
    }
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::service::snapshot::{Model, Runner};

    const GIB: u64 = 1024 * 1024 * 1024;

    fn snapshot() -> Snapshot {
        Snapshot {
            cpu_percent: 12.4,
            gpu_percent: Some(37.5),
            memory_used: 61 * GIB,
            memory_total: 128 * GIB,
            pressure: Pressure::Normal,
            swap_used: 0,
            swap_total: 0,
            models: vec![Model {
                runner: Runner::LmStudio,
                name: "vendor/example-model".into(),
                size_bytes: None,
            }],
        }
    }

    #[test]
    fn rows_hide_swap_at_zero_and_show_it_otherwise() {
        let labels = |snapshot: &Snapshot| {
            rows(snapshot, true)
                .iter()
                .map(|row| row.label)
                .collect::<Vec<_>>()
        };
        assert_eq!(labels(&snapshot()), ["GPU", "CPU", "Memory"]);
        let swapping = Snapshot {
            swap_used: GIB,
            swap_total: 2 * GIB,
            ..snapshot()
        };
        assert_eq!(labels(&swapping), ["GPU", "CPU", "Memory", "Swap"]);
        assert_eq!(rows(&swapping, true)[3].fill, Some(0.5));
    }

    #[test]
    fn a_session_without_gpu_load_has_no_gpu_row_and_keeps_the_rest() {
        let labels = |snapshot: &Snapshot| {
            rows(snapshot, false)
                .iter()
                .map(|row| row.label)
                .collect::<Vec<_>>()
        };
        assert_eq!(
            labels(&snapshot()),
            ["CPU", "Memory"],
            "even with a reading"
        );
        let swapping = Snapshot {
            swap_used: GIB,
            swap_total: 2 * GIB,
            gpu_percent: None,
            ..snapshot()
        };
        assert_eq!(labels(&swapping), ["CPU", "Memory", "Swap"]);
        let text = table(
            &Snapshot {
                pressure: Pressure::Critical,
                ..swapping
            },
            false,
        );
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines[0], "CPU     12%");
        assert!(
            lines[1].ends_with("(memory pressure: critical)"),
            "{}",
            lines[1]
        );
        assert!(lines[2].starts_with("Swap"), "{}", lines[2]);
        assert!(!text.contains("GPU"));
    }

    #[test]
    fn row_values_bars_and_the_pressure_colour() {
        let rows = rows(&snapshot(), true);
        assert_eq!(rows[0].value, "38%", "rounded");
        assert_eq!(rows[0].fill, Some(0.375));
        assert_eq!(rows[1].value, "12%");
        assert_eq!(rows[2].value, "61.0 GB of 128.0 GB");
        assert_eq!(rows[2].tone, Tone::Normal);
        let no_gpu = Snapshot {
            gpu_percent: None,
            pressure: Pressure::Critical,
            ..snapshot()
        };
        let rows = super::rows(&no_gpu, true);
        assert_eq!((rows[0].value.as_str(), rows[0].fill), ("—", None));
        assert_eq!(rows[2].tone, Tone::Danger);
        assert_eq!(Tone::of(Pressure::Warning), Tone::Warning);
    }

    #[test]
    fn models_are_hidden_when_empty_or_switched_off_and_long_names_are_cut() {
        assert_eq!(model_lines(&snapshot(), true).len(), 1);
        assert!(model_lines(&snapshot(), false).is_empty(), "switch off");
        let none = Snapshot {
            models: Vec::new(),
            ..snapshot()
        };
        assert!(model_lines(&none, true).is_empty());
        let long = "x".repeat(MAX_NAME_CHARS + 10);
        let exact = "y".repeat(MAX_NAME_CHARS);
        let many = Snapshot {
            models: vec![
                Model {
                    runner: Runner::Ollama,
                    name: long,
                    size_bytes: Some(4 * GIB),
                },
                Model {
                    runner: Runner::Ollama,
                    name: exact.clone(),
                    size_bytes: None,
                },
            ],
            ..snapshot()
        };
        let lines = model_lines(&many, true);
        assert_eq!(lines[0].name.chars().count(), MAX_NAME_CHARS);
        assert!(lines[0].name.ends_with('…'));
        assert_eq!(lines[0].size.as_deref(), Some("4.0 GB"));
        assert_eq!(lines[1].name, exact, "exactly at the limit stays whole");
        assert_eq!(lines[1].runner, "Ollama");
    }

    #[test]
    fn indicator_texts_and_their_fixed_width() {
        assert_eq!(gpu_indicator(Some(&snapshot())), "GPU 38%");
        assert_eq!(gpu_indicator(None), "GPU —");
        let full = Snapshot {
            gpu_percent: Some(100.0),
            memory_used: 128 * GIB,
            pressure: Pressure::Warning,
            ..snapshot()
        };
        assert_eq!(gpu_indicator(Some(&full)), "GPU 100%");
        assert_eq!(
            memory_indicator(Some(&full)),
            ("RAM 100%".into(), Tone::Warning)
        );
        assert_eq!(memory_indicator(Some(&snapshot())).0, "RAM 48%");
        assert_eq!(memory_indicator(None), ("RAM —".into(), Tone::Normal));
        for text in [gpu_indicator(Some(&full)), memory_indicator(Some(&full)).0] {
            assert!(text.chars().count() <= INDICATOR_CHARS, "{text}");
        }
        assert!(indicator_width() >= tokens::QUICK_INDICATOR_MIN_WIDTH);
    }

    #[test]
    fn visible_samples_follow_the_width() {
        assert_eq!(visible_samples(0.0), 0);
        assert_eq!(visible_samples(f32::NAN), 0);
        assert_eq!(visible_samples(GRAPH_BAR - 0.1), 0, "narrower than one bar");
        assert_eq!(visible_samples(GRAPH_BAR), 1, "exactly one bar");
        assert_eq!(
            visible_samples(GRAPH_BAR + GRAPH_PITCH),
            2,
            "exact fit of two"
        );
        assert_eq!(visible_samples(GRAPH_BAR + GRAPH_PITCH - 0.1), 1);
        assert_eq!(visible_samples(300.0), 100);
        assert_eq!(
            visible_samples(10_000.0),
            HISTORY_CAPACITY,
            "never past the capacity"
        );
    }

    #[test]
    fn graph_bars_start_at_the_right_edge_and_grow_from_the_bottom() {
        let bars = graph_bars(&[10.0, 50.0, 100.0], 20.0, 10.0);
        assert_eq!(bars.len(), 3, "more room than samples: all of them");
        assert_eq!(
            bars[0],
            (20.0 - GRAPH_BAR, 0.0, GRAPH_BAR, 10.0),
            "the newest, full"
        );
        assert_eq!(
            bars[1],
            (20.0 - GRAPH_BAR - GRAPH_PITCH, 5.0, GRAPH_BAR, 5.0)
        );
        assert_eq!(bars[2].3, 1.0, "the oldest is the leftmost");
        let many: Vec<f64> = (0..50).map(f64::from).collect();
        let bars = graph_bars(&many, GRAPH_BAR + GRAPH_PITCH, 10.0);
        assert_eq!(bars.len(), 2, "fewer bars than samples");
        assert_eq!(bars[0].3, 10.0 * 49.0 / 100.0, "the newest shown");
        assert!(graph_bars(&many, 0.0, 10.0).is_empty());
        assert!(graph_bars(&[], 100.0, 10.0).is_empty());
        assert!(bars.iter().all(|(x, ..)| *x >= 0.0));
    }

    #[test]
    fn cards_carry_their_value_bar_swap_and_models() {
        let gpu = card(CardId::Gpu, &snapshot(), true);
        assert_eq!(
            (t!(gpu.title_key), gpu.value.as_str(), gpu.bar),
            ("GPU".to_string(), "38%", 0.375)
        );
        assert_eq!(gpu.models.len(), 1, "models live in the GPU card");
        assert!(
            card(CardId::Gpu, &snapshot(), false).models.is_empty(),
            "switch off"
        );
        let cpu = card(CardId::Cpu, &snapshot(), true);
        assert!(cpu.models.is_empty() && cpu.swap.is_none());
        assert!((cpu.bar - 0.124).abs() < 1e-6, "CPU has its bar again");
        let no_gpu = Snapshot {
            gpu_percent: None,
            ..snapshot()
        };
        let blank = card(CardId::Gpu, &no_gpu, true);
        assert_eq!(
            (blank.value.as_str(), blank.bar),
            ("—", 0.0),
            "no value: a dash and an empty bar"
        );
        assert_eq!(t!(cpu.title_key), "CPU");
        let memory = card(CardId::Memory, &snapshot(), true);
        assert_eq!(t!(memory.title_key), "Memory");
        assert_eq!(memory.value, "61.0 GB of 128.0 GB");
        assert_eq!(memory.bar, 61.0 / 128.0);
        assert_eq!(memory.swap, None, "no swap: no swap line");
        assert!(memory.models.is_empty());
        let swapping = Snapshot {
            swap_used: GIB,
            swap_total: 4 * GIB,
            pressure: Pressure::Critical,
            ..snapshot()
        };
        let memory = card(CardId::Memory, &swapping, true);
        assert_eq!(memory.swap, Some(("Swap 1.0 GB of 4.0 GB".into(), 0.25)));
        let over = Snapshot {
            cpu_percent: 140.0,
            ..snapshot()
        };
        assert_eq!(
            card(CardId::Cpu, &over, true).value,
            "100%",
            "clamped like the CLI row"
        );
        assert_eq!(rows(&over, true)[1].value, "100%");
        assert_eq!(memory.value_tone, Tone::Danger);
    }

    #[test]
    fn card_heights_add_their_parts_and_rows_take_the_taller_card() {
        let base =
            2.0 * CARD_PADDING + CARD_HEADER + INNER_GAP + BAR_HEIGHT + INNER_GAP + GRAPH_HEIGHT;
        let cpu = card(CardId::Cpu, &snapshot(), true);
        assert_eq!(card_height(&cpu), base);
        let memory = card(CardId::Memory, &snapshot(), true);
        assert_eq!(
            card_height(&memory),
            base,
            "the same structure: rows line up"
        );
        let swapping = Snapshot {
            swap_used: GIB,
            swap_total: 2 * GIB,
            ..snapshot()
        };
        assert_eq!(
            card_height(&card(CardId::Memory, &swapping, true)),
            base + INNER_GAP + SWAP_LINE + INNER_GAP + BAR_HEIGHT
        );
        let gpu = card(CardId::Gpu, &snapshot(), true);
        assert_eq!(card_height(&gpu), base + INNER_GAP + MODEL_ROW_HEIGHT);
        let height = |id: CardId| card_height(&card(id, &snapshot(), true));
        let one_column = [
            LayoutRow::Full(CardId::Cpu),
            LayoutRow::Full(CardId::Memory),
            LayoutRow::Full(CardId::Gpu),
        ];
        assert_eq!(
            section_height(&one_column, height),
            height(CardId::Cpu) + height(CardId::Memory) + height(CardId::Gpu) + 2.0 * CARD_GAP
        );
        let two_columns = [
            LayoutRow::Pair(CardId::Cpu, CardId::Memory),
            LayoutRow::Full(CardId::Gpu),
        ];
        assert_eq!(
            section_height(&two_columns, height),
            height(CardId::Memory) + height(CardId::Gpu) + CARD_GAP
        );
        assert_eq!(section_height(&[], height), ROW_HEIGHT, "the waiting line");
    }

    #[test]
    fn the_table_lists_rows_pressure_and_models() {
        let text = table(
            &Snapshot {
                pressure: Pressure::Warning,
                ..snapshot()
            },
            true,
        );
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines[0], "GPU     38%");
        assert!(
            lines[2].ends_with("(memory pressure: warning)"),
            "{}",
            lines[2]
        );
        assert!(
            lines[3].starts_with("LM Studio vendor/example-model"),
            "{}",
            lines[3]
        );
    }
}
