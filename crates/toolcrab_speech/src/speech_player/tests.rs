use std::sync::mpsc::{self, RecvTimeoutError, TryRecvError};
use std::time::{Duration, Instant};

use super::*;
use crate::playback::tests::FakeOutput;

const RATE: u32 = 24_000;
/// 300 Hz: three whole periods per 10 ms trim window, so every window of a tone is loud.
const PERIOD: usize = 80;
/// The 8 ms fade at RATE.
const FADE: usize = (RATE * FADE_MS / 1000) as usize;
/// The default 0.30 s pause after a unit.
const UNIT_PAUSE: usize = 7_200;
/// The length of `framed()` once trimmed.
const FRAMED_LEN: usize = 26_160;

fn tone(n: usize, amp: f32) -> Vec<i16> {
    (0..n)
        .map(|i| (amp * (std::f32::consts::TAU * i as f32 / PERIOD as f32).sin()) as i16)
        .collect()
}

fn zeros(n: usize) -> Vec<i16> {
    vec![0; n]
}

fn clip(parts: &[Vec<i16>], sentences: &[u32], paragraph_end: bool) -> Clip {
    Clip {
        samples: parts.concat(),
        sentences: sentences.to_vec(),
        paragraph_end,
    }
}

/// 0.5 s silence, 1 s tone, 0.5 s silence: trimmed to 11_280..37_440 (26_160 samples), the
/// tone at 720..24_720 of it.
fn framed() -> Vec<i16> {
    [zeros(12_000), tone(24_000, 8_000.0), zeros(12_000)].concat()
}

fn start(output: &FakeOutput, speed: f32) -> (SpeechPlayer, mpsc::Receiver<SpeechEvent>) {
    start_with(output, speed, Pauses::default())
}

fn start_with(
    output: &FakeOutput,
    speed: f32,
    pauses: Pauses,
) -> (SpeechPlayer, mpsc::Receiver<SpeechEvent>) {
    let (tx, rx) = mpsc::channel();
    let player = SpeechPlayer::start(Box::new(output.clone()), RATE, speed, pauses, move |e| {
        let _ = tx.send(e);
    })
    .unwrap();
    (player, rx)
}

fn heard(output: &FakeOutput) -> Vec<f32> {
    output.heard.lock().unwrap().clone()
}

/// The unit as prepared, each 16-bit sample as the output gets it.
fn prepared(clip: Clip) -> Vec<f32> {
    Unit::new(clip, RATE)
        .samples
        .iter()
        .map(|&v| i16_to_f32(v))
        .collect()
}

/// Plays to the end: takes the audio until `End` comes, then the events until the feeder is gone
/// (it returns after `End`, so nothing can come later). The samples taken and every event; 30 s
/// is only a guard against a hang.
fn play_to_end(output: &FakeOutput, rx: &mpsc::Receiver<SpeechEvent>) -> (usize, Vec<SpeechEvent>) {
    let deadline = Instant::now() + Duration::from_secs(30);
    let (mut taken, mut events) = (0, Vec::new());
    while !events.iter().any(|e| matches!(e, SpeechEvent::End(_))) {
        assert!(Instant::now() < deadline, "no end in 30 s");
        taken += output.take_ready(usize::MAX);
        events.extend(rx.try_iter());
        thread::sleep(Duration::from_millis(1));
    }
    loop {
        match rx.recv_timeout(Duration::from_secs(30)) {
            Ok(e) => events.push(e),
            Err(RecvTimeoutError::Disconnected) => return (taken, events),
            Err(RecvTimeoutError::Timeout) => {
                panic!("the feeder is still there 30 s after the end")
            }
        }
    }
}

/// One feeder round run here: true when it ended the playback.
fn tick(player: &SpeechPlayer) -> bool {
    let mut events = Vec::new();
    let over = lock(&player.inner).tick(&mut events);
    assert_eq!(over, !ends(&events).is_empty());
    over
}

/// The player has played all it has and waits: a feeder round adds no audio and no end, and none
/// came before. The events so far, the feeder's and then this round's.
fn assert_waiting(
    player: &SpeechPlayer,
    output: &FakeOutput,
    rx: &mpsc::Receiver<SpeechEvent>,
) -> Vec<SpeechEvent> {
    let mut round = Vec::new();
    assert!(!lock(&player.inner).tick(&mut round), "a false end");
    let mut events: Vec<_> = rx.try_iter().collect();
    events.extend(round);
    assert!(ends(&events).is_empty(), "a false end");
    assert_eq!(output.take_ready(usize::MAX), 0);
    events
}

/// After `stop`: the feeder is gone and sent no `End`.
fn assert_no_end_after_stop(rx: &mpsc::Receiver<SpeechEvent>) {
    assert!(rx.try_iter().all(|e| !matches!(e, SpeechEvent::End(_))));
    assert_eq!(rx.try_recv(), Err(TryRecvError::Disconnected));
}

fn ends(events: &[SpeechEvent]) -> Vec<&PlayEnd> {
    events
        .iter()
        .filter_map(|e| match e {
            SpeechEvent::End(end) => Some(end),
            SpeechEvent::Sentence(_) | SpeechEvent::Waiting(_) => None,
        })
        .collect()
}

fn sentences(events: &[SpeechEvent]) -> Vec<(usize, usize)> {
    events
        .iter()
        .filter_map(|e| match e {
            SpeechEvent::Sentence(s) => Some((s.unit, s.sentence)),
            SpeechEvent::End(_) | SpeechEvent::Waiting(_) => None,
        })
        .collect()
}

fn rms(d: &[f32]) -> f32 {
    (d.iter().map(|v| v * v).sum::<f32>() / d.len() as f32).sqrt()
}

fn max_step(d: &[f32]) -> f32 {
    d.windows(2).fold(0.0f32, |m, w| m.max((w[1] - w[0]).abs()))
}

#[test]
fn the_trim_keeps_30_ms_before_and_60_ms_after_the_speech_windows() {
    let d: Vec<f32> = framed().iter().map(|&v| f32::from(v)).collect();
    assert_eq!(speech_bounds(&d, RATE), (11_280, 37_440));
    // A window at exactly 2 % of the top is silence; one sample above it is speech.
    let mut d = vec![0.0f32; 2_400];
    d[1_200] = 1.0;
    d[100] = 0.02;
    assert_eq!(
        speech_bounds(&d, RATE),
        (1_200 - 720, 2_400),
        "cut to what there is"
    );
    d[100] = 0.020_01;
    assert_eq!(speech_bounds(&d, RATE), (0, 2_400));
    assert_eq!(speech_bounds(&[0.0; 5_000], RATE), (0, 0), "all silent");
    assert_eq!(speech_bounds(&[], RATE), (0, 0));
    assert_eq!(speech_bounds(&[0.5], RATE), (0, 1));
}

#[test]
fn the_trim_drops_a_click_a_long_silence_away_from_the_speech() {
    // `burst_ms` of tone, `quiet_ms` of silence, 1 s of tone, 0.5 s of silence.
    let unit = |burst_ms: usize, quiet_ms: usize| -> Vec<f32> {
        let n = |ms: usize| ms * RATE as usize / 1_000;
        [
            tone(n(burst_ms), 8_000.0),
            zeros(n(quiet_ms)),
            tone(24_000, 8_000.0),
            zeros(12_000),
        ]
        .concat()
        .iter()
        .map(|&v| f32::from(v))
        .collect()
    };
    let speech_at = |burst_ms: usize, quiet_ms: usize| (burst_ms + quiet_ms) * 24 - 720;
    // A click up to 50 ms before 150 ms of silence or more is dropped.
    for (burst, quiet) in [(10, 150), (50, 150), (50, 1_000), (20, 400)] {
        let (from, to) = speech_bounds(&unit(burst, quiet), RATE);
        assert_eq!(from, speech_at(burst, quiet), "{burst} {quiet}");
        assert_eq!(to, speech_at(burst, quiet) + 720 + 24_000 + 1_440);
    }
    // Longer speech, or a shorter silence after it (a stop before its vowel), is kept.
    for (burst, quiet) in [(60, 150), (100, 1_000), (50, 140), (10, 40)] {
        assert_eq!(
            speech_bounds(&unit(burst, quiet), RATE).0,
            0,
            "{burst} {quiet}"
        );
    }
    // Two clicks: both dropped.
    let mut two = unit(20, 200);
    two.splice(0..0, unit(20, 200)[..240 * 22].iter().copied());
    assert_eq!(speech_bounds(&two, RATE).0, 2 * 220 * 24 - 720);
    // At the end too: 1 s of tone at 0.5 s, then a click 20 ms long after `quiet_ms`.
    let tail = |quiet_ms: usize| -> Vec<f32> {
        [
            zeros(12_000),
            tone(24_000, 8_000.0),
            zeros(quiet_ms * 24),
            tone(480, 8_000.0),
            zeros(12_000),
        ]
        .concat()
        .iter()
        .map(|&v| f32::from(v))
        .collect()
    };
    assert_eq!(speech_bounds(&tail(300), RATE), (11_280, 37_440));
    assert_eq!(speech_bounds(&tail(150), RATE), (11_280, 37_440));
    let kept = 36_000 + 140 * 24 + 480 + 1_440;
    assert_eq!(speech_bounds(&tail(140), RATE), (11_280, kept));
    // A click alone is what there is: kept.
    let alone: Vec<f32> = [tone(480, 8_000.0), zeros(12_000)]
        .concat()
        .iter()
        .map(|&v| f32::from(v))
        .collect();
    assert_eq!(speech_bounds(&alone, RATE), (0, 480 + 1_440));
    // Clicks alone, 20 ms each at `at_ms` in 1 s: kept from the first to the last.
    let clicks = |at_ms: &[usize]| -> Vec<f32> {
        let mut d = vec![0.0f32; 24_000];
        for &at in at_ms {
            for (k, v) in tone(480, 8_000.0).into_iter().enumerate() {
                d[at * 24 + k] = f32::from(v);
            }
        }
        d
    };
    assert_eq!(
        speech_bounds(&clicks(&[0, 500]), RATE),
        (0, 12_000 + 480 + 1_440)
    );
    assert_eq!(
        speech_bounds(&clicks(&[100, 400, 700]), RATE),
        (2_400 - 720, 16_800 + 480 + 1_440)
    );
}

/// The tone amplitude at which a breath of `ms` after 1 s of tone at 8000 is exactly at
/// `BREATH_RMS` of the speech windows' RMS, the breath's own windows counted.
fn breath_limit(ms: usize) -> f32 {
    let (speech, breath) = (100.0, ms as f32 / 10.0);
    let share = BREATH_RMS * BREATH_RMS;
    8_000.0 * (share * speech / (speech + breath * (1.0 - share))).sqrt()
}

#[test]
fn the_trim_drops_a_quiet_breath_a_long_silence_away_and_the_silence_with_it() {
    let f =
        |parts: &[Vec<i16>]| -> Vec<f32> { parts.concat().iter().map(|&v| f32::from(v)).collect() };
    let n = |ms: usize| ms * RATE as usize / 1_000;
    // The take that read "…реализации." with a long pause after it: 1.34 s of silence, then a
    // 340 ms breath.
    let tail = |quiet_ms: usize, breath: Vec<i16>| {
        f(&[
            zeros(12_000),
            tone(24_000, 8_000.0),
            zeros(n(quiet_ms)),
            breath,
            zeros(2_400),
        ])
    };
    let speech_end = 36_000 + 1_440;
    let quiet = |ms: usize, scale: f32| tone(n(ms), breath_limit(ms) * scale);
    assert_eq!(
        speech_bounds(&tail(1_340, quiet(340, 0.5)), RATE),
        (11_280, speech_end)
    );
    // Its edges: 500 ms long, just under the level, at the gap of a click.
    assert_eq!(
        speech_bounds(&tail(150, quiet(500, 0.97)), RATE),
        (11_280, speech_end)
    );
    // A breath with a short dip in it is one run.
    let dipped = [quiet(200, 0.5), zeros(n(100)), quiet(130, 0.5)].concat();
    assert_eq!(
        speech_bounds(&tail(1_000, dipped), RATE),
        (11_280, speech_end)
    );
    // Kept: louder than the level, longer than 500 ms, or too near the speech.
    for (quiet_ms, breath) in [
        (1_340, quiet(340, 1.03)),
        (1_340, quiet(510, 0.5)),
        (140, quiet(340, 0.5)),
        (1_340, tone(n(200), 8_000.0)),
    ] {
        let len = breath.len();
        assert_eq!(
            speech_bounds(&tail(quiet_ms, breath), RATE),
            (11_280, 36_000 + n(quiet_ms) + len + 1_440),
            "{quiet_ms} ms, {len} samples"
        );
    }
    // At the start too.
    let head = f(&[
        zeros(2_400),
        quiet(240, 0.5),
        zeros(n(410)),
        tone(24_000, 8_000.0),
        zeros(2_400),
    ]);
    let speech_at = 2_400 + n(240) + n(410);
    assert_eq!(
        speech_bounds(&head, RATE),
        (speech_at - 720, speech_at + 24_000 + 1_440)
    );
    // A breath alone is what there is: kept.
    let alone = f(&[zeros(2_400), quiet(300, 0.5), zeros(2_400)]);
    assert_eq!(
        speech_bounds(&alone, RATE),
        (2_400 - 720, 2_400 + n(300) + 1_440)
    );
}

/// `n` samples of a `hz` sine at `amp`, from its zero crossing.
fn wave(n: usize, hz: f32, amp: f32) -> Vec<i16> {
    (0..n)
        .map(|i| (amp * (std::f32::consts::TAU * hz * i as f32 / RATE as f32).sin()) as i16)
        .collect()
}

fn floats(parts: &[Vec<i16>]) -> Vec<f32> {
    parts.concat().iter().map(|&v| f32::from(v)).collect()
}

#[test]
fn the_trim_takes_a_drift_below_hearing_for_silence() {
    let n = |ms: usize| ms * RATE as usize / 1_000;
    // A ru-f3 take of one sentence: 100 ms of silence, then 460 ms of a drift of a
    // few hertz at 3-6 % of full scale (2 % of the peak is speech by its peak alone), then speech.
    let take = |drift: Vec<i16>| {
        let head = n(100) + drift.len();
        let d = floats(&[
            zeros(n(100)),
            drift,
            tone(24_000, 8_000.0),
            wave(n(300), 2.0, -1_000.0),
            zeros(n(100)),
        ]);
        (speech_bounds(&d, RATE), head)
    };
    let (bounds, head) = take(wave(n(460), 2.2, 1_500.0));
    assert_eq!(bounds, (head - 720, head + 24_000 + 1_440));
    // A drift at 5 Hz, a full period, is still below hearing.
    let (bounds, head) = take(wave(n(200), 5.0, 2_000.0));
    assert_eq!(bounds.0, head - 720);
    // A soft voice at 300 Hz at 3 % of the speech's peak is heard: kept, from its start.
    let (bounds, _) = take(tone(n(460), 240.0));
    assert_eq!(bounds.0, n(100) - 720);
    // A drift louder than the speech hides none of it.
    let d = floats(&[
        wave(n(500), 2.0, 20_000.0),
        tone(24_000, 4_000.0),
        zeros(n(100)),
    ]);
    assert_eq!(speech_bounds(&d, RATE).0, n(500) - 720);
}

#[test]
fn a_silence_inside_a_unit_over_the_cap_is_cut_to_it_and_the_marks_follow() {
    let n = |ms: usize| ms * RATE as usize / 1_000;
    let cap = MAX_INNER_SILENCE_MS as usize;
    // 0.5 s of tone, `quiet_ms` of silence, 0.5 s of tone; a mark at the second tone and one in
    // the silence 100 ms before it.
    let unit = |quiet_ms: usize| {
        let second = n(500) + n(quiet_ms);
        Unit::new(
            clip(
                &[
                    tone(n(500), 8_000.0),
                    zeros(n(quiet_ms)),
                    tone(n(500), 8_000.0),
                ],
                &[second as u32, (second - n(100)) as u32],
                false,
            ),
            RATE,
        )
    };
    let tones = 2 * n(500);
    for (quiet_ms, kept_ms) in [
        (0, 0),
        (150, 150),
        (cap, cap),
        (cap + 10, cap),
        (3_100, cap),
    ] {
        let u = unit(quiet_ms);
        assert_eq!(u.len() as usize, tones + n(kept_ms), "{quiet_ms} ms");
        let second = n(500) + n(kept_ms);
        assert_eq!(
            u.starts,
            vec![0, (second - n(100)) as u32, second as u32],
            "{quiet_ms} ms"
        );
    }
    // The join is faded: no step, the tones untouched.
    let heard: Vec<f32> = unit(3_100).samples.iter().map(|&v| i16_to_f32(v)).collect();
    let at = n(500) + n(cap / 2);
    assert_eq!(peak(&heard[n(500) + FADE..at + n(cap / 2) - FADE]), 0.0);
    assert!(peak(&heard[..n(500)]) > 0.1 && peak(&heard[at + n(cap / 2)..]) > 0.1);
    // A drift counts as silence inside too.
    let drifting = Unit::new(
        clip(
            &[
                tone(n(500), 8_000.0),
                wave(n(2_000), 2.0, 1_000.0),
                tone(n(500), 8_000.0),
            ],
            &[],
            false,
        ),
        RATE,
    );
    assert_eq!(drifting.len() as usize, tones + n(cap));
    let heard: Vec<f32> = drifting.samples.iter().map(|&v| i16_to_f32(v)).collect();
    let join = n(500) + n(cap / 2);
    assert!(
        max_step(&heard[join - FADE..join + FADE]) < 0.01,
        "faded join"
    );
}

#[test]
fn inner_silences_cuts_only_between_speech() {
    let n = |ms: usize| ms * RATE as usize / 1_000;
    assert_eq!(inner_silences(&[], RATE), vec![]);
    assert_eq!(inner_silences(&[0.0; 48_000], RATE), vec![]);
    // Long silences at either end are the trim's, not cut here.
    let ends = floats(&[zeros(n(2_000)), tone(n(500), 8_000.0), zeros(n(2_000))]);
    assert_eq!(inner_silences(&ends, RATE), vec![]);
    let two = floats(&[
        tone(n(500), 8_000.0),
        zeros(n(1_000)),
        tone(n(500), 8_000.0),
    ]);
    let keep = n(MAX_INNER_SILENCE_MS as usize / 2);
    assert_eq!(
        inner_silences(&two, RATE),
        vec![n(500) + keep..n(1_500) - keep]
    );
}

#[test]
fn the_played_length_is_the_length_of_the_unit_the_player_makes() {
    let n = |ms: usize| ms * RATE as usize / 1_000;
    let cap = MAX_INNER_SILENCE_MS as usize;
    let cases = [
        vec![],
        zeros(n(500)),
        framed(),
        // No trim: speech from the first sample to the last.
        tone(n(1_000), 8_000.0),
        // Long padding and a long silence inside, as the model fills a generous budget.
        [
            zeros(n(1_000)),
            tone(n(500), 8_000.0),
            zeros(n(2_000)),
            tone(n(500), 8_000.0),
            zeros(n(1_000)),
        ]
        .concat(),
        // A silence inside just at the cap and one over it.
        [tone(n(500), 8_000.0), zeros(n(cap)), tone(n(500), 8_000.0)].concat(),
        [
            tone(n(500), 8_000.0),
            zeros(n(cap + 10)),
            tone(n(500), 8_000.0),
        ]
        .concat(),
    ];
    for samples in cases {
        let made = Unit::new(clip(std::slice::from_ref(&samples), &[], false), RATE).len() as usize;
        assert_eq!(
            played_len(&samples, RATE),
            made,
            "{} samples",
            samples.len()
        );
    }
    assert_eq!(played_len(&framed(), RATE), FRAMED_LEN);
    assert_eq!(played_len(&tone(n(1_000), 8_000.0), RATE), n(1_000));
    assert_eq!(played_len(&zeros(n(500)), RATE), 0);
}

#[test]
fn the_fade_is_8_ms_linear_at_both_ends() {
    let mut d = vec![1.0f32; 1_000];
    fade(&mut d, FADE);
    assert_eq!(
        (d[0], d[96], d[191], d[192]),
        (0.0, 0.5, 191.0 / 192.0, 1.0)
    );
    assert_eq!((d[999], d[999 - 96], d[999 - 192]), (0.0, 0.5, 1.0));
    assert_eq!(d[192..808], vec![1.0; 616][..]);
    // Shorter than both fades: the two ramps multiply, the ends are still 0.
    let mut d = vec![1.0f32; 5];
    fade(&mut d, FADE);
    assert_eq!(d[0], 0.0);
    assert_eq!(d[4], 0.0);
    assert!((d[2] - (2.0 / 192.0) * (2.0 / 192.0)).abs() < 1e-9);
    fade(&mut [], FADE);
}

#[test]
fn loudness_meets_the_target_and_the_peak_limit_never_lets_it_clip() {
    // A quiet tone is lifted to the target RMS.
    let mut d: Vec<f32> = tone(24_000, 1_000.0)
        .iter()
        .map(|&v| i16_to_f32(v))
        .collect();
    level(&mut d);
    assert!(
        (rms(&d) - TARGET_RMS).abs() < TARGET_RMS * 1e-4,
        "{}",
        rms(&d)
    );
    // A loud tone is brought down to it.
    let mut d: Vec<f32> = tone(24_000, 30_000.0)
        .iter()
        .map(|&v| i16_to_f32(v))
        .collect();
    level(&mut d);
    assert!((rms(&d) - TARGET_RMS).abs() < TARGET_RMS * 1e-4);
    // Clicks in silence: the target would need a gain far past full scale; the peak stops at
    // the limit.
    let mut d = vec![0.0f32; 24_000];
    d[100] = 0.5;
    d[20_000] = -0.25;
    level(&mut d);
    assert_eq!(peak(&d), PEAK_LIMIT);
    assert!(rms(&d) < TARGET_RMS);
    // Full scale both ways stays inside the limit.
    let mut d = vec![1.0f32, -1.0, 1.0, -1.0];
    level(&mut d);
    assert!(peak(&d) <= PEAK_LIMIT);
    // Near silence is lifted at most 10 times.
    let mut d: Vec<f32> = tone(24_000, 10.0).iter().map(|&v| i16_to_f32(v)).collect();
    let before = peak(&d);
    level(&mut d);
    assert!((peak(&d) - before * MAX_GAIN).abs() < 1e-7);
    let mut d = vec![0.0f32; 10];
    level(&mut d);
    assert_eq!(d, vec![0.0; 10]);
    level(&mut []);
}

#[test]
fn sentence_marks_follow_the_trim_in_any_order_and_out_of_range_ones_go_to_the_end() {
    // Raw 40_800 is 29_520 after the trim; 5_000 is in the cut lead, u32::MAX past the end.
    let unit = Unit::new(
        clip_marks(two_sentences(), &[u32::MAX, 40_800, 5_000, 40_800]),
        RATE,
    );
    assert_eq!(unit.len(), 54_960);
    assert_eq!(unit.starts, vec![0, 0, 29_520, 29_520, 54_960]);
    let unit = Unit::new(clip(&[zeros(100)], &[3, 1], true), RATE);
    assert_eq!((unit.len(), unit.starts), (0, vec![0, 0, 0]));
}

fn clip_marks(clip: Clip, sentences: &[u32]) -> Clip {
    Clip {
        sentences: sentences.to_vec(),
        ..clip
    }
}

#[test]
fn at_1x_the_unit_plays_as_prepared_then_the_exact_pause() {
    let output = FakeOutput::new(RATE);
    let (player, rx) = start(&output, 1.0);
    let raw = clip(&[framed()], &[], false);
    let prepared = prepared(raw.clone());
    player.push(raw);
    player.end();
    let (taken, events) = play_to_end(&output, &rx);
    assert_eq!(taken, FRAMED_LEN + UNIT_PAUSE);
    assert_eq!(ends(&events), vec![&PlayEnd::Finished]);
    assert_eq!(sentences(&events), vec![(0, 0)]);
    let heard = heard(&output);
    assert_eq!(
        heard[..FRAMED_LEN],
        prepared[..],
        "each one the prepared 16-bit sample"
    );
    assert_eq!(heard[FRAMED_LEN..], vec![0.0; UNIT_PAUSE][..]);
    // The RMS is over the whole trimmed unit, its kept silence included.
    let speech = &heard[..FRAMED_LEN];
    assert!(
        (rms(speech) - TARGET_RMS).abs() < TARGET_RMS * 1e-3,
        "{}",
        rms(speech)
    );
    player.stop();
}

#[test]
fn a_loud_unit_fades_in_and_out_over_8_ms() {
    let output = FakeOutput::new(RATE);
    let (player, rx) = start(&output, 1.0);
    let raw = tone(4_800, 8_000.0);
    player.push(clip(std::slice::from_ref(&raw), &[], false));
    player.end();
    play_to_end(&output, &rx);
    let heard = heard(&output);
    assert_eq!(heard.len(), 4_800 + UNIT_PAUSE);
    let gain = heard[1_010] / i16_to_f32(raw[1_010]);
    // Rounded to 16 bits: half a step for the sample, up to one more for the gain read off a
    // rounded sample.
    let step = 1.5 / I16_FULL_SCALE;
    for i in [1usize, 20, 96, 191] {
        let flat = i16_to_f32(raw[i]) * gain;
        assert!((heard[i] - flat * i as f32 / 192.0).abs() < step, "{i}");
        let j = 4_799 - i;
        let flat = i16_to_f32(raw[j]) * gain;
        assert!((heard[j] - flat * i as f32 / 192.0).abs() < step, "{j}");
    }
    assert_eq!((heard[0], heard[4_799]), (0.0, 0.0));
    player.stop();
}

#[test]
fn pauses_are_exact_divided_by_the_speed_and_rounded_to_the_nearest_sample() {
    // A silent unit trims to nothing, so all that plays is its pause.
    let cases = [
        (Pauses::default(), 1.0, UNIT_PAUSE + 13_200),
        (Pauses::default(), 1.5, 4_800 + 8_800),
        (Pauses::default(), 2.0, 3_600 + 6_600),
        // 2.4 and 5.04 samples: 2 + 5; at 1.5x 1.6 and 3.36: 2 + 3; at 2x 1.2 and 2.52: 1 + 3.
        (
            Pauses {
                unit: 0.000_1,
                paragraph: 0.000_21,
            },
            1.0,
            7,
        ),
        (
            Pauses {
                unit: 0.000_1,
                paragraph: 0.000_21,
            },
            1.5,
            5,
        ),
        (
            Pauses {
                unit: 0.000_1,
                paragraph: 0.000_21,
            },
            2.0,
            4,
        ),
        (
            Pauses {
                unit: -1.0,
                paragraph: f64::NAN,
            },
            1.0,
            0,
        ),
        (
            Pauses {
                unit: 0.0,
                paragraph: f64::INFINITY,
            },
            2.0,
            0,
        ),
    ];
    for (pauses, speed, total) in cases {
        let output = FakeOutput::new(RATE);
        let (player, rx) = start_with(&output, speed, pauses);
        player.push(clip(&[zeros(2_400)], &[], false));
        player.push(clip(&[], &[], true));
        player.end();
        let (taken, events) = play_to_end(&output, &rx);
        assert_eq!(taken, total, "{pauses:?} at {speed}");
        assert_eq!(ends(&events), vec![&PlayEnd::Finished]);
        assert!(heard(&output).iter().all(|&v| v == 0.0));
        player.stop();
    }
}

#[test]
fn a_stretched_unit_is_its_length_divided_by_the_speed_ends_at_zero_and_keeps_its_level() {
    for (speed, speech, pause) in [(1.5f32, 16_000usize, 4_800usize), (2.0, 12_000, 3_600)] {
        let output = FakeOutput::new(RATE);
        let (player, rx) = start(&output, speed);
        player.push(clip(&[tone(24_000, 8_000.0)], &[], false));
        player.end();
        let (taken, events) = play_to_end(&output, &rx);
        assert_eq!(taken, speech + pause, "{speed}");
        assert_eq!(ends(&events), vec![&PlayEnd::Finished]);
        let heard = heard(&output);
        assert_eq!(heard[0], 0.0, "{speed}");
        assert_eq!(heard[speech - 1], 0.0, "{speed}: faded out");
        assert_eq!(heard[speech..], vec![0.0; pause][..]);
        let middle = &heard[speech / 4..speech * 3 / 4];
        assert!(
            (rms(middle) - TARGET_RMS).abs() < TARGET_RMS * 0.03,
            "{speed}: {}",
            rms(middle)
        );
        assert!(peak(&heard) <= PEAK_LIMIT, "{speed}");
        player.stop();
    }
}

#[test]
fn another_device_rate_is_resampled_and_the_place_stays_on_the_units_timeline() {
    let output = FakeOutput::new(48_000);
    let (player, rx) = start(&output, 1.0);
    player.push(clip(&[framed()], &[], false));
    player.end();
    output.take(20_000);
    let at = player.place().unwrap().sample;
    assert!((9_999..=10_001).contains(&at), "{at}");
    let (rest, events) = play_to_end(&output, &rx);
    assert!(
        (20_000 + rest).abs_diff(2 * (FRAMED_LEN + UNIT_PAUSE)) <= 2,
        "{}",
        20_000 + rest
    );
    assert_eq!(ends(&events), vec![&PlayEnd::Finished]);
    player.stop();
}

#[test]
fn an_underrun_plays_silence_and_waits_and_the_end_comes_once_after_the_last_unit() {
    let output = FakeOutput::new(RATE);
    let (player, rx) = start(&output, 1.5);
    player.push(clip(&[framed()], &[], false));
    output.take(17_440 + 4_800);
    assert_waiting(&player, &output, &rx);
    assert_eq!(
        player.place(),
        Some(Place {
            sentence: Sentence {
                unit: 0,
                sentence: 0
            },
            sample: FRAMED_LEN as u32
        })
    );
    player.push(clip(&[framed()], &[], true));
    output.take(17_440 + 8_800);
    assert_waiting(&player, &output, &rx);
    player.end();
    let (taken, events) = play_to_end(&output, &rx);
    assert_eq!(taken, 0);
    assert_eq!(ends(&events), vec![&PlayEnd::Finished], "exactly once");
    assert_eq!(output.drain(10), 0);
    assert!(!output.running());
    player.push(clip(&[framed()], &[], false));
    player.pause();
    assert!(player.resume().is_ok());
    assert!(!player.next_sentence());
    player.stop();
}

fn waits(events: &[SpeechEvent]) -> Vec<bool> {
    events
        .iter()
        .filter_map(|e| match e {
            SpeechEvent::Waiting(waiting) => Some(*waiting),
            _ => None,
        })
        .collect()
}

/// The events of a feeder round run here and those the feeder sent so far.
fn round(player: &SpeechPlayer, rx: &mpsc::Receiver<SpeechEvent>) -> Vec<SpeechEvent> {
    let mut events: Vec<_> = rx.try_iter().collect();
    tick(player);
    events.extend(rx.try_iter());
    events
}

/// The events until one is `Waiting(waiting)`, that one included; 30 s is a guard.
fn until_waiting(rx: &mpsc::Receiver<SpeechEvent>, waiting: bool) -> Vec<SpeechEvent> {
    let mut events = Vec::new();
    while !waits(&events).contains(&waiting) {
        events.push(
            rx.recv_timeout(Duration::from_secs(30))
                .expect("no wait told"),
        );
    }
    events
}

#[test]
fn the_player_tells_when_it_played_all_it_has_and_when_it_sounds_again() {
    let output = FakeOutput::new(RATE);
    let (player, rx) = start(&output, 1.0);
    assert!(waits(&round(&player, &rx)).is_empty(), "no unit yet");
    player.push(clip(&[framed()], &[], false));
    // The planned pause after a unit is not a wait: all but its last sample.
    output.take(FRAMED_LEN + UNIT_PAUSE - 1);
    assert!(waits(&round(&player, &rx)).is_empty(), "in the pause");
    output.take(1);
    assert_eq!(waits(&until_waiting(&rx, true)), [true]);
    assert!(waits(&round(&player, &rx)).is_empty(), "told once");
    // Paused, nothing is awaited; resumed with no unit, it waits again.
    player.pause();
    assert_eq!(waits(&until_waiting(&rx, false)), [false]);
    assert!(player.resume().is_ok());
    assert_eq!(waits(&until_waiting(&rx, true)), [true]);
    // The next unit sounds: its sentence, then the wait is over.
    player.push(clip(&[framed()], &[], false));
    let events = until_waiting(&rx, false);
    assert_eq!(sentences(&events), [(1, 0)]);
    assert_eq!(waits(&events), [false]);
    // A restart while waiting sounds again with no new sentence.
    output.take(FRAMED_LEN + UNIT_PAUSE);
    until_waiting(&rx, true);
    player.restart_sentence();
    let events = until_waiting(&rx, false);
    assert!(sentences(&events).is_empty(), "{events:?}");
    // The last unit and the end: no wait after it.
    player.push(clip(&[framed()], &[], true));
    player.end();
    let (_, events) = play_to_end(&output, &rx);
    assert!(waits(&events).is_empty(), "{events:?}");
    assert_eq!(ends(&events), [&PlayEnd::Finished]);
    // A clear while waiting ends the wait; an empty player does not wait.
    let output = FakeOutput::new(RATE);
    let (player, rx) = start(&output, 1.0);
    player.push(clip(&[framed()], &[], false));
    output.take(FRAMED_LEN + UNIT_PAUSE);
    until_waiting(&rx, true);
    assert!(player.clear());
    assert_eq!(waits(&until_waiting(&rx, false)), [false]);
    assert!(waits(&round(&player, &rx)).is_empty());
    player.stop();
}

#[test]
fn an_end_before_any_unit_finishes_at_once_and_later_clips_are_ignored() {
    let output = FakeOutput::new(RATE);
    let (player, rx) = start(&output, 1.0);
    assert_eq!(player.place(), None);
    player.end();
    player.push(clip(&[framed()], &[], false));
    let (taken, events) = play_to_end(&output, &rx);
    assert_eq!(taken, 0);
    assert_eq!(events, vec![SpeechEvent::End(PlayEnd::Finished)]);
    assert_eq!(output.drain(10), 0);
    assert_eq!(player.place(), None);
    player.stop();
}

#[test]
fn pause_and_resume_keep_the_place_to_the_sample() {
    let output = FakeOutput::new(RATE);
    let (player, rx) = start(&output, 1.0);
    let raw = clip(&[tone(48_000, 8_000.0)], &[], false);
    let prepared = prepared(raw.clone());
    player.push(raw);
    output.take(10_000);
    player.pause();
    assert!(player.is_paused());
    assert_eq!(player.place().unwrap().sample, 10_000);
    assert!(!tick(&player));
    assert_eq!(output.drain(100), 0, "silent while paused");
    assert_eq!(player.place().unwrap().sample, 10_000);
    player.set_speed(2.0);
    player.set_speed(1.0);
    player.pause();
    assert!(player.resume().is_ok());
    assert!(!player.is_paused());
    assert_eq!(player.place().unwrap().sample, 10_000);
    player.end();
    let (taken, events) = play_to_end(&output, &rx);
    assert_eq!(taken, 38_000 + UNIT_PAUSE);
    assert_eq!(ends(&events), vec![&PlayEnd::Finished]);
    let heard = heard(&output);
    assert_eq!(heard[..10_000], prepared[..10_000]);
    for k in 0..FADE {
        let want = prepared[10_000 + k] * k as f32 / FADE as f32;
        assert!((heard[10_000 + k] - want).abs() < 1e-7, "{k}");
    }
    assert_eq!(heard[10_000 + FADE..48_000], prepared[10_000 + FADE..]);
    player.stop();
}

#[test]
fn a_pause_in_the_pause_resumes_with_the_rest_of_it() {
    let output = FakeOutput::new(RATE);
    let (player, rx) = start(&output, 1.0);
    player.push(clip(&[tone(4_800, 8_000.0)], &[], false));
    player.push(clip(&[tone(4_800, 8_000.0)], &[], false));
    player.end();
    output.take(4_800 + 1_000);
    player.pause();
    assert_eq!(
        player.place(),
        Some(Place {
            sentence: Sentence {
                unit: 0,
                sentence: 0
            },
            sample: 4_800
        })
    );
    player.resume().unwrap();
    assert_eq!(play_to_end(&output, &rx).0, 6_200 + 4_800 + UNIT_PAUSE);
    let heard = heard(&output);
    assert!(heard[4_800..12_000].iter().all(|&v| v == 0.0));
    assert!(
        heard[12_000 + 210] != 0.0,
        "the second unit after exactly 7200"
    );
    player.stop();
}

/// Two sentences: tone A, a 0.2 s gap, then tone B from raw 40_800 (29_520 after the trim).
fn two_sentences() -> Clip {
    clip(
        &[
            zeros(12_000),
            tone(24_000, 8_000.0),
            zeros(4_800),
            tone(24_000, 8_000.0),
            zeros(12_000),
        ],
        &[40_800],
        false,
    )
}

/// Takes steps of `step`; the count of output samples after which the place first is in
/// sentence `s`.
fn crossing(output: &FakeOutput, player: &SpeechPlayer, s: Sentence, step: usize) -> usize {
    let mut taken = 0;
    loop {
        output.take(step);
        taken += step;
        if player.place().is_some_and(|p| p.sentence == s) {
            return taken;
        }
    }
}

#[test]
fn marks_are_crossed_in_order_where_their_sound_is() {
    // At 1x exact. Stretched, WSOLA takes each frame within its 12 ms search of the ideal source
    // place and the place is read per 20 ms block: allowed 12 ms + one 5 ms step = 408 samples.
    for (speed, tolerance) in [(1.0f32, 1usize), (1.5, 408), (2.0, 408)] {
        let output = FakeOutput::new(RATE);
        let (player, rx) = start(&output, speed);
        player.push(two_sentences());
        player.push(two_sentences());
        player.end();
        let at = crossing(
            &output,
            &player,
            Sentence {
                unit: 0,
                sentence: 1,
            },
            120,
        );
        let (_, events) = play_to_end(&output, &rx);
        assert_eq!(
            sentences(&events),
            vec![(0, 0), (0, 1), (1, 0), (1, 1)],
            "{speed}"
        );
        assert_eq!(ends(&events).len(), 1);
        let heard = heard(&output);
        let gap = (27_120.0 / speed) as usize;
        let onset = gap + heard[gap..].iter().position(|v| v.abs() > 0.005).unwrap();
        let ideal = (29_520.0 / speed) as usize;
        if speed == 1.0 {
            assert_eq!((at, onset), (29_520, 29_520 + 1));
        }
        assert!(
            at.abs_diff(onset) <= tolerance,
            "{speed}: crossed at {at}, sound at {onset}, ideal {ideal}"
        );
        player.stop();
    }
}

#[test]
fn previous_sentence_goes_to_the_mark_or_to_the_one_before_near_its_start() {
    let place = |sentence: (usize, usize), sample: u32| Place {
        sentence: Sentence {
            unit: sentence.0,
            sentence: sentence.1,
        },
        sample,
    };
    let output = FakeOutput::new(RATE);
    let (player, rx) = start(&output, 1.0);
    player.push(two_sentences());
    player.push(two_sentences());
    let unit_len = Unit::new(two_sentences(), RATE).len();
    let prepared = prepared(two_sentences());
    // Exactly 1 s into sentence 1 is no longer near its start: back to its mark.
    output.take(29_520 + 24_000);
    assert_eq!(player.place(), Some(place((0, 1), 53_520)));
    player.previous_sentence();
    assert_eq!(
        player.place(),
        Some(place((0, 1), 29_520)),
        "start of the current one"
    );
    output.take(100);
    let heard_now = heard(&output);
    assert_eq!(heard_now[53_520], 0.0, "faded in from the mark");
    let want = prepared[29_520 + 50] * 50.0 / 192.0;
    assert!((heard_now[53_520 + 50] - want).abs() < 1e-7);
    // One sample short of a second: the one before.
    output.take(23_799);
    assert_eq!(player.place(), Some(place((0, 1), 29_520 + 23_899)));
    player.previous_sentence();
    assert_eq!(player.place(), Some(place((0, 0), 0)));
    player.previous_sentence();
    assert_eq!(
        player.place(),
        Some(place((0, 0), 0)),
        "nothing before the first"
    );
    assert!(player.next_sentence());
    assert_eq!(player.place(), Some(place((0, 1), 29_520)));
    assert!(player.next_sentence());
    assert_eq!(player.place(), Some(place((1, 0), 0)));
    // Near the start of a unit's first sentence: the last sentence of the unit before.
    output.take(2_400);
    player.previous_sentence();
    assert_eq!(player.place(), Some(place((0, 1), 29_520)));
    player.pause();
    assert!(player.next_sentence());
    assert!(player.next_sentence());
    assert_eq!(player.place(), Some(place((1, 1), 29_520)));
    assert!(!player.next_sentence(), "the next unit has not come");
    assert_eq!(player.place(), Some(place((1, 1), 29_520)));
    assert!(player.is_paused(), "jumps keep a pause");
    assert!(!output.running());
    player.resume().unwrap();
    // Played to the end and waiting: back to the start of the last sentence.
    output.take(unit_len as usize - 29_520 + UNIT_PAUSE);
    let events = assert_waiting(&player, &output, &rx);
    assert_eq!(player.place(), Some(place((1, 1), unit_len)));
    player.previous_sentence();
    assert_eq!(player.place(), Some(place((1, 1), 29_520)));
    assert_eq!(sentences(&events).first(), Some(&(0, 0)));
    player.stop();
}

#[test]
fn restart_sentence_goes_to_the_current_mark_with_no_grace() {
    let place = |sentence: (usize, usize), sample: u32| Place {
        sentence: Sentence {
            unit: sentence.0,
            sentence: sentence.1,
        },
        sample,
    };
    let output = FakeOutput::new(RATE);
    let (player, _rx) = start(&output, 1.0);
    player.restart_sentence();
    assert_eq!(player.place(), None, "nothing to restart before a unit");
    player.push(two_sentences());
    player.push(two_sentences());
    let unit_len = Unit::new(two_sentences(), RATE).len();
    output.take(29_520 + 100);
    player.restart_sentence();
    assert_eq!(
        player.place(),
        Some(place((0, 1), 29_520)),
        "a moment into a sentence: its own start, not the one before"
    );
    output.take(29_520 + 100);
    player.restart_sentence();
    assert_eq!(
        player.place(),
        Some(place((0, 1), 29_520)),
        "far into it: the same"
    );
    assert!(player.next_sentence());
    player.restart_sentence();
    assert_eq!(player.place(), Some(place((1, 0), 0)), "at a unit's start");
    player.pause();
    assert!(player.next_sentence());
    player.restart_sentence();
    assert!(player.is_paused(), "a restart keeps a pause");
    assert_eq!(player.place(), Some(place((1, 1), 29_520)));
    player.resume().unwrap();
    output.take(unit_len as usize - 29_520 + UNIT_PAUSE / 2);
    assert_eq!(
        player.place(),
        Some(place((1, 1), unit_len)),
        "in the pause"
    );
    player.restart_sentence();
    assert_eq!(player.place(), Some(place((1, 1), 29_520)));
    player.stop();
}

#[test]
fn a_jump_to_a_unit_goes_to_its_start_and_tells_only_it() {
    let output = FakeOutput::new(RATE);
    let (player, rx) = start(&output, 1.0);
    player.jump_to_unit(0);
    assert_eq!(player.place(), None, "nothing to jump to before a unit");
    for _ in 0..4 {
        player.push(two_sentences());
    }
    output.take(100);
    let start_of = |unit| {
        Some(Place {
            sentence: Sentence { unit, sentence: 0 },
            sample: 0,
        })
    };
    player.jump_to_unit(3);
    assert_eq!(player.place(), start_of(3), "on, past two units");
    player.jump_to_unit(4);
    assert_eq!(
        player.place(),
        start_of(3),
        "a unit not arrived changes nothing"
    );
    player.pause();
    player.jump_to_unit(1);
    assert!(player.is_paused(), "a jump keeps a pause");
    assert_eq!(player.place(), start_of(1), "back");
    player.resume().unwrap();
    player.end();
    let (_, events) = play_to_end(&output, &rx);
    let told = sentences(&events);
    let back = told.iter().position(|&s| s == (1, 0)).unwrap();
    assert!(
        told[..back].iter().all(|&(unit, _)| unit == 0 || unit == 3),
        "the units passed are never told: {told:?}"
    );
    assert_eq!(
        told[back..],
        [(1, 0), (1, 1), (2, 0), (2, 1), (3, 0), (3, 1)]
    );
    assert_eq!(ends(&events), [&PlayEnd::Finished]);
}

#[test]
fn a_clear_drops_every_unit_and_the_end_and_the_next_unit_plays_as_the_first() {
    let output = FakeOutput::new(RATE);
    let (player, rx) = start(&output, 1.0);
    player.push(two_sentences());
    player.push(two_sentences());
    player.end();
    output.take(100);
    player.pause();
    player.clear();
    assert!(player.is_paused(), "a clear keeps a pause");
    assert_eq!(player.place(), None, "no unit left");
    player.resume().unwrap();
    assert_waiting(&player, &output, &rx);
    player.push(two_sentences());
    let first = Sentence {
        unit: 0,
        sentence: 0,
    };
    assert_eq!(
        player.place(),
        Some(Place {
            sentence: first,
            sample: 0
        })
    );
    player.end();
    let (_, events) = play_to_end(&output, &rx);
    let told = sentences(&events);
    assert_eq!(told[told.len() - 2..], [(0, 0), (0, 1)], "{told:?}");
    assert_eq!(ends(&events), [&PlayEnd::Finished]);
}

#[test]
fn a_speed_change_mid_stream_is_heard_soon_and_has_no_jump() {
    let output = FakeOutput::new(RATE);
    let (player, rx) = start(&output, 1.0);
    let amp = 8_000.0;
    // A quarter period in, so the copy stops at a crest (blocks are whole periods): a stretcher
    // started there without its early hop would step from the crest to 0.
    player.push(clip(&[tone(96_020, amp)[20..].to_vec()], &[], false));
    player.end();
    output.take(12_000);
    player.set_speed(2.0);
    // The ring holds at most 250 ms of the old speed.
    output.take(6_000 + 1_440);
    let before = player.place().unwrap().sample;
    output.take(4_800);
    let moved = player.place().unwrap().sample - before;
    assert!(moved.abs_diff(9_600) <= 400, "2x heard: {moved}");
    player.set_speed(1.5);
    play_to_end(&output, &rx);
    let heard = heard(&output);
    let speech_len = heard.iter().rposition(|&v| v != 0.0).unwrap();
    let speech = &heard[FADE..speech_len - FADE];
    // A sine's largest step between samples is its amplitude times 2π / period; the joins may
    // add a little, a click is many times more.
    let natural = TARGET_RMS * std::f32::consts::SQRT_2 * std::f32::consts::TAU / PERIOD as f32;
    assert!(
        max_step(speech) <= natural * 1.25,
        "{} vs {natural}",
        max_step(speech)
    );
    assert!(speech_len < 96_000 * 3 / 4, "{speech_len}");
    player.stop();
}

#[test]
fn a_jump_drops_the_old_audio_and_the_stretcher_keeps_no_tail() {
    let output = FakeOutput::new(RATE);
    let (player, rx) = start(&output, 2.0);
    player.push(clip(&[tone(48_000, 8_000.0)], &[], false));
    player.push(clip(&[framed()], &[], false));
    output.take(6_000);
    assert!(player.next_sentence());
    // Unit 1 starts with 720 samples of silence: 360 at 2x, minus nothing.
    output.take(340);
    assert!(
        heard(&output)[6_000..].iter().all(|&v| v == 0.0),
        "a tail of unit 0"
    );
    player.end();
    let (_, events) = play_to_end(&output, &rx);
    assert_eq!(ends(&events), vec![&PlayEnd::Finished]);
    let heard = heard(&output);
    assert_eq!(heard.len(), 6_000 + 13_080 + 3_600);
    player.stop();
}

#[test]
fn a_device_error_ends_the_playback_and_a_stop_ends_it_without_an_event() {
    let output = FakeOutput::new(RATE);
    let (player, rx) = start(&output, 1.0);
    player.push(clip(&[framed()], &[], false));
    output.take(100);
    output.fail("device unplugged");
    let (_, events) = play_to_end(&output, &rx);
    assert_eq!(
        ends(&events),
        vec![&PlayEnd::Failed("device unplugged".into())]
    );
    assert!(!output.running());
    player.stop();

    let output = FakeOutput::new(RATE);
    let (player, rx) = start(&output, 1.0);
    player.push(clip(&[framed()], &[], false));
    output.take(100);
    player.stop();
    assert!(!output.running());
    assert_no_end_after_stop(&rx);
}

#[test]
fn every_sentence_crossed_is_reported_even_empty_ones_crossed_at_once() {
    // Sentences 0..=4 start at 0, 0, 29_520, 29_520 and the end: 0, 2 and 4 are empty.
    let output = FakeOutput::new(RATE);
    let (player, rx) = start(&output, 1.0);
    player.push(clip_marks(
        two_sentences(),
        &[u32::MAX, 40_800, 5_000, 40_800],
    ));
    player.end();
    let (_, events) = play_to_end(&output, &rx);
    assert_eq!(sentences(&events), vec![(0, 1), (0, 2), (0, 3), (0, 4)]);
    player.stop();
}

#[test]
fn previous_after_a_short_last_sentence_replays_it_once_it_was_heard_to_the_end() {
    // Sentence 1 is 18_720..26_160: 0.31 s.
    let output = FakeOutput::new(RATE);
    let (player, _rx) = start(&output, 1.0);
    let short = || clip(&[framed()], &[30_000], false);
    player.push(short());
    output.take(FRAMED_LEN + 100);
    player.previous_sentence();
    assert_eq!(
        player.place().map(|p| (p.sentence.sentence, p.sample)),
        Some((0, 0)),
        "in the pause: near its start"
    );
    player.stop();

    // Sentence 1 is 3_160..26_160 (23_000 samples); 1_100 of the pause make it heard 1 s + 4 ms.
    let output = FakeOutput::new(RATE);
    let (player, _rx) = start(&output, 1.0);
    player.push(clip(&[framed()], &[14_440], false));
    output.take(FRAMED_LEN + 1_100);
    player.previous_sentence();
    assert_eq!(
        player.place().map(|p| (p.sentence.sentence, p.sample)),
        Some((1, 3_160)),
        "the pause counts as heard"
    );
    player.stop();

    let output = FakeOutput::new(RATE);
    let (player, rx) = start(&output, 1.0);
    player.push(short());
    output.take(FRAMED_LEN + UNIT_PAUSE);
    assert_waiting(&player, &output, &rx);
    player.previous_sentence();
    assert_eq!(
        player.place().map(|p| (p.sentence.sentence, p.sample)),
        Some((1, 18_720)),
        "waiting after it"
    );
    player.stop();
}

#[test]
fn the_speed_is_clamped_and_a_non_finite_one_is_ignored() {
    // A silent unit plays only its 0.30 s pause divided by the speed.
    for (speeds, total) in [
        (&[f32::NAN][..], 3_600),
        (&[f32::INFINITY, f32::NEG_INFINITY][..], 3_600),
        (&[100.0][..], 3_600),
        (&[0.1][..], 14_400),
        (&[-1.0][..], 14_400),
        (&[1.0][..], UNIT_PAUSE),
    ] {
        let output = FakeOutput::new(RATE);
        let (player, rx) = start(&output, 2.0);
        speeds.iter().for_each(|&s| player.set_speed(s));
        player.push(clip(&[zeros(10)], &[], false));
        player.end();
        assert_eq!(play_to_end(&output, &rx).0, total, "{speeds:?}");
        player.stop();
    }
    let output = FakeOutput::new(RATE);
    let (player, rx) = start(&output, f32::NAN);
    player.push(clip(&[zeros(10)], &[], false));
    player.end();
    assert_eq!(
        play_to_end(&output, &rx).0,
        UNIT_PAUSE,
        "a non-finite start speed is 1x"
    );
    player.stop();
}

#[test]
fn odd_inputs_do_not_panic() {
    assert!(
        SpeechPlayer::start(
            Box::new(FakeOutput::new(RATE)),
            0,
            1.0,
            Pauses::default(),
            |_| {}
        )
        .is_err()
    );
    assert!(
        SpeechPlayer::start(
            Box::new(FakeOutput::new(0)),
            RATE,
            1.0,
            Pauses::default(),
            |_| {}
        )
        .is_err()
    );
    let output = FakeOutput::new(RATE);
    let (player, rx) = start(&output, f32::NAN);
    player.previous_sentence();
    assert!(!player.next_sentence());
    player.pause();
    player.pause();
    player.resume().unwrap();
    player.resume().unwrap();
    for speed in [f32::NAN, f32::INFINITY, -1.0, 0.0, 100.0] {
        player.set_speed(speed);
    }
    player.set_pauses(Pauses {
        unit: f64::NAN,
        paragraph: -3.0,
    });
    player.push(clip(&[], &[], false));
    player.push(clip(&[zeros(1)], &[u32::MAX, 0, 0], true));
    player.push(clip(&[vec![i16::MAX], vec![i16::MIN]], &[1, 2, 3], false));
    player.push(clip(&[tone(10, 30_000.0)], &[9, 1, u32::MAX, 4], false));
    // What the trim leaves of these units; the pauses are 0.
    output.take(6);
    assert_waiting(&player, &output, &rx);
    player.previous_sentence();
    player.previous_sentence();
    player.next_sentence();
    player.pause();
    player.set_speed(1.5);
    player.resume().unwrap();
    assert_waiting(&player, &output, &rx);
    player.end();
    player.end();
    let (_, events) = play_to_end(&output, &rx);
    assert_eq!(ends(&events), vec![&PlayEnd::Finished]);
    assert!(peak(&heard(&output)) <= PEAK_LIMIT);
    player.stop();

    let output = FakeOutput::new(RATE);
    let (player, _rx) = start(&output, 2.0);
    player.push(clip(&[tone(2_400, 8_000.0)], &[], false));
    output.take(1_200 + UNIT_PAUSE / 2);
    player.pause();
    player.set_speed(1.0);
    player.stop();
}

/// The first 8 ms of `heard[from..]` against the same tone three periods later (past the fade):
/// the largest gap to `k / 192` of it.
fn fade_in_error(heard: &[f32], from: usize) -> f32 {
    (0..FADE)
        .map(|k| (heard[from + k] - heard[from + k + 3 * PERIOD] * k as f32 / FADE as f32).abs())
        .fold(0.0, f32::max)
}

#[test]
fn a_resume_and_a_jump_fade_in_over_8_ms_when_stretched_too() {
    // Stretched, a steady tone stays a tone of the same period: WSOLA lines its frames up with
    // the waveform to the sample, so the tone three periods on is the shape the fade multiplies.
    // Allowed: 1 % of the tone's peak, for the 16-bit rounding and the overlap-add's ripple.
    let tolerance = 0.01 * TARGET_RMS * std::f32::consts::SQRT_2;
    let output = FakeOutput::new(RATE);
    let (player, rx) = start(&output, 1.5);
    player.push(clip(&[tone(48_000, 8_000.0)], &[], false));
    player.end();
    output.take(10_000);
    player.pause();
    player.resume().unwrap();
    output.take(1_000);
    let heard_now = heard(&output);
    assert_eq!(heard_now[10_000], 0.0, "1.5x: from 0");
    let error = fade_in_error(&heard_now, 10_000);
    assert!(error <= tolerance, "1.5x: {error}");
    assert!(
        peak(&heard_now[10_000 + FADE..]) > TARGET_RMS,
        "1.5x: then full"
    );
    play_to_end(&output, &rx);
    player.stop();

    let output = FakeOutput::new(RATE);
    let (player, rx) = start(&output, 2.0);
    // As `two_sentences` with a 2.5 s tone B: heard 1.05 s into it at 2x, back to its mark.
    let long_b = [
        zeros(12_000),
        tone(24_000, 8_000.0),
        zeros(4_800),
        tone(60_000, 8_000.0),
    ];
    player.push(clip(&long_b, &[40_800], false));
    player.end();
    let from = (29_520 + 50_400) / 2;
    output.take(from);
    player.previous_sentence();
    assert_eq!(player.place().unwrap().sample, 29_520);
    output.take(1_000);
    let heard_now = heard(&output);
    assert_eq!(heard_now[from], 0.0, "2x: from 0");
    let error = fade_in_error(&heard_now, from);
    assert!(error <= tolerance, "2x: {error}");
    assert!(
        peak(&heard_now[from + FADE..]) > TARGET_RMS,
        "2x: then full"
    );
    play_to_end(&output, &rx);
    player.stop();
}

#[test]
fn a_unit_start_after_a_pause_or_a_jump_plays_as_prepared() {
    let unit = || clip(&[vec![8_000; 2_000]], &[], false);
    let want = prepared(unit());
    let len = want.len();
    let as_prepared = |output: &FakeOutput, from: usize, case: &str| {
        let heard = heard(output);
        let off = (0..len).filter(|&k| heard[from + k] != want[k]).count();
        assert_eq!(off, 0, "{case}: samples not as prepared");
    };

    let output = FakeOutput::new(RATE);
    let (player, rx) = start(&output, 1.0);
    player.pause();
    player.resume().unwrap();
    player.push(unit());
    player.end();
    play_to_end(&output, &rx);
    as_prepared(&output, 0, "a resume before the first unit");
    player.stop();

    let output = FakeOutput::new(RATE);
    let (player, rx) = start(&output, 1.0);
    player.push(unit());
    output.take(len + UNIT_PAUSE);
    assert_waiting(&player, &output, &rx);
    player.pause();
    player.resume().unwrap();
    player.push(unit());
    player.end();
    play_to_end(&output, &rx);
    as_prepared(
        &output,
        len + UNIT_PAUSE,
        "a resume while waiting for the next unit",
    );
    player.stop();

    let output = FakeOutput::new(RATE);
    let (player, rx) = start(&output, 1.0);
    player.push(unit());
    player.push(unit());
    player.end();
    assert!(player.next_sentence());
    play_to_end(&output, &rx);
    as_prepared(&output, 0, "a jump to the next unit's start");
    player.stop();
}

#[test]
fn a_resume_one_sample_into_a_unit_or_one_before_its_end_fades_in_and_the_next_unit_is_as_prepared()
{
    let unit = || clip(&[tone(4_800, 8_000.0)], &[], false);
    let want = prepared(unit());
    let len = want.len();
    let resumed_at = |at: usize| {
        let output = FakeOutput::new(RATE);
        let (player, rx) = start(&output, 1.0);
        player.push(unit());
        player.push(unit());
        player.end();
        output.take(at);
        player.pause();
        player.resume().unwrap();
        play_to_end(&output, &rx);
        player.stop();
        let heard = heard(&output);
        assert_eq!(heard.len(), 2 * (len + UNIT_PAUSE), "at {at}: length");
        heard
    };

    let heard = resumed_at(1);
    assert_eq!(heard[0], want[0]);
    for k in 0..FADE {
        let fade_in = want[1 + k] * k as f32 / FADE as f32;
        assert!((heard[1 + k] - fade_in).abs() < 1e-7, "at 1: {k}");
    }
    assert_eq!(heard[1 + FADE..len], want[1 + FADE..]);

    let heard = resumed_at(len - 1);
    assert_eq!(heard[..len - 1], want[..len - 1]);
    assert_eq!(heard[len - 1], 0.0, "at len - 1: the fade starts from 0");
    assert!(heard[len..len + UNIT_PAUSE].iter().all(|&v| v == 0.0));
    assert_eq!(
        heard[len + UNIT_PAUSE..2 * len + UNIT_PAUSE],
        want[..],
        "the next unit carries no fade"
    );
}

#[test]
fn the_player_may_be_dropped_or_stopped_inside_its_end_event() {
    for stop in [false, true] {
        let output = FakeOutput::new(RATE);
        let slot: Arc<Mutex<Option<SpeechPlayer>>> = Arc::default();
        let in_event = slot.clone();
        let (tx, rx) = mpsc::channel();
        let player = SpeechPlayer::start(
            Box::new(output.clone()),
            RATE,
            1.0,
            Pauses::default(),
            move |e| {
                if matches!(e, SpeechEvent::End(_)) {
                    let player = in_event.lock().unwrap().take();
                    if stop {
                        player.unwrap().stop();
                    } else {
                        drop(player);
                    }
                }
                let _ = tx.send(e);
            },
        )
        .unwrap();
        player.push(clip(&[tone(4_800, 8_000.0)], &[], false));
        *slot.lock().unwrap() = Some(player);
        slot.lock().unwrap().as_ref().unwrap().end();
        // A panic in the callback drops the sender before the `End` is sent.
        let (taken, events) = play_to_end(&output, &rx);
        assert_eq!(taken, 4_800 + UNIT_PAUSE, "stop {stop}");
        assert_eq!(events.last(), Some(&SpeechEvent::End(PlayEnd::Finished)));
        assert_eq!(ends(&events).len(), 1, "stop {stop}: nothing after it");
        assert!(slot.lock().unwrap().is_none());
        assert!(!output.running(), "stop {stop}");
    }
}

#[test]
fn an_output_that_cannot_start_again_after_a_jump_ends_the_playback_once() {
    for jump in ["next", "previous", "restart", "unit", "clear"] {
        let output = FakeOutput::new(RATE);
        let (player, rx) = start(&output, 1.0);
        player.push(two_sentences());
        player.push(two_sentences());
        output.take(1_000);
        output.refuse_start("device gone");
        match jump {
            "next" => assert!(!player.next_sentence()),
            "previous" => player.previous_sentence(),
            "unit" => assert!(player.jump_to_unit(1)),
            "clear" => assert!(player.clear()),
            _ => player.restart_sentence(),
        }
        let (taken, events) = play_to_end(&output, &rx);
        assert_eq!(taken, 0, "{jump}");
        assert_eq!(
            ends(&events),
            vec![&PlayEnd::Failed("device gone".into())],
            "{jump}"
        );
        assert!(!output.running());
        assert!(!player.next_sentence(), "ended");
        let place = player.place();
        player.restart_sentence();
        player.previous_sentence();
        assert_eq!(player.place(), place, "{jump}: no jump once ended");
        assert!(!output.running(), "{jump}: no start once ended");
        assert!(rx.try_recv().is_err(), "{jump}: nothing after the end");
        player.stop();
    }
}

#[test]
fn a_stretched_unit_plays_its_sound_to_the_end() {
    // The last 600 samples are 4 times louder. Each loud sample is heard for 1 / speed output
    // samples, so the count of loud ones scales so; 10 % covers WSOLA's windows at the edges.
    let mut raw = tone(24_000, 4_000.0);
    raw[23_400..].iter_mut().for_each(|v| *v *= 4);
    let loud = |speed: f32| {
        let output = FakeOutput::new(RATE);
        let (player, rx) = start(&output, speed);
        player.push(clip(std::slice::from_ref(&raw), &[], false));
        player.end();
        let (taken, _) = play_to_end(&output, &rx);
        player.stop();
        let heard = heard(&output);
        let speech = &heard[..taken - (UNIT_PAUSE as f32 / speed) as usize];
        let level = peak(&speech[..speech.len() / 2]) * 1.5;
        speech.iter().filter(|v| v.abs() > level).count() as f32
    };
    let at_1x = loud(1.0);
    assert!(at_1x > 300.0, "{at_1x}");
    for speed in [2.0f32, 0.5] {
        let want = at_1x / speed;
        let got = loud(speed);
        assert!((got - want).abs() <= want * 0.1, "{speed}: {got} vs {want}");
    }
}

/// A replay on the floor: its stop (drop) notes whether the speech's output had started yet.
struct FakeReplay {
    speech: FakeOutput,
    stopped: Arc<Mutex<Vec<bool>>>,
}

impl Drop for FakeReplay {
    fn drop(&mut self) {
        self.stopped.lock().unwrap().push(self.speech.running());
    }
}

type Reading = (Floor<SpeechPlayer>, mpsc::Receiver<SpeechEvent>);

fn read(arbiter: &Arbiter, output: &FakeOutput) -> std::result::Result<Reading, Refused<String>> {
    let (tx, rx) = mpsc::channel();
    let on_event = move |e| {
        let _ = tx.send(e);
    };
    read_aloud(
        arbiter,
        arbiter.era(),
        || true,
        Box::new(output.clone()),
        RATE,
        1.0,
        Pauses::default(),
        on_event,
    )
    .map(|floor| (floor.expect("nothing happened since the era"), rx))
    .map_err(|refused| match refused {
        Refused::Recording => Refused::Recording,
        Refused::Failed(e) => Refused::Failed(e.to_string()),
    })
}

#[test]
fn read_aloud_stops_the_replay_before_it_starts_and_plays_on_the_floor_to_its_end() {
    let arbiter = Arbiter::default();
    let output = FakeOutput::new(RATE);
    let stopped = Arc::<Mutex<Vec<bool>>>::default();
    let replay = FakeReplay {
        speech: output.clone(),
        stopped: stopped.clone(),
    };
    let replay = arbiter.take(Voice::Replay, || Ok::<_, ()>(replay)).unwrap();
    let (floor, rx) = read(&arbiter, &output).unwrap();
    assert_eq!(
        *stopped.lock().unwrap(),
        [false],
        "the replay stopped once, before the speech's output started"
    );
    assert!(!replay.is_on());
    assert_eq!(arbiter.sounding(), Some(Voice::ReadAloud));
    assert!(output.running());
    let unit = clip(&[framed()], &[], false);
    let expected = prepared(unit.clone());
    floor.with(|p| p.push(unit)).unwrap();
    floor.with(SpeechPlayer::end).unwrap();
    let (taken, events) = play_to_end(&output, &rx);
    assert_eq!(taken, FRAMED_LEN + UNIT_PAUSE);
    assert_eq!(ends(&events), [&PlayEnd::Finished]);
    assert_eq!(heard(&output)[..FRAMED_LEN], expected[..]);
    drop(replay);
    assert_eq!(
        (arbiter.sounding(), stopped.lock().unwrap().len()),
        (Some(Voice::ReadAloud), 1),
        "the old floor frees nothing and stops nothing twice"
    );
    drop(floor);
    assert_eq!(
        arbiter.sounding(),
        None,
        "dropped on End, the floor is free"
    );
}

#[test]
fn a_recording_stops_read_aloud_at_once_and_refuses_it_while_on() {
    let arbiter = Arbiter::default();
    let output = FakeOutput::new(RATE);
    let (floor, rx) = read(&arbiter, &output).unwrap();
    floor
        .with(|p| p.push(clip(&[framed()], &[], false)))
        .unwrap();
    output.take(1_000);
    let on = arbiter.record();
    assert!(!output.running(), "stopped at once");
    assert!(!floor.is_on());
    assert_eq!(arbiter.sounding(), None);
    assert_no_end_after_stop(&rx);

    let later = FakeOutput::new(RATE);
    assert_eq!(read(&arbiter, &later).err(), Some(Refused::Recording));
    assert!(!later.running(), "the refused speech never started");
    assert!(heard(&later).is_empty());
    drop((on, floor));
    let (again, _rx) = read(&arbiter, &later).unwrap();
    assert!(
        later.running(),
        "the recording's end lets speech start again"
    );
    again.stop();
    assert!(!later.running());
    assert_eq!(arbiter.sounding(), None);
}

#[test]
fn a_read_aloud_whose_output_does_not_start_leaves_the_floor_free() {
    let arbiter = Arbiter::default();
    let output = FakeOutput::new(RATE);
    output.refuse_start("busy device");
    assert_eq!(
        read(&arbiter, &output).err(),
        Some(Refused::Failed("busy device".into()))
    );
    assert_eq!(arbiter.sounding(), None);
}

/// Half the paused wait: a feeder woken by a change acts well within it, one left to its
/// timeout does not.
const PROMPT: Duration = Duration::from_millis(500);

/// Whether `done` holds within `limit`, polled every 2 ms.
fn within(limit: Duration, mut done: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + limit;
    loop {
        if done() {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        thread::sleep(Duration::from_millis(2));
    }
}

/// Pauses and gives the feeder time to see it and start its long wait.
fn pause_and_settle(player: &SpeechPlayer) {
    player.pause();
    thread::sleep(Duration::from_millis(50));
}

#[test]
fn while_playing_the_feeder_tops_up_the_ring_with_no_wake() {
    const TOP_UPS: usize = 20;
    let ring = ring_size(RATE);
    let output = FakeOutput::new(RATE);
    let (player, _rx) = start(&output, 1.0);
    // More speech than the takes below can use: the ring never stays empty for lack of it.
    player.push(clip(&[tone(ring * (TOP_UPS + 2), 8_000.0)], &[], false));
    output.take(1_000);
    let mut seen = 0;
    // One shared limit, so a single slow moment on a busy machine does not fail it; a feeder
    // left on the paused wait fills the ring about once a second and cannot reach the count.
    assert!(within(PROMPT * 5, || {
        seen += usize::from(output.take_ready(ring) > 0);
        seen == TOP_UPS
    }));
    player.stop();
}

#[test]
fn a_resume_wakes_a_paused_feeder_at_once() {
    let output = FakeOutput::new(RATE);
    let (player, _rx) = start(&output, 1.0);
    player.push(clip(&[tone(48_000, 8_000.0)], &[], false));
    output.take(1_000);
    pause_and_settle(&player);
    player.resume().unwrap();
    assert!(within(PROMPT, || output.take_ready(usize::MAX) > 0));
    player.stop();
}

#[test]
fn a_move_wakes_a_paused_feeder_at_once() {
    let output = FakeOutput::new(RATE);
    let (player, rx) = start(&output, 1.0);
    player.push(two_sentences());
    player.push(two_sentences());
    output.take(100);
    pause_and_settle(&player);
    rx.try_iter().for_each(drop);
    assert!(player.jump_to_unit(1));
    let mut told = Vec::new();
    assert!(within(PROMPT, || {
        told.extend(rx.try_iter());
        sentences(&told).contains(&(1, 0))
    }));
    assert!(player.is_paused());
    player.stop();
}

#[test]
fn an_end_wakes_a_paused_feeder_at_once() {
    let output = FakeOutput::new(RATE);
    let (player, rx) = start(&output, 1.0);
    player.push(clip(&[tone(4_800, 8_000.0)], &[], false));
    output.take(4_800 + UNIT_PAUSE);
    until_waiting(&rx, true);
    pause_and_settle(&player);
    player.end();
    let mut events = Vec::new();
    assert!(within(PROMPT, || {
        events.extend(rx.try_iter());
        !ends(&events).is_empty()
    }));
    assert_eq!(ends(&events), [&PlayEnd::Finished]);
}

#[test]
fn an_output_error_while_paused_ends_the_playback_within_the_paused_wait() {
    let output = FakeOutput::new(RATE);
    let (player, rx) = start(&output, 1.0);
    player.push(clip(&[tone(48_000, 8_000.0)], &[], false));
    output.take(1_000);
    pause_and_settle(&player);
    rx.try_iter().for_each(drop);
    let failed = Instant::now();
    output.fail("device unplugged");
    assert!(
        rx.recv_timeout(Duration::from_millis(200)).is_err(),
        "a paused feeder does not wake every tick"
    );
    let end = rx
        .recv_timeout(PAUSED_TICK + Duration::from_secs(1))
        .expect("the error is reported within the paused wait");
    assert_eq!(
        end,
        SpeechEvent::End(PlayEnd::Failed("device unplugged".into()))
    );
    assert!(failed.elapsed() < PAUSED_TICK + Duration::from_secs(1));
    player.stop();
}
