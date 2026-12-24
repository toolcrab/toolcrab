//! The picture in the pane of the selected file: when it is asked for, whether the model's answer
//! is the one to show, and its release.

use std::path::PathBuf;
use std::sync::Arc;

use gpui::{App, Context, Image, ImageFormat, RenderImage, Task, Window};

use super::LauncherSection;
use super::logic::{self, PANE_WIDTH, PICTURE_REST, TileKind};
use crate::service::files::preview::{NoPicture, Picture};

#[derive(Default)]
pub(super) struct PanePicture {
    /// The selected file when it may show its picture, as last drawn.
    wanted: Option<PathBuf>,
    /// Runs until `wanted` stayed the same for [`PICTURE_REST`].
    rest: Option<Task<()>>,
    has_rested: bool,
    /// The file and the number of the newest request of this section.
    asked: Option<(PathBuf, u64)>,
    held: Option<Held>,
    /// Whether the user moved the selection since the text or the chip changed or the section
    /// opened.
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
    /// The selected file when its picture is to be shown. Under a blank text that takes a move of
    /// the selection: an opening shows no content of a file by itself.
    fn wanted_picture(&self) -> Option<PathBuf> {
        let is_asked_for = logic::asks_files(self.filter, &self.query) || self.picture.has_moved;
        if !self.has_pane() || !is_asked_for {
            return None;
        }
        let tile = self.tiles.get(self.selected)?;
        match &tile.kind {
            TileKind::File(file) if !file.is_cloud_only && tile.mass().is_none() => {
                Some(file.path.clone())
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
            let is_asked = matches!(&self.picture.asked, Some((path, _)) if *path == wanted);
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
            let generation = model.ask_picture(&wanted, side, side, scale);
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

    /// The answer to the newest request of this section, when that was for the selected file.
    fn picture_answer(&self, cx: &App) -> Option<Arc<Picture>> {
        let (path, generation) = self.picture.asked.as_ref()?;
        let answer = self.model.read(cx).picture()?;
        let is_shown = self.picture.wanted.as_ref() == Some(path)
            && (answer.generation, &answer.path) == (*generation, path);
        is_shown.then_some(answer)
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
        self.picture.asked.clone()
    }

    #[cfg(test)]
    pub(super) fn held_picture(&self) -> Option<(Arc<Image>, Option<Arc<RenderImage>>)> {
        let held = self.picture.held.as_ref()?;
        Some((held.image.clone(), held.decoded.clone()))
    }
}
