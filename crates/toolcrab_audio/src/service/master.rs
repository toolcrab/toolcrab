//! The master equalizer's saved value, and which value a refused command goes back to when
//! commands overlap.

use super::{EqSetting, SavedEq};

/// Names one waiting change for `settle`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Ticket(u64);

/// A change whose command still waits for its taps.
struct Waiting {
    ticket: Ticket,
    /// The value to go back to when it is refused.
    before: EqSetting,
}

/// The master equalizer. A refused change leaves nothing behind, and never undoes a newer
/// change that holds or still waits.
#[derive(Default)]
pub struct Master {
    setting: EqSetting,
    /// The changes made since the last one that holds, oldest first; the last one made
    /// `setting`.
    waiting: Vec<Waiting>,
    tickets: u64,
}

impl Master {
    pub fn setting(&self) -> EqSetting {
        self.setting
    }

    /// Sets a value that holds at once: no earlier change goes back past it.
    pub fn set(&mut self, setting: EqSetting) {
        self.setting = setting;
        self.waiting.clear();
    }

    /// Sets a value that holds only once `settle` says its taps run.
    pub fn set_waiting(&mut self, setting: EqSetting) -> Ticket {
        self.tickets += 1;
        let ticket = Ticket(self.tickets);
        let before = std::mem::replace(&mut self.setting, setting);
        self.waiting.push(Waiting { ticket, before });
        ticket
    }

    /// A saved preset got a new curve: it plays wherever the preset does, also in what a refused
    /// change goes back to.
    #[cfg_attr(not(test), expect(dead_code))]
    pub fn replace_preset(&mut self, saved: SavedEq) {
        self.map(|eq| eq.with_replaced_preset(saved));
    }

    /// The saved preset `id` was deleted: its sound stays (`EqSetting::without_preset`), also in
    /// what a refused change goes back to.
    #[cfg_attr(not(test), expect(dead_code))]
    pub fn remove_preset(&mut self, id: u32) {
        self.map(|eq| eq.without_preset(id));
    }

    #[cfg_attr(not(test), expect(dead_code))]
    fn map(&mut self, change: impl Fn(EqSetting) -> EqSetting) {
        self.setting = change(self.setting);
        for waiting in &mut self.waiting {
            waiting.before = change(waiting.before);
        }
    }

    /// Ends the wait of a change: it holds, or it was `refused`. True when that changed
    /// `setting`.
    pub fn settle(&mut self, ticket: Ticket, refused: bool) -> bool {
        let found = self.waiting.iter().position(|w| w.ticket == ticket);
        let Some(index) = found else {
            return false;
        };
        if !refused {
            self.waiting.drain(..=index);
            return false;
        }
        let before = self.waiting.remove(index).before;
        match self.waiting.get_mut(index) {
            Some(newer) => {
                newer.before = before;
                false
            }
            None => std::mem::replace(&mut self.setting, before) != before,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::service::SavedCurve;
    use toolcrab_platform::equalizer::{BANDS, EqPreset};

    const START: EqPreset = EqPreset::Jazz;

    fn of(preset: EqPreset) -> EqSetting {
        EqSetting::default().with_choice(preset)
    }

    /// The master after `presets` were set one after the other, all waiting.
    fn waiting(presets: &[EqPreset]) -> (Master, Vec<Ticket>) {
        let mut master = Master::default();
        master.set(of(START));
        let tickets = presets
            .iter()
            .map(|preset| master.set_waiting(of(*preset)))
            .collect();
        (master, tickets)
    }

    #[test]
    fn one_change_holds_or_goes_back() {
        for (refused, end) in [(false, EqPreset::Rock), (true, START)] {
            let (mut master, tickets) = waiting(&[EqPreset::Rock]);
            assert_eq!(master.setting(), of(EqPreset::Rock), "while it waits");
            assert_eq!(master.settle(tickets[0], refused), refused);
            assert_eq!(master.setting(), of(end));
            assert!(!master.settle(tickets[0], true), "settled only once");
            assert_eq!(master.setting(), of(end));
        }
    }

    #[test]
    fn overlapping_changes_end_at_the_newest_that_holds_in_any_order_of_answers() {
        let presets = [EqPreset::Rock, EqPreset::Pop, EqPreset::Vocal];
        let orders = [
            [0, 1, 2],
            [0, 2, 1],
            [1, 0, 2],
            [1, 2, 0],
            [2, 0, 1],
            [2, 1, 0],
        ];
        for order in orders {
            for held in 0..8 {
                let holds = |index: usize| held & (1 << index) != 0;
                let (mut master, tickets) = waiting(&presets);
                for index in order {
                    let shown = master.setting();
                    let changed = master.settle(tickets[index], !holds(index));
                    assert_eq!(changed, master.setting() != shown);
                }
                let newest = (0..3).rev().find(|index| holds(*index));
                let end = newest.map_or(START, |index| presets[index]);
                assert_eq!(master.setting(), of(end), "{order:?}, held {held:03b}");
                assert!(master.waiting.is_empty());
            }
        }
    }

    #[test]
    fn a_change_that_holds_at_once_is_not_undone_by_an_older_one_but_is_what_a_newer_goes_back_to()
    {
        let (mut master, tickets) = waiting(&[EqPreset::Rock]);
        master.set(of(EqPreset::Vocal));
        let newer = master.set_waiting(of(EqPreset::Pop));
        assert!(!master.settle(tickets[0], true));
        assert_eq!(master.setting(), of(EqPreset::Pop));
        assert!(master.settle(newer, true));
        assert_eq!(master.setting(), of(EqPreset::Vocal));
    }

    #[test]
    fn a_refused_change_to_the_same_value_changes_nothing() {
        let (mut master, tickets) = waiting(&[START]);
        assert!(!master.settle(tickets[0], true));
        assert_eq!(master.setting(), of(START));
    }

    #[test]
    fn a_replaced_or_deleted_preset_also_changes_what_a_refused_change_goes_back_to() {
        let bands = |id, db| SavedEq {
            id,
            curve: SavedCurve::Bands([db; BANDS]),
        };
        let plays = |saved: SavedEq| EqSetting::default().with_choice(saved);
        // Goes back through: 2, then 1, then the preset 1 that held.
        let start = || {
            let mut master = Master::default();
            master.set(plays(bands(1, 3)));
            let first = master.set_waiting(plays(bands(2, 4)));
            let second = master.set_waiting(plays(bands(1, 3)));
            (master, first, second)
        };

        let (mut master, first, second) = start();
        master.replace_preset(bands(1, 7));
        assert_eq!(master.setting(), plays(bands(1, 7)));
        assert!(master.settle(second, true));
        assert_eq!(master.setting(), plays(bands(2, 4)), "another preset stays");
        assert!(master.settle(first, true));
        assert_eq!(master.setting(), plays(bands(1, 7)));

        let (mut master, first, second) = start();
        master.remove_preset(1);
        let own = EqSetting::default().with_curve([3; BANDS]);
        assert_eq!(master.setting(), own);
        assert!(master.settle(second, true));
        assert_eq!(master.setting(), plays(bands(2, 4)));
        assert!(master.settle(first, true));
        assert_eq!(master.setting(), own);
    }
}
