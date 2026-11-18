//! Test helpers shared by the service and feature tests.

use std::sync::{Arc, Mutex};

use anyhow::Result;
use toolcrab_platform::{Pasteboard, PasteboardContent, PasteboardRead, RichText};

/// A pasteboard the test controls. Clones share the same state: (change count, content).
#[derive(Clone)]
pub(crate) struct FakePasteboard(pub(crate) Arc<Mutex<(i64, PasteboardRead)>>);

impl FakePasteboard {
    pub(crate) fn new() -> Self {
        Self(Arc::new(Mutex::new((0, PasteboardRead::Empty))))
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
}

impl Pasteboard for FakePasteboard {
    fn change_count(&self) -> i64 {
        self.0.lock().unwrap().0
    }

    fn read(&self) -> Result<PasteboardRead> {
        Ok(self.0.lock().unwrap().1.clone())
    }

    /// Like a real write: the content is replaced and the change count goes up, and the
    /// written content carries no source app (and formatting only with text).
    fn write(&self, written: &PasteboardContent, rich: &RichText) -> Result<()> {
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
