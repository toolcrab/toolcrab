//! The quality tier a machine gets: the model's quantisation and the sampling steps, or none;
//! and the sampling schedule ([`T_SHIFT`]) of every tier.

const GIB: u64 = 1 << 30;

/// Memory from which the Q8 model is used; below it, and with the memory unknown, Q4. Q8 peaks
/// at about 1.4 GB while the reading app (a browser, an editor) stays open beside it.
pub const Q8_MIN_MEMORY: u64 = 8 * GIB;
/// Sampling steps with a GPU: half the engine's default, so about half its voicing time.
///
/// Decision record: `docs/adr/0099-speech-t-shift.md`.
pub const GPU_STEPS: u32 = 16;
/// Sampling steps on the CPU alone; still slower than real time there.
pub const CPU_STEPS: u32 = 8;
/// The engine's `t_shift` for every unit (its default is 0.1): how late in the steps the engine
/// commits to tokens, lower is later.
///
/// Decision record: `docs/adr/0099-speech-t-shift.md`.
pub const T_SHIFT: f32 = 0.03;
/// Whether a machine without a GPU is offered speech at all.
pub const CPU_OFFERED: bool = false;

/// How the model's weights are stored.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Quant {
    Q8,
    Q4,
}

/// What a machine runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Tier {
    pub quant: Quant,
    /// Sampling steps per unit.
    pub steps: u32,
}

/// The tier of a machine where the engine runs on a GPU (`gpu`) or not, with `memory` bytes
/// installed (`None`: unknown). `None`: speech is not offered on it.
pub fn tier(gpu: bool, memory: Option<u64>) -> Option<Tier> {
    tier_for(gpu, memory, CPU_OFFERED)
}

fn tier_for(gpu: bool, memory: Option<u64>, cpu_offered: bool) -> Option<Tier> {
    let steps = if gpu {
        GPU_STEPS
    } else if cpu_offered {
        CPU_STEPS
    } else {
        return None;
    };
    let quant = if memory.is_some_and(|memory| memory >= Q8_MIN_MEMORY) {
        Quant::Q8
    } else {
        Quant::Q4
    };
    Some(Tier { quant, steps })
}

#[cfg(test)]
mod tests {
    use super::*;

    const fn t(quant: Quant, steps: u32) -> Option<Tier> {
        Some(Tier { quant, steps })
    }

    const MEMORIES: [Option<u64>; 9] = [
        None,
        Some(0),
        Some(1),
        Some(4 * GIB),
        Some(Q8_MIN_MEMORY - 1),
        Some(Q8_MIN_MEMORY),
        Some(Q8_MIN_MEMORY + 1),
        Some(16 * GIB),
        Some(u64::MAX),
    ];

    #[test]
    fn with_a_gpu_16_steps_and_q8_from_eight_gib() {
        let want = [
            t(Quant::Q4, 16),
            t(Quant::Q4, 16),
            t(Quant::Q4, 16),
            t(Quant::Q4, 16),
            t(Quant::Q4, 16),
            t(Quant::Q8, 16),
            t(Quant::Q8, 16),
            t(Quant::Q8, 16),
            t(Quant::Q8, 16),
        ];
        for (memory, want) in MEMORIES.into_iter().zip(want) {
            assert_eq!(tier(true, memory), want, "{memory:?}");
            assert_eq!(
                tier_for(true, memory, true),
                want,
                "the CPU switch is no matter"
            );
        }
    }

    #[test]
    fn without_a_gpu_nothing_is_offered_at_any_memory() {
        for memory in MEMORIES {
            assert_eq!(tier(false, memory), None, "{memory:?}");
        }
    }

    #[test]
    fn the_cpu_tier_once_switched_on_is_8_steps_with_the_same_memory_line() {
        let want = [
            t(Quant::Q4, 8),
            t(Quant::Q4, 8),
            t(Quant::Q4, 8),
            t(Quant::Q4, 8),
            t(Quant::Q4, 8),
            t(Quant::Q8, 8),
            t(Quant::Q8, 8),
            t(Quant::Q8, 8),
            t(Quant::Q8, 8),
        ];
        for (memory, want) in MEMORIES.into_iter().zip(want) {
            assert_eq!(tier_for(false, memory, true), want, "{memory:?}");
        }
    }

    #[test]
    fn the_steps_and_t_shift_are_within_the_helpers_limits() {
        for steps in [GPU_STEPS, CPU_STEPS] {
            assert!((crate::engine::MIN_STEPS..=crate::engine::MAX_STEPS).contains(&steps));
        }
        assert!((f32::MIN_POSITIVE..=crate::engine::MAX_T_SHIFT).contains(&T_SHIFT));
    }
}
