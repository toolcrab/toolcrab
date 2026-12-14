//! The Text module's `FeatureUi`: its `[text]` settings, given to the text model service, and
//! their settings page.

use std::rc::Rc;

use gpui::{App, Global, SharedString};
use toolcrab_core::setting::SettingSpec;
use toolcrab_text_service::catalog::{TEXT_MODELS, offered};
use toolcrab_text_service::service::TextService;
use toolcrab_ui::feature::{FeatureUi, HasUi};
use toolcrab_ui::settings_page::{Control, Group, PageSpec, Row, Text};
use toolcrab_ui::{Lucide, host, key, model_block};

use crate::{ID, TextFeature, TextSettings};

/// The Text module's UI state: the service its settings go to.
pub struct TextUi(TextService);

impl Global for TextUi {}

fn text_settings(cx: &App) -> TextSettings {
    host::section::<TextSettings>(cx, ID)
}

/// Gives the service the saved `[text]` settings (at start and after every change).
pub fn apply(cx: &mut App) {
    let settings = text_settings(cx);
    if let Some(ui) = cx.try_global::<TextUi>() {
        ui.0.configure(settings.model(), settings.keep());
    }
}

pub struct TextFeatureUi {
    service: TextService,
}

impl HasUi for TextFeature {
    fn ui(&self) -> Rc<dyn FeatureUi> {
        Rc::new(TextFeatureUi {
            service: self.service().clone(),
        })
    }
}

impl FeatureUi for TextFeatureUi {
    fn id(&self) -> &'static str {
        ID
    }

    fn install(&self, cx: &mut App) {
        cx.set_global(TextUi(self.service.clone()));
        apply(cx);
    }

    fn settings(&self) -> Vec<SettingSpec> {
        crate::settings()
    }

    fn settings_page(&self) -> Option<PageSpec> {
        let service = self.service.clone();
        Some(PageSpec {
            id: ID,
            label_key: key!("settings.pages.text"),
            icon: Lucide::TextQuote,
            // Right after Read aloud's (86).
            rank: 87,
            groups: Rc::new(move |_, _| vec![page_group(service.status().memory)]),
        })
    }

    fn live(&self, _key: &str) -> Option<fn(&mut App)> {
        Some(apply)
    }
}

/// The choice among the models offered to a machine with `memory` bytes (`None`: unknown, as
/// while the service is stopped) and how long the model stays in memory.
fn page_group(memory: Option<u64>) -> Group {
    let options = TEXT_MODELS
        .iter()
        .filter(|model| offered(model.kind, memory))
        .map(|model| (SharedString::from(model.kind.id()), model.name.into()))
        .collect();
    let choice = Control::words("text.model", options, |cx| {
        SharedString::from(text_settings(cx).model().id())
    });
    let keep = Control::words("text.keep", model_block::keep_options(), |cx| {
        SharedString::from(text_settings(cx).keep().as_config())
    });
    Group::new()
        .row(
            Row::new(Text::SettingLabel("text.model"), choice)
                .description(Text::Key(key!("settings.dictation.text_model_description"))),
        )
        .row(
            Row::new(Text::SettingLabel("text.keep"), keep).description(Text::Key(key!(
                "settings.dictation.text_model_keep_description"
            ))),
        )
}

#[cfg(test)]
mod tests {
    use toolcrab_core::Settings;
    use toolcrab_llm::ModelKind;
    use toolcrab_text_service::catalog::Keep;
    use toolcrab_ui::testing::{TestSettings, quiet_host};

    use super::*;

    #[gpui::test]
    fn install_gives_the_stored_choice_to_the_service(cx: &mut gpui::TestAppContext) {
        let service = TextService::new(Box::new(|| Err(std::io::Error::other("never started"))));
        let mut settings = Settings::default();
        settings.set_key(ID, "model", ModelKind::Gemma4E2b.id());
        settings.set_key(ID, "keep", Keep::AtOnce.as_config());
        let ui = TextFeature::new(service.clone()).ui();
        cx.update(|cx| {
            cx.set_global(quiet_host());
            cx.set_global(TestSettings(settings));
            ui.install(cx);
        });
        assert_eq!(service.status().chosen, ModelKind::Gemma4E2b);
    }

    #[test]
    fn the_page_group_has_the_choice_and_the_keep() {
        let group = page_group(None);
        let settings: Vec<_> = group.rows.iter().map(Row::setting).collect();
        assert_eq!(settings, [Some("text.model"), Some("text.keep")]);
        let descriptions: Vec<_> = group.rows.iter().map(|row| &row.description).collect();
        assert_eq!(
            descriptions,
            [
                &Some(Text::Key("settings.dictation.text_model_description")),
                &Some(Text::Key("settings.dictation.text_model_keep_description")),
            ]
        );
    }

    #[test]
    fn the_choice_offers_what_the_machine_can_use() {
        const GIB: u64 = 1 << 30;
        let options = |memory| match &page_group(memory).rows[0].control {
            Control::Dropdown { options, .. } => options.len(),
            _ => panic!("the choice is a dropdown"),
        };
        assert_eq!(options(None), 2, "unknown memory: no 12B");
        assert_eq!(options(Some(16 * GIB - 1)), 2);
        assert_eq!(options(Some(16 * GIB)), 3);
    }
}
