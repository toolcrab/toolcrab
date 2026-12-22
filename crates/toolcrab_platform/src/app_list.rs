//! The list of installed apps: one entry (`AppListing`) and the rules every OS's list goes
//! through (`tidy`).

use std::collections::HashSet;

use crate::AppId;

/// One installed app.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppListing {
    pub id: AppId,
    /// The name the OS shows, in the user's language.
    pub name: String,
    /// Other names the app may be found by, such as its file name when `name` is localised.
    /// Never empty texts, repeats or `name` itself (letter case aside).
    pub keywords: Vec<String>,
}

/// `apps` in their order, with trimmed texts, without the ones that have no name, and with one
/// entry per id: the first.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub(crate) fn tidy(apps: Vec<AppListing>) -> Vec<AppListing> {
    let mut ids = HashSet::new();
    apps.into_iter()
        .filter_map(|app| {
            let name = app.name.trim().to_string();
            (!name.is_empty() && ids.insert(app.id.clone())).then(|| AppListing {
                keywords: tidy_keywords(&name, &app.keywords),
                id: app.id,
                name,
            })
        })
        .collect()
}

fn tidy_keywords(name: &str, keywords: &[String]) -> Vec<String> {
    let mut seen = HashSet::from([name.to_lowercase()]);
    keywords
        .iter()
        .map(|keyword| keyword.trim())
        .filter(|keyword| !keyword.is_empty() && seen.insert(keyword.to_lowercase()))
        .map(str::to_string)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::AppIdKind;

    fn app(id: &str, name: &str, keywords: &[&str]) -> AppListing {
        AppListing {
            id: AppId::bundle(id),
            name: name.into(),
            keywords: keywords.iter().map(|text| text.to_string()).collect(),
        }
    }

    #[test]
    fn an_empty_list_stays_empty() {
        assert_eq!(tidy(Vec::new()), Vec::new());
    }

    #[test]
    fn a_clean_list_keeps_its_order_and_its_texts() {
        let apps = vec![
            app("z", "Zed", &[]),
            app("a", "Калькулятор", &["Calculator", "Sums"]),
            app("m", "Mail", &["Post"]),
        ];
        assert_eq!(tidy(apps.clone()), apps, "not sorted, nothing lost");
    }

    #[test]
    fn an_app_without_a_name_is_dropped_wherever_it_stands() {
        let apps = vec![
            app("first", "", &["Keyword"]),
            app("middle", "Mail", &[]),
            app("last", " \t\n", &[]),
        ];
        assert_eq!(tidy(apps), vec![app("middle", "Mail", &[])]);
    }

    #[test]
    fn the_first_of_a_repeated_id_wins_and_the_same_name_may_repeat() {
        let apps = vec![
            app("a", "First", &["one"]),
            app("b", "First", &[]),
            app("a", "Second", &["two"]),
            app("a", "Third", &[]),
        ];
        assert_eq!(
            tidy(apps),
            vec![app("a", "First", &["one"]), app("b", "First", &[])]
        );
    }

    #[test]
    fn a_nameless_entry_does_not_hide_a_later_one_with_the_same_id() {
        let apps = vec![app("a", " ", &[]), app("a", "Mail", &[])];
        assert_eq!(tidy(apps), vec![app("a", "Mail", &[])]);
    }

    #[test]
    fn the_same_value_in_two_id_schemes_is_two_apps() {
        let desktop = AppListing {
            id: AppId::new(AppIdKind::Desktop, "org.example.mail"),
            ..app("", "Mail", &[])
        };
        let apps = vec![app("org.example.mail", "Mail", &[]), desktop];
        assert_eq!(tidy(apps.clone()), apps);
    }

    #[test]
    fn keywords_lose_blanks_repeats_and_the_name_in_any_letter_case() {
        let apps = vec![app(
            "a",
            "  Почта ",
            &["", "  ", " Mail ", "ПОЧТА", "mail", "Post", "Почта", "Mail"],
        )];
        assert_eq!(tidy(apps), vec![app("a", "Почта", &["Mail", "Post"])]);
    }

    #[test]
    fn a_keyword_that_only_contains_the_name_stays() {
        let apps = vec![app("a", "Code", &["Visual Studio Code", "Cod"])];
        assert_eq!(tidy(apps.clone()), apps);
    }
}
