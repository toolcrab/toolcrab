//! A history per metric: the last values in a ring of fixed capacity, oldest first.

use std::collections::VecDeque;

/// Room for the widest graph (the wide island at the smallest bar pitch).
pub const HISTORY_CAPACITY: usize = 300;

#[derive(Debug, Clone, PartialEq)]
pub struct Ring {
    values: VecDeque<f64>,
    capacity: usize,
}

impl Ring {
    pub fn new(capacity: usize) -> Self {
        Self {
            values: VecDeque::with_capacity(capacity),
            capacity: capacity.max(1),
        }
    }

    /// Adds `value` as the newest; the oldest goes when the ring is full.
    pub fn push(&mut self, value: f64) {
        if self.values.len() == self.capacity {
            self.values.pop_front();
        }
        self.values.push_back(value);
    }

    /// The newest `count` values (fewer when there are fewer), oldest first.
    pub fn latest(&self, count: usize) -> Vec<f64> {
        let skip = self.values.len().saturating_sub(count);
        self.values.iter().skip(skip).copied().collect()
    }

    pub fn len(&self) -> usize {
        self.values.len()
    }

    pub fn is_empty(&self) -> bool {
        self.values.is_empty()
    }

    pub fn clear(&mut self) {
        self.values.clear();
    }
}

/// The metrics that keep a history.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Metric {
    Gpu,
    Cpu,
    /// Memory used, in percent of the total.
    Memory,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Histories {
    gpu: Ring,
    cpu: Ring,
    memory: Ring,
}

impl Default for Histories {
    fn default() -> Self {
        Self {
            gpu: Ring::new(HISTORY_CAPACITY),
            cpu: Ring::new(HISTORY_CAPACITY),
            memory: Ring::new(HISTORY_CAPACITY),
        }
    }
}

impl Histories {
    pub fn ring(&self, metric: Metric) -> &Ring {
        match metric {
            Metric::Gpu => &self.gpu,
            Metric::Cpu => &self.cpu,
            Metric::Memory => &self.memory,
        }
    }

    pub fn ring_mut(&mut self, metric: Metric) -> &mut Ring {
        match metric {
            Metric::Gpu => &mut self.gpu,
            Metric::Cpu => &mut self.cpu,
            Metric::Memory => &mut self.memory,
        }
    }

    pub fn clear(&mut self) {
        self.gpu.clear();
        self.cpu.clear();
        self.memory.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_ring_drops_the_oldest_at_capacity() {
        let mut ring = Ring::new(3);
        for value in [1.0, 2.0, 3.0] {
            ring.push(value);
        }
        assert_eq!(ring.latest(10), [1.0, 2.0, 3.0], "exactly full");
        ring.push(4.0);
        assert_eq!(ring.len(), 3);
        assert_eq!(ring.latest(10), [2.0, 3.0, 4.0], "wrapped");
        for value in 5..=10 {
            ring.push(value as f64);
        }
        assert_eq!(ring.latest(3), [8.0, 9.0, 10.0], "wrapped many times");
    }

    #[test]
    fn latest_gives_the_newest_oldest_first() {
        let mut ring = Ring::new(HISTORY_CAPACITY);
        assert!(ring.latest(5).is_empty() && ring.is_empty());
        for value in 0..10 {
            ring.push(value as f64);
        }
        assert_eq!(ring.latest(3), [7.0, 8.0, 9.0]);
        assert_eq!(ring.latest(0), Vec::<f64>::new());
        assert_eq!(ring.latest(10).len(), 10, "all of them");
        assert_eq!(ring.latest(usize::MAX).len(), 10);
        ring.clear();
        assert!(ring.is_empty());
    }

    #[test]
    fn a_zero_capacity_still_keeps_the_newest() {
        let mut ring = Ring::new(0);
        ring.push(1.0);
        ring.push(2.0);
        assert_eq!(ring.latest(5), [2.0]);
    }

    #[test]
    fn each_metric_has_its_own_ring() {
        let mut histories = Histories::default();
        histories.ring_mut(Metric::Cpu).push(5.0);
        assert_eq!(histories.ring(Metric::Cpu).len(), 1);
        assert!(histories.ring(Metric::Gpu).is_empty());
        assert!(histories.ring(Metric::Memory).is_empty());
        histories.clear();
        assert!(histories.ring(Metric::Cpu).is_empty());
    }
}
