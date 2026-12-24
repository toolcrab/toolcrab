//! The picture in the pane of the selected file: when it is asked for, whether the model's answer
//! is the one to show, and its release.

use std::path::PathBuf;
use std::sync::Arc;

use gpui::{App, Context, Image, ImageFormat, RenderImage, Task, Window};

use super::LauncherSection;
use super::logic::{self, PANE_WIDTH, PICTURE_REST, TileKind};
use crate::service::files::preview::{NoPicture, Picture};
use crate::service::files::search::FileRow;

/// A file as it was when it was listed: once it changed, its picture is another one.
#[derive(Clone, PartialEq, Eq)]
struct Version {
    path: PathBuf,
    modified: Option<i64>,
    size: Option<u64>,
}

impl Version {
    fn of(file: &FileRow) -> Self {
        Self {
            path: file.path.clone(),
            modified: file.modified,
            size: file.size,
        }
    }
}

#[derive(Default)]
pub(super) struct PanePicture {
    /// The selected file when it may show its picture, as last drawn.
    wanted: Option<Version>,
    /// Runs until `wanted` stayed the same for [`PICTURE_REST`].
    rest: Option<Task<()>>,
    has_rested: bool,
    /// The file and the number of the newest request of this section.
    asked: Option<(Version, u64)>,
    held: Option<Held>,
    /// Whether the user pressed an arrow key, also one that led nowhere, since the text or the chip
    /// changed, the section opened or another tile got selected by itself.
    pub(super) has_moved: bool,
}

/// The one picture kept for drawing, of the answer to `PanePicture::asked`.
struct Held {
    image: Arc<Image>,
    /// None while it is decoded, and when it cannot be.
    decoded: Option<Arc<RenderImage>>,
}

impl PanePicture {
    /// Frees the picture. Without this gpui keeps it for good, both decoded and in the atlas of the
    /// window that drew it. `window` is the one being updated, if any: `App` does not list it then.
    fn release(&mut self, window: Option<&mut Window>, cx: &mut App) {
        if let Some(held) = self.held.take() {
            if let Some(decoded) = held.decoded {
                cx.drop_image(decoded, window);
            }
            held.image.remove_asset(cx);
        }
    }
}

impl LauncherSection {
    /// The selected file when its picture is to be shown. Under a blank text that takes an arrow
    /// key: an opening shows no content of a file by itself. A package has none: the look for what
    /// is in the cloud sees only its outer folder, and a picture may download the files inside.
    fn wanted_picture(&self) -> Option<Version> {
        let is_asked_for = logic::asks_files(self.filter, &self.query) || self.picture.has_moved;
        if !self.has_pane() || !is_asked_for {
            return None;
        }
        let tile = self.tiles.get(self.selected)?;
        match &tile.kind {
            TileKind::File(file) => {
                let has_none = file.is_cloud_only || file.is_package || tile.mass().is_some();
                (!has_none).then(|| Version::of(file))
            }
            _ => None,
        }
    }

    /// Asks for the picture of the selected file once the selection rests on it, and gives the one
    /// to draw now. Only for a section that is drawn: another one must not ask.
    pub(super) fn follow_picture(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Arc<RenderImage>> {
        let Some(wanted) = self.wanted_picture() else {
            self.end_picture(Some(window), cx);
            return None;
        };
        if self.picture.wanted.as_ref() != Some(&wanted) {
            let is_asked = matches!(&self.picture.asked, Some((asked, _)) if *asked == wanted);
            self.picture.has_rested = false;
            self.picture.rest = (!is_asked).then(|| {
                cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(PICTURE_REST).await;
                    let _ = this.update(cx, |this, cx| {
                        this.picture.has_rested = true;
                        cx.notify();
                    });
                })
            });
            self.picture.wanted = Some(wanted.clone());
        }
        if std::mem::take(&mut self.picture.has_rested) {
            self.picture.release(Some(window), cx);
            let (side, scale) = (f64::from(PANE_WIDTH), f64::from(window.scale_factor()));
            let model = self.model.read(cx);
            let generation = model.ask_picture(&wanted.path, side, side, scale);
            self.picture.asked = Some((wanted, generation));
        }
        let answer = self.picture_answer(cx)?;
        let png = answer.image.as_ref().ok()?;
        let held = self.picture.held.get_or_insert_with(|| Held {
            image: Arc::new(Image::from_bytes(ImageFormat::Png, png.clone())),
            decoded: None,
        });
        if held.decoded.is_none() {
            held.decoded = held.image.clone().use_render_image(window, cx);
        }
        held.decoded.clone()
    }

    /// The answer to the newest request of this section, and the file that was for.
    fn newest_answer(&self, cx: &App) -> Option<(&Version, Arc<Picture>)> {
        let (asked, generation) = self.picture.asked.as_ref()?;
        let answer = self.model.read(cx).picture()?;
        let is_newest = (answer.generation, &answer.path) == (*generation, &asked.path);
        is_newest.then_some((asked, answer))
    }

    /// The answer to the newest request of this section, when that was for the selected file.
    fn picture_answer(&self, cx: &App) -> Option<Arc<Picture>> {
        let (asked, answer) = self.newest_answer(cx)?;
        (self.picture.wanted.as_ref() == Some(asked)).then_some(answer)
    }

    /// Lets go of an answer without a picture, so that the next frame begins the wait for a new
    /// request. A picture stays.
    pub(super) fn forget_no_picture(&mut self, cx: &mut Context<Self>) {
        let answer = self.newest_answer(cx);
        if answer.is_some_and(|(_, answer)| answer.image.is_err()) {
            self.end_picture(None, cx);
            cx.notify();
        }
    }

    /// Whether the selected file turned out to be in the cloud, which its row does not tell.
    pub(super) fn is_picture_in_cloud(&self, cx: &App) -> bool {
        let answer = self.picture_answer(cx);
        answer.is_some_and(|answer| matches!(answer.image, Err(NoPicture::InCloud)))
    }

    /// Lets go of the picture and of the one awaited, here and in the model. The model serves other
    /// sections too, so one that asked for nothing leaves it alone.
    pub(super) fn end_picture(&mut self, window: Option<&mut Window>, cx: &mut App) {
        self.picture.release(window, cx);
        self.picture.wanted = None;
        self.picture.rest = None;
        self.picture.has_rested = false;
        if self.picture.asked.take().is_some() {
            self.model.read(cx).forget_picture();
        }
    }

    /// As [`Self::end_picture`], for a section that is no longer drawn.
    pub(super) fn leave_picture(&mut self, cx: &mut App) {
        self.end_picture(None, cx);
        self.picture.has_moved = false;
    }

    /// The file and the number of the newest request of this section.
    #[cfg(test)]
    pub(super) fn asked_picture(&self) -> Option<(PathBuf, u64)> {
        let (asked, generation) = self.picture.asked.as_ref()?;
        Some((asked.path.clone(), *generation))
    }

    #[cfg(test)]
    pub(super) fn held_picture(&self) -> Option<(Arc<Image>, Option<Arc<RenderImage>>)> {
        let held = self.picture.held.as_ref()?;
        Some((held.image.clone(), held.decoded.clone()))
    }
}
