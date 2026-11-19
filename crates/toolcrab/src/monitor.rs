//! The system monitor's app side: its `[monitor]` settings.

use gpui::{App, Global};
use toolcrab_monitor::service::layout::{CardId, toggled_wide, wide_cards};
use toolcrab_monitor::ui::MonitorModel;
use toolcrab_monitor::{ID, MonitorSettings};
use toolcrab_ui::tokens;

use crate::settings;

/// The monitor state as a GPUI entity, for the section and the quick strip.
pub struct MonitorUi(pub gpui::Entity<MonitorModel>);

impl Global for MonitorUi {}

/// The `[monitor]` section, or its defaults when it is broken.
pub fn monitor_settings(cx: &App) -> MonitorSettings {
    settings::section(cx, ID)
}

/// Gives the feature the saved settings (at start and after every change).
pub fn apply(cx: &mut App) {
    let settings = monitor_settings(cx);
    if let Some(ui) = cx.try_global::<MonitorUi>() {
        ui.0.read(cx).handle().apply(&settings);
    }
}

/// The section's width in the popover (one column).
pub const POPOVER_WIDTH: f32 = tokens::PANEL_WIDTH - 2.0 * tokens::PANEL_PADDING;
/// The section's width in the island before it is measured.
pub fn island_content_width() -> f32 {
    toolcrab_island::ui::island_inner_width(toolcrab_monitor::ui::ISLAND_WIDTH)
}

/// Saves a card as full (`full`) or half width in `[monitor] wide` and applies it at once.
pub fn set_wide(card: CardId, full: bool, cx: &mut App) {
    let wide = wide_cards(monitor_settings(cx).wide.as_deref());
    let list = toggled_wide(&wide, card, full);
    settings::update(cx, |settings| settings.set_key(ID, "wide", list));
    apply(cx);
}

/// Saves the card order `[monitor] cards` after a drag (nothing when it did not change).
pub fn set_order(order: Vec<CardId>, cx: &mut App) {
    let current =
        toolcrab_monitor::service::layout::card_order(monitor_settings(cx).cards.as_deref());
    if order == current {
        return;
    }
    let list: Vec<String> = order.iter().map(|card| card.name().to_string()).collect();
    settings::update(cx, |settings| settings.set_key(ID, "cards", list));
    apply(cx);
}
