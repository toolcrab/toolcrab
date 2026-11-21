//! Subscriptions: which change notifications to ask for, and how to read the ones that arrive.

use std::ops::{BitOr, BitOrAssign};

/// The kinds of objects to receive change events for; combine with `|`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct SubscriptionMask(pub u32);

impl SubscriptionMask {
    /// Nothing (cancels a subscription).
    pub const NONE: SubscriptionMask = SubscriptionMask(0);
    /// Sinks.
    pub const SINK: SubscriptionMask = SubscriptionMask(0x0001);
    /// Sources.
    pub const SOURCE: SubscriptionMask = SubscriptionMask(0x0002);
    /// Sink inputs.
    pub const SINK_INPUT: SubscriptionMask = SubscriptionMask(0x0004);
    /// Source outputs.
    pub const SOURCE_OUTPUT: SubscriptionMask = SubscriptionMask(0x0008);
    /// Modules.
    pub const MODULE: SubscriptionMask = SubscriptionMask(0x0010);
    /// Clients.
    pub const CLIENT: SubscriptionMask = SubscriptionMask(0x0020);
    /// Sample cache entries.
    pub const SAMPLE_CACHE: SubscriptionMask = SubscriptionMask(0x0040);
    /// The server itself (defaults changed, for example).
    pub const SERVER: SubscriptionMask = SubscriptionMask(0x0080);
    /// Cards.
    pub const CARD: SubscriptionMask = SubscriptionMask(0x0200);
    /// Every facility above.
    pub const ALL: SubscriptionMask = SubscriptionMask(0x02ff);

    /// Whether every bit of `other` is set.
    pub fn contains(self, other: SubscriptionMask) -> bool {
        self.0 & other.0 == other.0
    }
}

impl BitOr for SubscriptionMask {
    type Output = SubscriptionMask;

    fn bitor(self, rhs: SubscriptionMask) -> SubscriptionMask {
        SubscriptionMask(self.0 | rhs.0)
    }
}

impl BitOrAssign for SubscriptionMask {
    fn bitor_assign(&mut self, rhs: SubscriptionMask) {
        self.0 |= rhs.0;
    }
}

/// The kind of object a subscription event is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Facility {
    /// A sink.
    Sink,
    /// A source.
    Source,
    /// A sink input.
    SinkInput,
    /// A source output.
    SourceOutput,
    /// A module.
    Module,
    /// A client.
    Client,
    /// A sample cache entry.
    SampleCache,
    /// The server.
    Server,
    /// A card.
    Card,
    /// Any other code (the low 4 bits of the raw event; 8 is the obsolete autoload table).
    Unknown(u32),
}

/// What happened to the object.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ChangeKind {
    /// It appeared.
    New,
    /// One of its properties changed.
    Change,
    /// It went away.
    Remove,
    /// Any other code (bits 4-5 of the raw event, shifted down).
    Unknown(u32),
}

/// A decoded subscription event.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SubscriptionEvent {
    /// The kind of object.
    pub facility: Facility,
    /// What happened to it.
    pub kind: ChangeKind,
    /// Index of the object (for [`Facility::Server`], the protocol's invalid index).
    pub index: u32,
    /// The event word exactly as sent: facility in bits 0-3, kind in bits 4-5.
    pub raw: u32,
}

impl SubscriptionEvent {
    const FACILITY_MASK: u32 = 0x0f;
    const KIND_MASK: u32 = 0x30;

    /// Decodes the event word `raw` about the object `index`; no value is rejected.
    pub fn from_raw(raw: u32, index: u32) -> Self {
        let facility = match raw & Self::FACILITY_MASK {
            0 => Facility::Sink,
            1 => Facility::Source,
            2 => Facility::SinkInput,
            3 => Facility::SourceOutput,
            4 => Facility::Module,
            5 => Facility::Client,
            6 => Facility::SampleCache,
            7 => Facility::Server,
            9 => Facility::Card,
            other => Facility::Unknown(other),
        };
        let kind = match (raw & Self::KIND_MASK) >> 4 {
            0 => ChangeKind::New,
            1 => ChangeKind::Change,
            2 => ChangeKind::Remove,
            other => ChangeKind::Unknown(other),
        };
        SubscriptionEvent {
            facility,
            kind,
            index,
            raw,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_facility_and_kind_decodes_and_keeps_the_raw_word() {
        let facilities = [
            (0, Facility::Sink),
            (1, Facility::Source),
            (2, Facility::SinkInput),
            (3, Facility::SourceOutput),
            (4, Facility::Module),
            (5, Facility::Client),
            (6, Facility::SampleCache),
            (7, Facility::Server),
            (8, Facility::Unknown(8)),
            (9, Facility::Card),
            (10, Facility::Unknown(10)),
            (15, Facility::Unknown(15)),
        ];
        let kinds = [
            (0x00, ChangeKind::New),
            (0x10, ChangeKind::Change),
            (0x20, ChangeKind::Remove),
            (0x30, ChangeKind::Unknown(3)),
        ];
        for (f, facility) in facilities {
            for (k, kind) in kinds {
                let raw = f | k;
                let e = SubscriptionEvent::from_raw(raw, 42);
                assert_eq!(
                    (e.facility, e.kind, e.index, e.raw),
                    (facility, kind, 42, raw)
                );
            }
        }
    }

    #[test]
    fn bits_outside_facility_and_kind_are_ignored_but_kept_raw() {
        let e = SubscriptionEvent::from_raw(0xffff_ff12, u32::MAX);
        assert_eq!(e.facility, Facility::SinkInput);
        assert_eq!(e.kind, ChangeKind::Change);
        assert_eq!(e.raw, 0xffff_ff12);
        assert_eq!(e.index, u32::MAX);
    }

    #[test]
    fn masks_combine_and_all_covers_every_facility() {
        let mut m = SubscriptionMask::SINK | SubscriptionMask::SINK_INPUT;
        assert_eq!(m, SubscriptionMask(0x5));
        m |= SubscriptionMask::SERVER;
        assert!(m.contains(SubscriptionMask::SERVER));
        assert!(!m.contains(SubscriptionMask::SOURCE));
        assert!(m.contains(SubscriptionMask::NONE));
        let each = [
            SubscriptionMask::SINK,
            SubscriptionMask::SOURCE,
            SubscriptionMask::SINK_INPUT,
            SubscriptionMask::SOURCE_OUTPUT,
            SubscriptionMask::MODULE,
            SubscriptionMask::CLIENT,
            SubscriptionMask::SAMPLE_CACHE,
            SubscriptionMask::SERVER,
            SubscriptionMask::CARD,
        ];
        let union = each.iter().fold(SubscriptionMask::NONE, |a, &b| a | b);
        assert_eq!(union, SubscriptionMask::ALL);
    }
}
