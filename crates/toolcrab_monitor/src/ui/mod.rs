//! The monitor section (popover and island) and the quick-strip indicators (gpui +
//! gpui-component). Every view that is drawn renews the sampler's lease, so the sampler runs
//! exactly while something shows its numbers; each new snapshot redraws the views.

pub mod logic;

use std::rc::Rc;

use futures::StreamExt;
use gpui::prelude::*;
use gpui::{AnyView, App, Context, Entity, Hsla, Subscription, Window, div, px, relative};
use gpui_component::{ActiveTheme, h_flex, v_flex};
use toolcrab_ui::{Lucide, QuickItem, Section, tokens};

use crate::MonitorHandle;
use logic::*;

pub const GPU_QUICK_ID: &str = "monitor.gpu";
pub const MEMORY_QUICK_ID: &str = "monitor.memory";

/// The monitor state as a GPUI entity, redrawn on every new snapshot.
pub struct MonitorModel {
    handle: MonitorHandle,
}

impl MonitorModel {
    /// Creates the model and starts listening for snapshots. Create it once per app.
    pub fn new(handle: MonitorHandle, cx: &mut App) -> Entity<Self> {
        let (sender, mut changes) = futures::channel::mpsc::unbounded::<()>();
        handle.on_change(move || {
            let _ = sender.unbounded_send(());
        });
        let model = cx.new(|_| Self { handle });
        let weak = model.downgrade();
        cx.spawn(async move |cx| {
            while changes.next().await.is_some() {
                if weak.update(cx, |_, cx| cx.notify()).is_err() {
                    return;
                }
            }
        })
        .detach();
        model
    }

    pub fn handle(&self) -> &MonitorHandle {
        &self.handle
    }

    /// The section's height for the last snapshot (before its view exists too).
    pub fn wanted_height(&self) -> f32 {
        let shared = self.handle.shared();
        match shared.snapshot() {
            Some(snapshot) => section_height(
                rows(&snapshot).len(),
                snapshot.gpu_percent.is_some(),
                model_lines(&snapshot, shared.shows_models()).len(),
            ),
            None => section_height(0, false, 0),
        }
    }
}

fn tone_color(tone: Tone, cx: &App) -> Option<Hsla> {
    match tone {
        Tone::Normal => None,
        Tone::Warning => Some(cx.theme().warning),
        Tone::Danger => Some(cx.theme().danger),
    }
}

pub fn section(model: Entity<MonitorModel>, window: &mut Window, cx: &mut App) -> Section {
    let view = cx.new(|cx| MonitorSection::new(model, window, cx));
    let height_view = view.clone();
    Section {
        id: crate::ID,
        title: "System monitor",
        icon: Lucide::Gauge.into(),
        view: AnyView::from(view),
        height: Rc::new(move |cx| height_view.read(cx).model.read(cx).wanted_height()),
        focus: Rc::new(|_, _| {}),
        preferred_width: None,
    }
}

pub struct MonitorSection {
    model: Entity<MonitorModel>,
    _model: Subscription,
}

impl MonitorSection {
    fn new(model: Entity<MonitorModel>, _: &mut Window, cx: &mut Context<Self>) -> Self {
        Self {
            _model: cx.observe(&model, |_, _, cx| cx.notify()),
            model,
        }
    }
}

fn bar(fill: Option<f32>, color: Hsla, track: Hsla) -> impl IntoElement {
    div().h(px(4.0)).w_full().rounded_full().bg(track).child(
        div()
            .h_full()
            .rounded_full()
            .bg(color)
            .w(relative(fill.unwrap_or(0.0))),
    )
}

impl Render for MonitorSection {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let handle = self.model.read(cx).handle().clone();
        let shared = handle.shared();
        // Drawn means watched: keep the sampler going.
        shared.keep_sampling();
        let theme = cx.theme();
        let (muted, accent, track, mono) = (
            theme.muted_foreground,
            theme.primary,
            theme.muted,
            theme.mono_font_family.clone(),
        );
        let Some(snapshot) = shared.snapshot() else {
            return v_flex()
                .h(px(ROW_HEIGHT))
                .justify_center()
                .text_size(px(tokens::TEXT_SMALL))
                .text_color(muted)
                .child(WAITING_TEXT)
                .into_any_element();
        };
        let rows = rows(&snapshot).into_iter().map(|row| {
            let color = tone_color(row.tone, cx);
            v_flex()
                .h(px(ROW_HEIGHT))
                .justify_center()
                .gap_1()
                .child(
                    h_flex()
                        .justify_between()
                        .text_size(px(tokens::TEXT_BODY))
                        .child(div().text_color(muted).child(row.label))
                        .child(
                            div()
                                .font_family(mono.clone())
                                .when_some(color, |this, color| this.text_color(color))
                                .child(row.value),
                        ),
                )
                .child(bar(row.fill, color.unwrap_or(accent), track))
        });
        let sparkline = snapshot.gpu_percent.is_some().then(|| {
            h_flex()
                .h(px(SPARKLINE_HEIGHT))
                .items_end()
                .gap(px(1.0))
                .children(sparkline(&shared.gpu_history()).into_iter().map(|height| {
                    div()
                        .w(px(3.0))
                        .h(relative(height.max(0.04)))
                        .bg(accent.opacity(0.7))
                }))
        });
        let models = model_lines(&snapshot, shared.shows_models());
        let models = (!models.is_empty()).then(|| {
            v_flex().children(models.into_iter().map(|line| {
                h_flex()
                    .h(px(MODEL_ROW_HEIGHT))
                    .gap(px(tokens::GAP))
                    .items_center()
                    .text_size(px(tokens::TEXT_SMALL))
                    .child(
                        div()
                            .w(px(64.0))
                            .flex_none()
                            .text_color(muted)
                            .child(line.runner),
                    )
                    .child(div().flex_1().min_w_0().truncate().child(line.name))
                    .children(line.size.map(|size| div().text_color(muted).child(size)))
            }))
        });
        v_flex()
            .gap(px(tokens::GAP))
            .child(v_flex().children(rows))
            .children(sparkline)
            .children(models)
            .into_any_element()
    }
}

/// The two read-only indicators: GPU load and memory (coloured by pressure).
pub fn quick_items(model: Entity<MonitorModel>, cx: &mut App) -> Vec<QuickItem> {
    [
        (GPU_QUICK_ID, "GPU load", Indicator::Gpu),
        (MEMORY_QUICK_ID, "Memory use", Indicator::Memory),
    ]
    .into_iter()
    .map(|(id, title, kind)| {
        let model = model.clone();
        let view = cx.new(|cx| QuickIndicator {
            _model: cx.observe(&model, |_, _, cx| cx.notify()),
            model,
            kind,
        });
        QuickItem {
            id,
            title,
            view: view.into(),
            width: indicator_width(),
        }
    })
    .collect()
}

#[derive(Clone, Copy)]
enum Indicator {
    Gpu,
    Memory,
}

struct QuickIndicator {
    model: Entity<MonitorModel>,
    kind: Indicator,
    _model: Subscription,
}

impl Render for QuickIndicator {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let handle = self.model.read(cx).handle().clone();
        handle.shared().keep_sampling();
        let snapshot = handle.shared().snapshot();
        let (icon, text, tone) = match self.kind {
            Indicator::Gpu => (
                Lucide::Gauge,
                gpu_indicator(snapshot.as_ref()),
                Tone::Normal,
            ),
            Indicator::Memory => {
                let (text, tone) = memory_indicator(snapshot.as_ref());
                (Lucide::MemoryStick, text, tone)
            }
        };
        let color = tone_color(tone, cx);
        div()
            .w(px(indicator_width()))
            .flex_none()
            .font_family(cx.theme().mono_font_family.clone())
            .when_some(color, |this, color| this.text_color(color))
            .child(toolcrab_ui::quick_indicator(icon, text))
    }
}
