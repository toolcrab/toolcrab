//! The Text module's `FeatureUi`: it shows nothing beyond its switch on the Modules page.

use std::rc::Rc;

use toolcrab_ui::feature::{FeatureUi, HasUi};

use crate::{ID, TextFeature};

pub struct TextFeatureUi;

impl HasUi for TextFeature {
    fn ui(&self) -> Rc<dyn FeatureUi> {
        Rc::new(TextFeatureUi)
    }
}

impl FeatureUi for TextFeatureUi {
    fn id(&self) -> &'static str {
        ID
    }
}
