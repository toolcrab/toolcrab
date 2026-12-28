//! What the local model engines share (speech to text, text models, text to speech): the CPU
//! thread count, and holding a loaded model in memory until it has been idle for its [`Keep`]
//! ([`hold`]), with one memory limit shared between the holders ([`budget`]), and why a text-model
//! run gave no text ([`rewrite`]). Portable and std only.

pub mod budget;
pub mod hold;
pub mod rewrite;

pub use budget::{Budget, NoRoom};
pub use hold::{Clock, Held, Hold, Holder, IDLE_MS, Keep, Load, WallClock};
pub use rewrite::RewriteError;

/// Threads for a model that decodes on the CPU: half of `cores` (the logical ones), 1 to 8.
/// Decoding is bound by memory bandwidth, and more threads than performance cores slow it down
/// and the whole machine with it.
pub fn cpu_threads(cores: usize) -> usize {
    cores.div_ceil(2).clamp(1, 8)
}

/// [`cpu_threads`] of this machine, taken as 4 cores when it cannot tell.
pub fn cpu_threads_here() -> usize {
    cpu_threads(std::thread::available_parallelism().map_or(4, usize::from))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_cpu_decode_takes_half_the_logical_cores_from_one_to_eight() {
        for (cores, want) in [
            (0, 1),
            (1, 1),
            (2, 1),
            (3, 2),
            (4, 2),
            (7, 4),
            (8, 4),
            (15, 8),
            (16, 8),
            (17, 8),
            (64, 8),
            (usize::MAX, 8),
        ] {
            assert_eq!(cpu_threads(cores), want, "{cores} cores");
        }
        assert!((1..=8).contains(&cpu_threads_here()));
    }
}
