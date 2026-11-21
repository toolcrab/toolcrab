//! The monitor's cards: their order and width from the config, and how they fill one or two
//! columns. Pure.

use toolcrab_platform::{Capabilities, Capability};

/// The cards, in their default order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CardId {
    Cpu,
    Memory,
    Gpu,
}

impl CardId {
    pub const ALL: [CardId; 3] = [CardId::Cpu, CardId::Memory, CardId::Gpu];
    /// Full width by default.
    pub const DEFAULT_WIDE: [CardId; 1] = [CardId::Gpu];

    pub fn name(self) -> &'static str {
        match self {
            CardId::Cpu => "cpu",
            CardId::Memory => "memory",
            CardId::Gpu => "gpu",
        }
    }

    pub fn from_name(name: &str) -> Option<CardId> {
        CardId::ALL
            .into_iter()
            .find(|card| card.name().eq_ignore_ascii_case(name.trim()))
    }

    /// The capability the card needs besides the monitor's.
    pub fn needs(self) -> Option<Capability> {
        match self {
            CardId::Gpu => Some(Capability::GpuSample),
            CardId::Cpu | CardId::Memory => None,
        }
    }
}

/// The cards of `order` that `capabilities` offers, in that order.
pub fn offered(order: Vec<CardId>, capabilities: &Capabilities) -> Vec<CardId> {
    order
        .into_iter()
        .filter(|card| capabilities.offers(card.needs()))
        .collect()
}

pub use toolcrab_ui::layout::{Span, rows};

/// The card order from `[monitor] cards`: unknown and repeated ids dropped, missing ones
/// appended in their default order.
pub fn card_order(configured: Option<&[String]>) -> Vec<CardId> {
    let mut order: Vec<CardId> = Vec::new();
    for name in configured.into_iter().flatten() {
        if let Some(card) = CardId::from_name(name)
            && !order.contains(&card)
        {
            order.push(card);
        }
    }
    for card in CardId::ALL {
        if !order.contains(&card) {
            order.push(card);
        }
    }
    order
}

/// The full-width cards from `[monitor] wide` (`None`: the default).
pub fn wide_cards(configured: Option<&[String]>) -> Vec<CardId> {
    match configured {
        None => CardId::DEFAULT_WIDE.to_vec(),
        Some(names) => {
            let mut wide = Vec::new();
            for card in names.iter().filter_map(|name| CardId::from_name(name)) {
                if !wide.contains(&card) {
                    wide.push(card);
                }
            }
            wide
        }
    }
}

/// The `wide` list after making `card` full (`full`) or half width, in card order.
pub fn toggled_wide(wide: &[CardId], card: CardId, full: bool) -> Vec<String> {
    CardId::ALL
        .into_iter()
        .filter(|candidate| {
            if *candidate == card {
                full
            } else {
                wide.contains(candidate)
            }
        })
        .map(|card| card.name().to_string())
        .collect()
}

/// The section is this wide or wider: two columns.
pub const TWO_COLUMNS_FROM: f32 = 520.0;

pub fn columns(width: f32) -> usize {
    if width >= TWO_COLUMNS_FROM { 2 } else { 1 }
}

/// One row of cards: one across the row, or two halves side by side.
pub type Row<T = CardId> = toolcrab_ui::layout::Row<T>;

#[cfg(test)]
mod tests {
    use super::*;
    use CardId::*;
    use Span::*;

    fn names(list: &[&str]) -> Vec<String> {
        list.iter().map(|name| name.to_string()).collect()
    }

    #[test]
    fn the_order_drops_unknown_and_repeated_ids_and_appends_missing_ones() {
        assert_eq!(card_order(None), [Cpu, Memory, Gpu]);
        assert_eq!(card_order(Some(&names(&["gpu"]))), [Gpu, Cpu, Memory]);
        assert_eq!(
            card_order(Some(&names(&["disk", "MEMORY", "gpu", "memory"]))),
            [Memory, Gpu, Cpu]
        );
        assert_eq!(
            card_order(Some(&[])),
            [Cpu, Memory, Gpu],
            "empty: the default"
        );
    }

    #[test]
    fn a_session_without_gpu_load_drops_only_the_gpu_card_and_keeps_the_order() {
        use toolcrab_platform::Support;
        let order = card_order(Some(&names(&["gpu", "memory"])));
        assert_eq!(
            offered(order.clone(), &Capabilities::ALL),
            [Gpu, Memory, Cpu]
        );
        let linux = Capabilities::NONE.with(Capability::SystemSample, Support::Available);
        assert_eq!(offered(order.clone(), &linux), [Memory, Cpu]);
        assert_eq!(offered(vec![Gpu], &linux), [], "only the GPU");
        assert_eq!(offered(Vec::new(), &Capabilities::ALL), []);
    }

    #[test]
    fn wide_cards_default_to_the_gpu_and_an_empty_list_means_none() {
        assert_eq!(wide_cards(None), [Gpu]);
        assert!(wide_cards(Some(&[])).is_empty());
        assert_eq!(wide_cards(Some(&names(&["cpu", "x", "cpu"]))), [Cpu]);
        assert_eq!(toggled_wide(&[Gpu], Cpu, true), names(&["cpu", "gpu"]));
        assert_eq!(toggled_wide(&[Gpu], Gpu, false), Vec::<String>::new());
        assert_eq!(
            toggled_wide(&[Gpu], Gpu, true),
            names(&["gpu"]),
            "twice: once"
        );
    }

    #[test]
    fn the_column_count_follows_the_width() {
        assert_eq!(columns(0.0), 1);
        assert_eq!(columns(TWO_COLUMNS_FROM - 0.5), 1);
        assert_eq!(columns(TWO_COLUMNS_FROM), 2, "at the threshold");
        assert_eq!(columns(900.0), 2);
    }

    #[test]
    fn one_column_puts_every_card_on_its_own_row() {
        let cards = [(Cpu, Half), (Memory, Half), (Gpu, Full)];
        assert_eq!(
            rows(&cards, 1),
            [Row::Full(Cpu), Row::Full(Memory), Row::Full(Gpu)]
        );
        assert_eq!(rows::<CardId>(&[], 1), []);
        assert_eq!(rows::<CardId>(&[], 2), []);
    }

    #[test]
    fn two_columns_pair_neighbouring_halves_and_stretch_a_lone_one() {
        assert_eq!(
            rows(&[(Cpu, Half), (Memory, Half), (Gpu, Full)], 2),
            [Row::Pair(Cpu, Memory), Row::Full(Gpu)],
            "the default"
        );
        assert_eq!(
            rows(&[(Cpu, Half), (Gpu, Full), (Memory, Half)], 2),
            [Row::Full(Cpu), Row::Full(Gpu), Row::Full(Memory)],
            "a full card between two halves leaves both alone"
        );
        assert_eq!(
            rows(&[(Cpu, Half), (Memory, Half), (Gpu, Half)], 2),
            [Row::Pair(Cpu, Memory), Row::Full(Gpu)],
            "the third half has no partner"
        );
        assert_eq!(
            rows(&[(Cpu, Full), (Memory, Full), (Gpu, Full)], 2),
            [Row::Full(Cpu), Row::Full(Memory), Row::Full(Gpu)]
        );
        assert_eq!(rows(&[(Gpu, Half)], 2), [Row::Full(Gpu)]);
        assert_eq!(
            rows(&[(Gpu, Full), (Cpu, Half), (Memory, Half)], 2),
            [Row::Full(Gpu), Row::Pair(Cpu, Memory)]
        );
    }
}
