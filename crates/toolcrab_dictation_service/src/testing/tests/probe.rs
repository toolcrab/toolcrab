//! The probe of a text field: heard once and decoded, never a dictation, its audio gone
//! however it ends.

use super::*;

impl Rig {
    fn probe_wav(&self) -> PathBuf {
        self.store().probe_path()
    }

    /// Pushes `samples` into the probe and waits until its file holds `total`.
    fn probe_record(&self, samples: &[f32], total: usize) {
        self.mic.push(samples);
        let path = self.probe_wav();
        wait_for("the probe's writer", || {
            wav::sample_count(&path).is_ok_and(|n| n as usize == total)
        });
    }

    fn previews(&self) -> usize {
        self.engines.preview_starts.load(Ordering::SeqCst)
    }
}

fn state(handle: &DictationHandle) -> Option<ProbeState> {
    handle.snapshot().probe.map(|p| p.state)
}

fn wait_probe(handle: &DictationHandle, want: ProbeState) {
    wait_for(&format!("the probe {want:?}"), || {
        state(handle).as_ref() == Some(&want)
    });
}

fn heard(text: &str) -> ProbeState {
    ProbeState::Heard(text.into())
}

/// Speech, then a pause of `pause_ms`.
fn phrase(id: u32, pause_ms: usize) -> Vec<f32> {
    audio(&[(300, None), (1_500, Some(id)), (pause_ms, None)])
}

/// A round trip through the controller: what it was sent before has been taken.
fn settle(handle: &DictationHandle) {
    handle.dismiss_language_hint().unwrap();
}

#[test]
fn a_pause_after_speech_ends_it_with_the_heard_text_and_nothing_left() {
    let rig = rig("probe-heard");
    rig.install();
    let handle = rig.start();
    assert_eq!(handle.probe_start(None), Ok(1));
    assert_eq!(state(&handle), Some(ProbeState::Listening));
    let samples = phrase(7, 1_000);
    rig.mic.push(&samples);
    wait_probe(&handle, heard("w7."));
    let snapshot = handle.snapshot();
    assert_eq!(snapshot.probe.unwrap().seq, 1);
    assert_eq!(snapshot.dictations, [], "no dictation");
    assert_eq!(snapshot.recording, None);
    assert!(!rig.probe_wav().exists(), "the audio is gone");
    assert!(
        !rig.root().join("sessions").exists()
            || fs::read_dir(rig.root().join("sessions")).unwrap().count() == 0,
        "no session folder"
    );
    assert_eq!(rig.outlet.calls(), [], "nothing copied or pasted");
    assert_eq!(rig.glances.notices(), [] as [&str; 0], "no notice");
    assert_eq!(rig.clock.now_ms(), T0, "the pause, not the cap");
    handle.shutdown();
}

#[test]
fn a_pause_shorter_than_its_silence_keeps_it_listening() {
    let rig = rig("probe-short-pause");
    rig.install();
    let handle = rig.start();
    handle.probe_start(None).unwrap();
    let short = PROBE_SILENCE as usize * 1000 / S - 100;
    let mut samples = phrase(2, short);
    samples.extend(audio(&[(1_000, Some(2))]));
    rig.probe_record(&samples, samples.len());
    wait_for("a draft", || rig.previews() > 0);
    settle(&handle);
    assert_eq!(state(&handle), Some(ProbeState::Listening));
    handle.probe_stop(None).unwrap();
    wait_probe(&handle, heard("w2."));
    handle.shutdown();
}

#[test]
fn it_ends_at_the_cap_and_not_a_millisecond_before() {
    let rig = rig("probe-cap");
    rig.install();
    let handle = rig.start();
    handle.probe_start(None).unwrap();
    let running = audio(&[(300, None), (2_000, Some(3))]);
    rig.probe_record(&running, running.len());
    wait_for("a draft", || rig.previews() > 0);
    rig.clock.advance(PROBE_MAX_MS - 1);
    settle(&handle);
    assert_eq!(state(&handle), Some(ProbeState::Listening));
    rig.clock.advance(1);
    wait_probe(&handle, heard("w3."));
    assert!(!rig.probe_wav().exists());
    handle.shutdown();
}

#[test]
fn a_second_click_stops_it_and_decodes_what_it_heard() {
    let rig = rig("probe-stop");
    rig.install();
    let handle = rig.start();
    handle.probe_start(None).unwrap();
    let running = audio(&[(300, None), (1_200, Some(5))]);
    rig.probe_record(&running, running.len());
    handle.probe_stop(None).unwrap();
    assert_ne!(state(&handle), Some(ProbeState::Listening));
    wait_probe(&handle, heard("w5."));
    assert_eq!(
        handle.probe_stop(None),
        Ok(()),
        "a stop after the end changes nothing"
    );
    assert_eq!(state(&handle), Some(heard("w5.")));
    handle.shutdown();
}

#[test]
fn no_speech_says_so_and_a_stop_without_a_probe_is_nothing() {
    let rig = rig("probe-nothing");
    rig.install();
    let handle = rig.start();
    assert_eq!(handle.probe_stop(None), Ok(()));
    assert_eq!(state(&handle), None);
    handle.probe_start(None).unwrap();
    let quiet = audio(&[(1_000, None)]);
    rig.probe_record(&quiet, quiet.len());
    handle.probe_stop(None).unwrap();
    wait_probe(&handle, ProbeState::Nothing);
    assert_eq!(rig.decoded(), [] as [u32; 0]);
    assert!(!rig.probe_wav().exists());
    handle.shutdown();
}

#[test]
fn a_microphone_that_hears_only_zeros_fails_it_as_the_dictation_would() {
    let rig = rig("probe-silent");
    rig.install();
    let handle = rig.start();
    handle.probe_start(None).unwrap();
    rig.mic.push(&audio(&[(2_000, None)]));
    wait_probe(
        &handle,
        ProbeState::Failed(ProbeFailure::Mic(MicProblem::Silent)),
    );
    assert_eq!(handle.snapshot().mic, Some(MicProblem::Silent));
    assert!(!rig.probe_wav().exists());
    handle.shutdown();
}

#[test]
fn a_cancel_drops_it_and_its_audio_and_the_next_one_counts_on() {
    let rig = rig("probe-cancel");
    rig.install();
    let handle = rig.start();
    handle.probe_start(None).unwrap();
    let running = audio(&[(300, None), (1_000, Some(4))]);
    rig.probe_record(&running, running.len());
    assert!(rig.probe_wav().exists());
    handle.probe_cancel(None).unwrap();
    assert_eq!(state(&handle), None);
    assert!(!rig.probe_wav().exists());
    assert_eq!(handle.probe_cancel(None), Ok(()), "twice is nothing");
    assert_eq!(handle.probe_start(None), Ok(2));
    handle.probe_cancel(None).unwrap();
    handle.shutdown();
}

#[test]
fn only_one_runs_at_a_time() {
    let rig = rig("probe-one");
    rig.install();
    let handle = rig.start();
    handle.probe_start(None).unwrap();
    assert_eq!(handle.probe_start(None), Err(Error::Busy));
    assert_eq!(
        handle.snapshot().probe.unwrap().seq,
        1,
        "the running one stays"
    );
    assert_eq!(state(&handle), Some(ProbeState::Listening));
    handle.shutdown();
}

#[test]
fn it_is_refused_while_a_dictation_records_or_is_decoded_for_its_stop() {
    let rig = rig("probe-busy");
    rig.install();
    let handle = rig.start();
    let id = handle.start_recording().unwrap();
    assert_eq!(handle.probe_start(None), Err(Error::Busy));
    assert_eq!(state(&handle), Some(ProbeState::Failed(ProbeFailure::Busy)));
    assert!(!rig.probe_wav().exists());
    assert_eq!(
        handle.snapshot().recording,
        Some(id.clone()),
        "it records on"
    );
    rig.record(&id, &one(4), one(4).len());
    *lock(&rig.engines.hold) = Some(4);
    handle.stop().unwrap();
    wait_for("the decode", || rig.engines.held.load(Ordering::SeqCst) > 0);
    assert_eq!(handle.probe_start(None), Err(Error::Busy));
    *lock(&rig.engines.hold) = None;
    wait_state(&handle, &id, State::Done);
    assert_eq!(handle.probe_start(None), Ok(3));
    handle.shutdown();
}

#[test]
fn a_dictation_start_cancels_it() {
    let rig = rig("probe-dictation-wins");
    rig.install();
    let handle = rig.start();
    handle.probe_start(None).unwrap();
    let running = audio(&[(300, None), (1_000, Some(4))]);
    rig.probe_record(&running, running.len());
    let id = handle.start_recording().unwrap();
    let snapshot = handle.snapshot();
    assert_eq!(snapshot.probe, None);
    assert_eq!(snapshot.recording, Some(id.clone()));
    assert!(!rig.probe_wav().exists());
    rig.record(&id, &one(6), one(6).len());
    handle.stop().unwrap();
    assert_eq!(wait_state(&handle, &id, State::Done).text, "w6.");
    assert_eq!(state(&handle), None, "the probe stays dropped");
    handle.shutdown();
}

#[test]
fn a_failed_decode_says_why_and_leaves_nothing() {
    let rig = rig("probe-fail");
    rig.install();
    let handle = rig.start();
    *lock(&rig.engines.fail) = Some(7);
    handle.probe_start(None).unwrap();
    let running = audio(&[(300, None), (1_200, Some(7))]);
    rig.probe_record(&running, running.len());
    handle.probe_stop(None).unwrap();
    let why = "piece 7 cannot be decoded".to_string();
    wait_probe(&handle, ProbeState::Failed(ProbeFailure::Error(why)));
    assert_eq!(handle.snapshot().dictations, []);
    assert!(!rig.probe_wav().exists());
    handle.shutdown();
}

#[test]
fn without_the_model_it_is_not_offered() {
    let rig = rig("probe-no-model");
    let handle = rig.start();
    assert_eq!(handle.probe_start(None), Err(Error::NoModel));
    assert_eq!(
        state(&handle),
        Some(ProbeState::Failed(ProbeFailure::NoModel))
    );
    assert!(!rig.probe_wav().exists());
    handle.shutdown();
}

#[test]
fn beside_a_dictation_that_waits_for_the_model_it_says_no_model_and_not_busy() {
    let rig = rig("probe-no-model-waiting");
    let handle = rig.start();
    let id = rig.dictate(&handle, &one(4));
    assert_eq!(handle.model_delete("turbo"), Ok(false), "a refresh");
    assert_eq!(find(&handle, &id).waiting, Some(Waiting::NoModel));
    assert_eq!(handle.probe_start(None), Err(Error::NoModel));
    assert_eq!(
        state(&handle),
        Some(ProbeState::Failed(ProbeFailure::NoModel))
    );
    handle.shutdown();
}

#[test]
fn a_voice_command_comes_back_as_text_and_no_replacement_applies() {
    let rig = rig("probe-raw");
    rig.install();
    rig.say(&[(8, " New paragraph, stop recording.")]);
    let handle = rig.start();
    handle.replacement_add("paragraph", "section").unwrap();
    handle.probe_start(None).unwrap();
    rig.mic.push(&phrase(8, 1_000));
    wait_probe(&handle, heard("New paragraph, stop recording."));
    let snapshot = handle.snapshot();
    assert_eq!(snapshot.dictations, []);
    assert_eq!(snapshot.recording, None);
    assert_eq!(rig.outlet.calls(), []);
    handle.shutdown();
}

#[test]
fn a_probe_file_left_by_a_crash_is_removed_at_the_start() {
    let rig = rig("probe-leftover");
    rig.install();
    fs::create_dir_all(rig.root()).unwrap();
    write_wav(&rig.probe_wav(), &one(1));
    let handle = rig.start();
    assert!(!rig.probe_wav().exists());
    assert_eq!(
        handle.snapshot().dictations,
        [],
        "never taken as a dictation"
    );
    handle.shutdown();
}

#[test]
fn a_shutdown_while_it_listens_leaves_no_file() {
    let rig = rig("probe-shutdown");
    rig.install();
    let handle = rig.start();
    handle.probe_start(None).unwrap();
    let running = audio(&[(300, None), (1_000, Some(4))]);
    rig.probe_record(&running, running.len());
    handle.shutdown();
    assert!(!rig.probe_wav().exists());
}

#[test]
fn it_stops_the_replay_as_it_opens() {
    let rig = rig("probe-replay");
    rig.install();
    let a = saved_done(&rig, 1, &vec![0.25; S]);
    let handle = rig.start();
    handle.play(&a, None).unwrap();
    handle.probe_start(None).unwrap();
    assert_eq!(handle.snapshot().playing, None);
    assert!(!rig.speaker.running());
    assert_eq!(rig.arbiter.sounding(), None);
    handle.shutdown();
}

#[test]
fn it_stops_another_voice_but_a_replay_during_it_is_still_granted() {
    let rig = rig("probe-voices");
    rig.install();
    let a = saved_done(&rig, 1, &vec![0.25; S]);
    let handle = rig.start();
    let stops = Arc::new(AtomicUsize::new(0));
    let other = rig
        .arbiter
        .take(Voice::ReadAloud, || Ok::<_, ()>(OtherVoice(stops.clone())))
        .unwrap();
    handle.probe_start(None).unwrap();
    assert_eq!(stops.load(Ordering::SeqCst), 1);
    assert!(!other.is_on());
    assert_eq!(
        (rig.arbiter.sounding(), rig.arbiter.recording()),
        (None, false),
        "the probe holds no recording on the arbiter"
    );
    handle.play(&a, None).unwrap();
    assert_eq!(rig.arbiter.sounding(), Some(Voice::Replay));
    assert_eq!(state(&handle), Some(ProbeState::Listening));
    drop(other);
    handle.shutdown();
}

fn asked(handle: &DictationHandle) -> Option<(u64, bool)> {
    handle.snapshot().probe_asked.map(|a| (a.owner, a.refused))
}

#[test]
fn another_owner_neither_stops_nor_cancels_nor_replaces_a_running_one() {
    let rig = rig("probe-owner");
    rig.install();
    let handle = rig.start();
    assert_eq!(handle.probe_start(Some(1)), Ok(1));
    assert_eq!(asked(&handle), Some((1, false)));
    assert_eq!(handle.probe_start(Some(2)), Err(Error::Busy));
    settle(&handle);
    assert_eq!(asked(&handle), Some((2, true)));
    handle.probe_stop(Some(2)).unwrap();
    handle.probe_cancel(Some(2)).unwrap();
    settle(&handle);
    assert_eq!(state(&handle), Some(ProbeState::Listening));
    rig.mic.push(&phrase(7, 1_000));
    wait_probe(&handle, heard("w7."));
    assert_eq!(handle.snapshot().probe.unwrap().owner, Some(1));
    handle.probe_cancel(Some(2)).unwrap();
    settle(&handle);
    assert_eq!(state(&handle), Some(heard("w7.")), "still for its owner");
    handle.probe_cancel(Some(1)).unwrap();
    settle(&handle);
    assert_eq!(state(&handle), None, "the text is gone once taken");
    handle.shutdown();
}

#[test]
fn an_owner_stops_its_own_and_a_dictation_that_records_refuses_it_by_name() {
    let rig = rig("probe-owner-stop");
    rig.install();
    let handle = rig.start();
    handle.probe_start(Some(4)).unwrap();
    let running = audio(&[(300, None), (1_200, Some(5))]);
    rig.probe_record(&running, running.len());
    handle.probe_stop(Some(4)).unwrap();
    wait_probe(&handle, heard("w5."));
    handle.start_recording().unwrap();
    settle(&handle);
    assert_eq!(state(&handle), None);
    assert_eq!(asked(&handle), Some((4, false)), "dropped, not refused");
    assert_eq!(handle.probe_start(Some(5)), Err(Error::Busy));
    settle(&handle);
    let probe = handle.snapshot().probe.unwrap();
    assert_eq!(
        (probe.owner, probe.state),
        (Some(5), ProbeState::Failed(ProbeFailure::Busy))
    );
    handle.shutdown();
}
