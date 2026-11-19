//! Test helpers shared by the service and feature tests.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::Result;
use toolcrab_platform::{Pasteboard, PasteboardContent, PasteboardRead, RichText};

/// A pasteboard the test controls. Clones share the same state: (change count, content), and
/// the log of reads and writes.
#[derive(Clone)]
pub(crate) struct FakePasteboard(
    pub(crate) Arc<Mutex<(i64, PasteboardRead)>>,
    Arc<Mutex<Log>>,
);

#[derive(Default)]
struct Log {
    /// The change count at the latest read.
    read_at: Option<i64>,
    /// Every write: its content and whether it was marked concealed.
    writes: Vec<(PasteboardContent, bool)>,
}

impl FakePasteboard {
    pub(crate) fn new() -> Self {
        Self(
            Arc::new(Mutex::new((0, PasteboardRead::Empty))),
            Arc::default(),
        )
    }

    /// Simulates a copy: bumps the change count and sets the content.
    pub(crate) fn copy(&self, read: PasteboardRead) {
        let mut state = self.0.lock().unwrap();
        state.0 += 1;
        state.1 = read;
    }

    pub(crate) fn copy_text(&self, text: &str) {
        self.copy(content(PasteboardContent::Text(text.into())));
    }

    /// What the pasteboard holds now.
    pub(crate) fn current(&self) -> PasteboardRead {
        self.0.lock().unwrap().1.clone()
    }

    pub(crate) fn set_count(&self, count: i64) {
        self.0.lock().unwrap().0 = count;
    }

    /// Waits (2 s at most) until the current copy has been read; false when it was not.
    pub(crate) fn wait_read(&self) -> bool {
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            let count = self.0.lock().unwrap().0;
            if self.1.lock().unwrap().read_at == Some(count) {
                return true;
            }
            if Instant::now() > deadline {
                return false;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    /// Every write so far: its content and whether it was marked concealed.
    pub(crate) fn writes(&self) -> Vec<(PasteboardContent, bool)> {
        self.1.lock().unwrap().writes.clone()
    }
}

impl Pasteboard for FakePasteboard {
    fn change_count(&self) -> i64 {
        self.0.lock().unwrap().0
    }

    fn read(&self) -> Result<PasteboardRead> {
        let state = self.0.lock().unwrap();
        self.1.lock().unwrap().read_at = Some(state.0);
        Ok(state.1.clone())
    }

    /// Like a real write: the content is replaced and the change count goes up, and the
    /// written content carries no source app (and formatting only with text). A concealed
    /// write reads back as `Concealed`, as the real pasteboard's does.
    fn write(&self, written: &PasteboardContent, rich: &RichText, concealed: bool) -> Result<()> {
        self.1
            .lock()
            .unwrap()
            .writes
            .push((written.clone(), concealed));
        if concealed {
            self.copy(PasteboardRead::Concealed);
            return Ok(());
        }
        let rich = match written {
            PasteboardContent::Text(_) => rich.clone(),
            _ => RichText::default(),
        };
        self.copy(PasteboardRead::Content {
            content: written.clone(),
            source_app: None,
            rich,
        });
        Ok(())
    }
}

/// Text copied in the app `app`.
pub(crate) fn text_from(text: &str, app: &str) -> PasteboardRead {
    PasteboardRead::Content {
        content: PasteboardContent::Text(text.into()),
        source_app: Some(app.into()),
        rich: Default::default(),
    }
}

/// Content without a source app.
pub(crate) fn content(content: PasteboardContent) -> PasteboardRead {
    PasteboardRead::Content {
        content,
        source_app: None,
        rich: Default::default(),
    }
}
