use std::sync::atomic::Ordering;

use toolcrab_core::testing::{capture_logs, logged};

use super::*;
use crate::service::launcher::tests::{FakeSystem, FileCall, wait_for};

struct Rig {
    pictures: Pictures,
    system: FakeSystem,
    /// The generation that was there at each call of the callback.
    published: Arc<Mutex<Vec<u64>>>,
}

impl Drop for Rig {
    fn drop(&mut self) {
        self.system.set(|world| world.file_held = None);
    }
}

impl Rig {
    fn new() -> Self {
        let system = FakeSystem::new(&[]);
        let launcher = Arc::new(Launcher::new(Box::new(system.clone())));
        let rig = Self {
            pictures: Pictures::new(launcher),
            system,
            published: Arc::default(),
        };
        let (shared, published) = (Arc::downgrade(&rig.pictures.shared), rig.published.clone());
        rig.pictures.on_change(move || {
            let shared = shared.upgrade().unwrap();
            let latest = lock(&shared.inner).latest.clone();
            lock(&published).extend(latest.map(|picture| picture.generation));
        });
        rig
    }

    fn ask(&self, path: &str) -> u64 {
        self.pictures.ask(Path::new(path), 320.0, 200.0, 2.0)
    }

    #[track_caller]
    fn wait_ended(&self, generation: u64) {
        wait_for("the thread is done with the request", || {
            self.pictures.shared.ended.load(Ordering::SeqCst) == generation
        });
    }

    /// Asks and waits for the answer.
    #[track_caller]
    fn answer(&self, path: &str) -> Arc<Picture> {
        let generation = self.ask(path);
        self.wait_ended(generation);
        let picture = self.pictures.latest().unwrap();
        assert_eq!(
            (picture.generation, &*picture.path),
            (generation, Path::new(path))
        );
        picture
    }

    /// Asks and waits until the system has begun with the picture, which it does not end before
    /// [`Rig::release`].
    #[track_caller]
    fn ask_held(&self, path: &str) -> u64 {
        self.system
            .set(|world| world.file_held = Some(FileCall::Picture));
        let generation = self.ask(path);
        wait_for("the call for the picture", || self.asked() == [path]);
        generation
    }

    fn release(&self) {
        self.system.set(|world| world.file_held = None);
    }

    /// The files whose picture the system was asked for.
    fn asked(&self) -> Vec<String> {
        self.system.get(|world| {
            let calls = world.file_calls.iter();
            let calls = calls.filter(|(call, _)| *call == FileCall::Picture);
            calls
                .map(|(_, path)| path.to_str().unwrap().to_string())
                .collect()
        })
    }

    fn published(&self) -> Vec<u64> {
        lock(&self.published).clone()
    }
}

#[test]
fn a_picture_is_there_when_the_callback_runs() {
    let rig = Rig::new();
    assert!(rig.pictures.latest().is_none());
    let picture = rig.answer("/a/one.png");
    assert_eq!(
        picture.image.as_deref(),
        Ok(&b"/a/one.png 320x200@2"[..]),
        "the size reaches the system"
    );
    assert_eq!(rig.published(), [picture.generation]);
}

#[test]
fn the_newest_request_wins() {
    let rig = Rig::new();
    let first = rig.ask_held("/a/one");
    let second = rig.ask("/a/two");
    let third = rig.ask("/a/three");
    assert!(first < second && second < third);
    rig.release();
    rig.wait_ended(third);
    assert_eq!(rig.asked(), ["/a/one", "/a/three"]);
    assert_eq!(rig.published(), [third]);
    let latest = rig.pictures.latest().unwrap();
    assert_eq!(
        (latest.generation, &*latest.path),
        (third, Path::new("/a/three"))
    );
}

#[test]
fn no_picture_is_asked_for_of_a_file_that_is_in_the_cloud_or_gone() {
    let rig = Rig::new();
    for (told, reason) in [
        (Ok(true), NoPicture::InCloud),
        (Err(io::ErrorKind::NotFound.into()), NoPicture::Gone),
        (
            Err(io::ErrorKind::PermissionDenied.into()),
            NoPicture::Unavailable,
        ),
    ] {
        rig.system.set(|world| world.file_in_cloud = Some(told));
        assert_eq!(rig.answer("/a/one").image, Err(reason));
    }
    assert!(rig.asked().is_empty());
    assert_eq!(rig.published(), [1, 2, 3]);
}

// Elsewhere the error has another meaning.
#[cfg(target_os = "macos")]
#[test]
fn no_picture_is_asked_for_of_a_file_in_a_folder_that_is_in_the_cloud() {
    let rig = Rig::new();
    let told = Err(io::Error::from_raw_os_error(11));
    rig.system.set(|world| world.file_in_cloud = Some(told));
    assert_eq!(rig.answer("/a/one").image, Err(NoPicture::InCloud));
    assert!(rig.asked().is_empty());
}

#[test]
fn a_call_that_fails_is_not_repeated_and_the_next_one_works() {
    let rig = Rig::new();
    rig.system
        .set(|world| world.file_refusal = Some("no renderer"));
    assert_eq!(rig.answer("/a/one").image, Err(NoPicture::Unavailable));
    rig.system.set(|world| world.file_refusal = None);
    assert!(rig.answer("/a/two").image.is_ok());
    assert_eq!(rig.asked(), ["/a/one", "/a/two"]);
}

#[test]
fn a_forgotten_picture_never_shows() {
    let rig = Rig::new();
    let first = rig.ask_held("/a/one");
    rig.ask("/a/waits");
    rig.pictures.forget();
    rig.release();
    rig.wait_ended(first);
    assert!(rig.pictures.latest().is_none());
    assert!(rig.published().is_empty());

    let next = rig.answer("/a/two");
    assert_eq!(rig.asked(), ["/a/one", "/a/two"]);
    let bytes = Arc::downgrade(&next);
    drop(next);
    rig.pictures.forget();
    assert!(rig.pictures.latest().is_none());
    assert!(bytes.upgrade().is_none(), "nothing holds the bytes");
}

#[test]
fn one_thread_asks_the_system_for_one_picture_at_a_time() {
    let rig = Rig::new();
    rig.ask_held("/a/one");
    rig.ask("/a/two");
    rig.pictures.forget();
    let last = rig.ask("/a/three");
    rig.release();
    rig.wait_ended(last);
    rig.answer("/a/four");
    let (most, threads) = rig
        .system
        .get(|world| (world.most_pictures, world.picture_threads.clone()));
    assert_eq!(most, 1);
    assert_eq!(threads.len(), 3);
    assert!(threads.iter().all(|thread| *thread == threads[0]));
    assert_eq!(threads[0].1.as_deref(), Some("toolcrab-launcher-picture"));
}

#[test]
fn a_panic_in_the_callback_ends_no_later_picture() {
    let rig = Rig::new();
    let panics = Mutex::new(true);
    rig.pictures.on_change(move || {
        if std::mem::take(&mut *lock(&panics)) {
            panic!("on purpose");
        }
    });
    rig.ask("/a/one");
    wait_for("the first answer", || rig.pictures.latest().is_some());
    assert!(rig.answer("/a/two").image.is_ok());
}

#[test]
fn the_thread_ends_after_its_owner_and_a_late_picture_is_dropped() {
    let mut rig = Rig::new();
    rig.ask_held("/a/one");
    let shared = Arc::downgrade(&rig.pictures.shared);
    let launcher = rig.pictures.shared.launcher.clone();
    drop(std::mem::replace(
        &mut rig.pictures,
        Pictures::new(launcher),
    ));
    assert!(shared.upgrade().is_some(), "the call is under way");
    rig.release();
    wait_for("the thread ends", || shared.strong_count() == 0);
    assert!(rig.published().is_empty());
}

#[test]
fn no_log_line_holds_a_path_or_the_text_of_the_system() {
    capture_logs();
    let rig = Rig::new();
    rig.system
        .set(|world| world.file_refusal = Some("qzxpicture refused"));
    rig.answer("/a/qzxpicture.png");
    let denied = Err(io::ErrorKind::PermissionDenied.into());
    rig.system.set(|world| world.file_in_cloud = Some(denied));
    rig.answer("/a/qzxpicture.png");

    let lines = logged();
    assert!(lines.contains(&"the system gave no picture of a file".to_string()));
    assert!(lines.iter().any(|line| line.contains("for its picture")));
    assert!(lines.iter().all(|line| !line.contains("qzxpicture")));
}
