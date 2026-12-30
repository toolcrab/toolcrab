//! A recording that is discarded or deleted while its folder cannot be removed: it is in the list
//! at once, as a restart would show it, and the user is told.

use super::*;
use crate::store::Wav;

/// The folder of a dictation that cannot be removed until this is dropped; its audio stays too.
struct Kept {
    #[cfg(unix)]
    dir: PathBuf,
    #[cfg(windows)]
    _audio: fs::File,
}

impl Kept {
    #[cfg(unix)]
    fn new(dir: PathBuf) -> Self {
        Self::set(&dir, 0o500);
        Self { dir }
    }

    #[cfg(unix)]
    fn set(dir: &Path, mode: u32) {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(dir, fs::Permissions::from_mode(mode)).unwrap();
    }

    #[cfg(windows)]
    fn new(dir: PathBuf) -> Self {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_SHARE_READ_AND_WRITE: u32 = 3;
        let _audio = fs::OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ_AND_WRITE)
            .open(dir.join("audio.wav"))
            .unwrap();
        Self { _audio }
    }
}

#[cfg(unix)]
impl Drop for Kept {
    fn drop(&mut self) {
        Self::set(&self.dir, 0o700);
    }
}

fn keep(rig: &Rig, id: &str) -> Kept {
    Kept::new(rig.store().session_dir(id).unwrap())
}

fn failed<T: std::fmt::Debug>(result: Result<T, Error>) -> Fault {
    match result {
        Err(Error::Failed(fault)) => fault,
        other => panic!("expected a failure, got {other:?}"),
    }
}

/// The failure that the service says it has logged.
fn failed_and_logged<T: std::fmt::Debug>(result: Result<T, Error>) -> Fault {
    match result {
        Err(Error::Logged(fault)) => fault,
        other => panic!("expected a logged failure, got {other:?}"),
    }
}

#[test]
fn each_prompt_that_cannot_be_deleted_is_logged_once_and_the_first_is_the_answer() {
    toolcrab_core::testing::capture_logs();
    let rig = rig("undeleted-prompts");
    let store = rig.store();
    let ids = [1, 2, 3].map(|n| {
        let id = saved_done(&rig, n, &one(1));
        as_prompt(&store, store.load(&id).unwrap().unwrap())
    });
    let handle = rig.start();
    let listed = || -> Vec<String> {
        let dictations = handle.snapshot().dictations;
        dictations.iter().rev().map(|d| d.id.clone()).collect()
    };
    assert_eq!(listed(), ids, "oldest first");
    let stay = [&ids[0], &ids[2]];
    let kept = stay.map(|id| keep(&rig, id));

    let fault = failed_and_logged(handle.delete_prompts());
    let root = rig.root().display().to_string();
    let lines = || {
        let mut lines = toolcrab_core::testing::logged();
        lines.retain(|line| line.contains(&root));
        lines
    };
    let logged = lines();
    assert_eq!(logged.len(), 2, "{logged:?}");
    for (line, id) in logged.iter().zip(stay) {
        assert!(
            line.starts_with(&format!("cannot delete dictation {id}: cannot remove")),
            "{line}"
        );
    }
    assert!(logged[0].ends_with(&fault.reason), "{fault}");
    assert!(told(&rig).is_empty(), "its list says it, no notice");
    assert_eq!(listed(), stay.map(String::clone));

    drop(kept);
    assert_eq!(handle.delete_prompts(), Ok(2));
    assert_eq!(lines().len(), 2, "a delete that works logs nothing");
    handle.shutdown();
}

/// The notices so far, each [`DELETE_FAILED`] as an error, with the keys that say what to do.
fn told(rig: &Rig) -> Vec<&'static str> {
    lock(&rig.glances.0)
        .iter()
        .filter_map(|glance| match glance {
            Glance::Notice(notice) => Some(notice),
            _ => None,
        })
        .map(|notice| {
            assert_eq!(notice.tone, Some(Tone::Error));
            assert!(matches!(notice.text, Label::Key { key, .. } if key == DELETE_FAILED));
            match &notice.detail {
                Some(Detail::Text(Label::Key { key, .. })) => *key,
                other => panic!("no translated detail: {other:?}"),
            }
        })
        .collect()
}

#[test]
fn a_discard_that_cannot_delete_lists_the_recording_at_once_and_says_why() {
    toolcrab_core::testing::capture_logs();
    let rig = rig("undeleted-discard");
    let stays = format!("cannot remove {}", rig.root().display());
    let lines = || {
        let mut lines = toolcrab_core::testing::logged();
        lines.retain(|line| line.contains(&stays));
        lines
    };
    let handle = rig.start();
    let id = handle.start_recording().unwrap();
    rig.record(&id, &one(1), one(1).len());
    let kept = keep(&rig, &id);

    let fault = failed_and_logged(handle.discard());
    assert!(fault.reason.starts_with(&stays), "{fault}");
    assert_eq!(lines(), [format!("{DELETE_FAILED}: {fault}")]);
    #[cfg(unix)]
    assert_eq!(fault.cause, Cause::NoPermission);
    assert_eq!(told(&rig), [fault.cause.text()]);
    assert_eq!(handle.snapshot().recording, None);
    let shown = find(&handle, &id);
    assert_eq!(
        (shown.state, shown.waiting, shown.recovered),
        (State::Pending, Some(Waiting::NoModel), true)
    );
    assert_eq!((shown.duration_ms, shown.audio), (6_000, Audio::Kept));

    assert_eq!(handle.discard(), Err(Error::NotRecording), "a second click");
    assert_eq!(told(&rig).len(), 1, "told once");
    rig.clock.advance(1_000);
    let next = handle.start_recording().unwrap();
    assert_eq!(
        handle.snapshot().recording,
        Some(next),
        "nothing in the way"
    );
    handle.discard().unwrap();
    assert_eq!(told(&rig).len(), 1, "that one went");
    assert_eq!(lines().len(), 1, "a discard that works logs nothing");
    handle.shutdown();

    let handle = rig.start();
    assert_eq!(
        handle.snapshot().dictations,
        std::slice::from_ref(&shown),
        "a restart shows the same"
    );
    failed(handle.delete(&id));
    assert_eq!(find(&handle, &id), shown, "still there");
    assert_eq!(told(&rig).len(), 1, "the list says it, no notice");
    drop(kept);
    handle.delete(&id).unwrap();
    assert!(handle.snapshot().dictations.is_empty());
    assert!(!rig.store().session_dir(&id).unwrap().exists());
    handle.shutdown();
}

#[test]
fn a_failed_discard_during_a_live_job_ends_it_and_decodes_the_kept_recording_undelivered() {
    let rig = rig("undeleted-live");
    rig.install();
    let handle = rig.start();
    let id = rig.hold_live_job(&handle);
    let kept = keep(&rig, &id);
    failed_and_logged(handle.discard());
    let shown = find(&handle, &id);
    assert!(shown.recovered, "at once");
    assert!(shown.chunks.is_empty(), "nothing of the ended job");
    let again = wait_state(&handle, &id, State::Transcribing);
    assert!(again.recovered, "still while it is decoded again");
    assert!(again.chunks.is_empty(), "from the start");

    rig.release_decode();
    let done = wait_state(&handle, &id, State::Done);
    assert_eq!(texts(&done), ["w1.", "w2."]);
    assert!(rig.outlet.calls().is_empty(), "neither copied nor pasted");
    assert_eq!(told(&rig).len(), 1);
    drop(kept);
    handle.delete(&id).unwrap();
    assert!(!rig.store().session_dir(&id).unwrap().exists());
    handle.shutdown();
}

#[test]
fn a_failed_delete_of_what_records_or_is_decoded_leaves_neither_state_behind() {
    let rig = rig("undeleted-delete");
    let handle = rig.start();
    let id = handle.start_recording().unwrap();
    rig.record(&id, &one(1), one(1).len());
    let kept = keep(&rig, &id);
    let fault = failed_and_logged(handle.delete(&id));
    assert_eq!(
        told(&rig),
        [fault.cause.text()],
        "it recorded: no row could say it"
    );
    assert_eq!(handle.snapshot().recording, None);
    assert_eq!(find(&handle, &id).state, State::Pending);
    drop(kept);
    handle.delete(&id).unwrap();

    rig.install();
    handle.apply_settings(settings()).unwrap();
    *lock(&rig.engines.hold) = Some(7);
    rig.clock.advance(1_000);
    let busy = rig.dictate(&handle, &one(7));
    wait_for("the decode", || {
        rig.engines.held.load(Ordering::SeqCst) == 1
    });
    let kept = keep(&rig, &busy);
    failed(handle.delete(&busy));
    assert!(find(&handle, &busy).recovered, "at once");
    let again = wait_state(&handle, &busy, State::Transcribing);
    assert!(again.recovered, "still while it is decoded again");
    assert_eq!(told(&rig).len(), 1, "its row says it");
    rig.release_decode();
    assert_eq!(wait_state(&handle, &busy, State::Done).text, "w7.");
    assert!(rig.outlet.calls().is_empty(), "not delivered any more");
    drop(kept);
    handle.shutdown();
}

#[test]
fn a_failed_delete_of_a_finished_dictation_leaves_it_as_it_was() {
    let rig = rig("undeleted-done");
    rig.install();
    let handle = rig.start();
    let id = rig.dictate(&handle, &one(1));
    let done = wait_state(&handle, &id, State::Done);
    let kept = keep(&rig, &id);
    failed(handle.delete(&id));
    assert_eq!(find(&handle, &id), done);
    drop(kept);
    handle.delete(&id).unwrap();
    assert!(handle.snapshot().dictations.is_empty());
    handle.shutdown();
}

#[test]
fn a_failed_delete_during_a_continuation_ends_its_review() {
    let rig = rig("undeleted-continuation");
    rig.install();
    let handle = rig.start_with(DictationSettings {
        after_stop: AfterStop::Review.as_config().into(),
        ..settings()
    });
    let id = rig.dictate(&handle, &one(1));
    wait_state(&handle, &id, State::Done);
    handle.review_continue(&id, None, None).unwrap();
    let kept = keep(&rig, &id);
    failed_and_logged(handle.delete(&id));
    let snapshot = handle.snapshot();
    assert_eq!((snapshot.recording, snapshot.review), (None, None));
    assert_eq!(told(&rig).len(), 1);
    assert_eq!(wait_state(&handle, &id, State::Done).text, "w1.");
    drop(kept);
    handle.shutdown();
}

#[test]
fn a_cancelled_part_that_stays_in_the_audio_is_told_and_the_dictation_is_as_before() {
    toolcrab_core::testing::capture_logs();
    let lines = || {
        let mut lines = toolcrab_core::testing::logged();
        lines.retain(|line| line.contains("the cancelled part stays"));
        lines
    };
    let rig = rig("undeleted-part");
    rig.install();
    let handle = rig.start_with(DictationSettings {
        after_stop: AfterStop::Review.as_config().into(),
        ..settings()
    });
    let id = rig.dictate(&handle, &one(1));
    let before = wait_state(&handle, &id, State::Done);
    handle.review_continue(&id, None, None).unwrap();
    rig.record(&id, &one(2), 2 * one(1).len());
    let audio = rig.store().audio_path(&id).unwrap();
    let writable = fs::metadata(&audio).unwrap().permissions();
    let mut read_only = writable.clone();
    read_only.set_readonly(true);
    fs::set_permissions(&audio, read_only).unwrap();

    let discarded = handle.discard();
    let one_line = lines();
    assert_eq!(one_line.len(), 1, "{one_line:?}");
    let fault = failed_and_logged(discarded);
    assert_eq!(
        one_line,
        [format!("{DELETE_FAILED}: dictation {id}: {fault}")]
    );
    let why = "the cancelled part stays in the audio: ";
    assert!(fault.reason.starts_with(why), "{fault}");
    #[cfg(unix)]
    assert!(fault.reason.ends_with("(os error 13)"), "{fault}");
    assert_eq!(told(&rig), [fault.cause.text()]);
    let snapshot = handle.snapshot();
    assert_eq!(snapshot.recording, None);
    assert_eq!(snapshot.review.map(|r| r.state), Some(ReviewState::Open));
    assert_eq!(find(&handle, &id), before);

    fs::set_permissions(&audio, writable).unwrap();
    handle.review_continue(&id, None, None).unwrap();
    handle.discard().unwrap();
    let samples = wav::sample_count(&audio).unwrap() as usize;
    assert!(
        (one(1).len()..one(1).len() + S / 1000).contains(&samples),
        "the next continuation starts where the dictation ends: {samples}"
    );
    assert_eq!(told(&rig).len(), 1);
    assert_eq!(lines().len(), 1, "a discard that works logs nothing");
    handle.shutdown();
}

/// The lines so far of dictation `id` of `rig` that a save of it failed, each with its cause.
#[cfg(unix)]
fn unsaved(rig: &Rig, id: &str) -> Vec<String> {
    let start = format!("cannot save dictation {id}: ");
    let root = rig.root().display().to_string();
    let mut lines = toolcrab_core::testing::logged();
    lines.retain(|line| line.starts_with(&start) && line.contains(&root));
    for line in &lines {
        assert!(line.contains("(os error 13)"), "{line}");
    }
    lines
}

#[cfg(unix)]
#[test]
fn a_recording_that_can_be_neither_deleted_nor_saved_logs_the_failed_save_once() {
    toolcrab_core::testing::capture_logs();
    let rig = rig("unsaved-waiting");
    let handle = rig.start();
    let id = handle.start_recording().unwrap();
    rig.record(&id, &one(1), one(1).len());
    let kept = keep(&rig, &id);
    failed_and_logged(handle.discard());
    let shown = find(&handle, &id);
    assert_eq!(shown.waiting, Some(Waiting::NoModel));
    assert_eq!(unsaved(&rig, &id).len(), 1, "{:?}", unsaved(&rig, &id));
    handle.shutdown();

    let handle = rig.start();
    assert_eq!(find(&handle, &id), shown);
    assert_eq!(unsaved(&rig, &id).len(), 2, "one more at the next start");
    handle.shutdown();

    drop(kept);
    let handle = rig.start();
    assert_eq!(find(&handle, &id), shown);
    assert_eq!(rig.store().load(&id).unwrap(), Some(shown));
    assert_eq!(unsaved(&rig, &id).len(), 2, "a good save logs none");
    handle.shutdown();
}

#[cfg(unix)]
#[test]
fn a_dictation_decoded_while_it_cannot_be_saved_logs_that_once_until_a_save_works() {
    toolcrab_core::testing::capture_logs();
    let rig = rig("unsaved-decoded");
    rig.install();
    let handle = rig.start();
    *lock(&rig.engines.hold) = Some(7);
    let id = rig.dictate(&handle, &one(7));
    wait_for("the decode", || {
        rig.engines.held.load(Ordering::SeqCst) == 1
    });
    assert!(unsaved(&rig, &id).is_empty());

    let kept = keep(&rig, &id);
    failed(handle.delete(&id));
    rig.release_decode();
    assert_eq!(wait_state(&handle, &id, State::Done).text, "w7.");
    assert_eq!(unsaved(&rig, &id).len(), 1, "{:?}", unsaved(&rig, &id));

    let edit = || handle.edit(&id, "Mine.");
    failed(edit());
    assert_eq!(unsaved(&rig, &id).len(), 1, "its caller logs it");
    drop(kept);
    edit().unwrap();
    fs::remove_file(rig.store().audio_path(&id).unwrap()).unwrap();

    let kept = keep(&rig, &id);
    rig.clock.advance(400 * DAY_MS);
    wait_for("the retention", || {
        find(&handle, &id).audio == Audio::Expired
    });
    assert_eq!(unsaved(&rig, &id).len(), 2, "it was saved in between");
    drop(kept);
    handle.shutdown();
}

#[cfg(unix)]
#[test]
fn a_folder_that_stays_empty_is_a_deleted_recording() {
    let rig = rig("undeleted-empty");
    let handle = rig.start();
    let id = handle.start_recording().unwrap();
    rig.record(&id, &one(1), one(1).len());
    let session = rig.store().session_dir(&id).unwrap();
    let kept = Kept::new(session.parent().unwrap().to_path_buf());
    handle.discard().unwrap();
    assert!(told(&rig).is_empty(), "the recording is gone");
    assert!(handle.snapshot().dictations.is_empty());
    assert_eq!(fs::read_dir(&session).unwrap().count(), 0);
    handle.shutdown();
    let handle = rig.start();
    assert!(
        handle.snapshot().dictations.is_empty(),
        "nor after a restart"
    );
    drop(kept);
    handle.shutdown();
}

#[test]
fn a_recording_that_does_not_start_leaves_nothing_or_is_listed_when_it_stays() {
    let rig = rig("undeleted-start");
    let handle = rig.start();
    let sessions = rig.root().join("sessions");
    *lock(&rig.mic.broken_start) = Some(Box::new(|| {}));
    assert!(matches!(handle.start_recording(), Err(Error::Mic(_))));
    assert!(handle.snapshot().dictations.is_empty());
    assert_eq!(fs::read_dir(&sessions).unwrap().count(), 0);

    let kept: Arc<Mutex<Option<Kept>>> = Arc::default();
    let hook = kept.clone();
    *lock(&rig.mic.broken_start) = Some(Box::new(move || {
        let session = fs::read_dir(&sessions).unwrap().next().unwrap().unwrap();
        *lock(&hook) = Some(Kept::new(session.path()));
    }));
    assert!(matches!(handle.start_recording(), Err(Error::Mic(_))));
    let snapshot = handle.snapshot();
    assert_eq!((snapshot.recording, snapshot.dictations.len()), (None, 1));
    let shown = snapshot.dictations[0].clone();
    assert_eq!((shown.state, shown.recovered), (State::Pending, true));
    assert_eq!(rig.store().left_of(&shown).wav, Wav::Samples(0));
    handle.shutdown();
    let handle = rig.start();
    assert_eq!(handle.snapshot().dictations, std::slice::from_ref(&shown));
    lock(&kept).take();
    handle.delete(&shown.id).unwrap();
    assert!(!rig.store().session_dir(&shown.id).unwrap().exists());
    handle.shutdown();
}
