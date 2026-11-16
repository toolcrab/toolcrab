//! What the monitor shows: its rows, the model lines, the quick-strip texts, the CLI table and
//! the sizes. Pure, no GPUI.

use toolcrab_ui::tokens;

use crate::service::snapshot::{Pressure, Snapshot, clamp_percent, format_bytes};

/// Longer model names are cut with an ellipsis.
pub const MAX_NAME_CHARS: usize = 40;
pub const ROW_HEIGHT: f32 = 30.0;
pub const MODEL_ROW_HEIGHT: f32 = 22.0;
pub const SPARKLINE_HEIGHT: f32 = 24.0;
/// Shown before the first snapshot arrives.
pub const WAITING_TEXT: &str = "Reading the system load…";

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

/// One load row: label, value text, the bar's fill (0–1; `None`: no value, no bar fill).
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

/// GPU, CPU, memory and (when there is swap) swap.
pub fn rows(snapshot: &Snapshot) -> Vec<Row> {
    let mut rows = vec![
        Row {
            label: "GPU",
            value: snapshot.gpu_percent.map_or("—".into(), percent_text),
            fill: snapshot.gpu_percent.map(fill),
            tone: Tone::Normal,
        },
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
    ];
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

/// `GPU 37%`, or `GPU —` without a value.
pub fn gpu_indicator(snapshot: Option<&Snapshot>) -> String {
    match snapshot.and_then(|snapshot| snapshot.gpu_percent) {
        Some(percent) => format!("GPU {}", percent_text(percent)),
        None => "GPU —".into(),
    }
}

/// `RAM 61%` and its pressure colour (`RAM —` before the first snapshot).
pub fn memory_indicator(snapshot: Option<&Snapshot>) -> (String, Tone) {
    match snapshot {
        Some(snapshot) => (
            format!("RAM {}", percent_text(snapshot.memory_percent())),
            Tone::of(snapshot.pressure),
        ),
        None => ("RAM —".into(), Tone::Normal),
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

/// The bar heights (0–1) of the GPU sparkline, oldest first.
pub fn sparkline(history: &[f64]) -> Vec<f32> {
    history.iter().map(|percent| fill(*percent)).collect()
}

/// The section's height: rows, the sparkline (when there is a GPU value) and the models.
pub fn section_height(rows: usize, sparkline: bool, models: usize) -> f32 {
    let rows = rows.max(1) as f32 * ROW_HEIGHT;
    let sparkline = if sparkline {
        SPARKLINE_HEIGHT + tokens::GAP
    } else {
        0.0
    };
    let models = if models == 0 {
        0.0
    } else {
        tokens::GAP + models as f32 * MODEL_ROW_HEIGHT
    };
    rows + sparkline + models
}

/// The status as a small text table, for the CLI.
pub fn table(snapshot: &Snapshot) -> String {
    let mut lines: Vec<String> = rows(snapshot)
        .into_iter()
        .map(|row| format!("{:<7} {}", row.label, row.value))
        .collect();
    lines[2].push_str(match snapshot.pressure {
        Pressure::Normal => "",
        Pressure::Warning => "  (memory pressure: warning)",
        Pressure::Critical => "  (memory pressure: critical)",
    });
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
            rows(snapshot)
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
        assert_eq!(rows(&swapping)[3].fill, Some(0.5));
    }

    #[test]
    fn row_values_bars_and_the_pressure_colour() {
        let rows = rows(&snapshot());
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
        let rows = super::rows(&no_gpu);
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
    fn the_sparkline_and_the_height() {
        assert_eq!(
            sparkline(&[0.0, 50.0, 100.0, f64::NAN, 150.0]),
            [0.0, 0.5, 1.0, 0.0, 1.0]
        );
        let base = section_height(3, false, 0);
        assert_eq!(base, 3.0 * ROW_HEIGHT);
        assert_eq!(section_height(4, false, 0), base + ROW_HEIGHT);
        assert_eq!(
            section_height(3, true, 0),
            base + SPARKLINE_HEIGHT + tokens::GAP
        );
        assert_eq!(
            section_height(3, false, 2),
            base + tokens::GAP + 2.0 * MODEL_ROW_HEIGHT
        );
        assert_eq!(section_height(0, false, 0), ROW_HEIGHT, "the waiting line");
    }

    #[test]
    fn the_table_lists_rows_pressure_and_models() {
        let text = table(&Snapshot {
            pressure: Pressure::Warning,
            ..snapshot()
        });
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
