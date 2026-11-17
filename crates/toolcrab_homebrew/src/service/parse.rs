//! Reading the JSON of `brew info --json=v2 --installed` and `brew outdated --json=v2` into
//! one list of packages. Tolerant: unknown fields are ignored, an entry without a name is
//! skipped, a missing list counts as empty; only output that is not a JSON object fails.

use anyhow::{Result, bail};
use serde_json::Value;

use super::brew::Kind;

/// One installed formula or cask.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct Package {
    /// The short name shown (`wget`, a cask token).
    pub name: String,
    /// The name passed to `brew` (`user/tap/name` for a tap's formula).
    pub full_name: String,
    pub kind: Kind,
    /// The installed version; empty when brew does not say.
    pub installed: String,
    /// The newest version while outdated.
    pub latest: Option<String>,
    pub pinned: bool,
    pub desc: Option<String>,
    /// A formula brew installed only for another one (its newest keg says
    /// `installed_on_request: false`); a cask never is.
    pub dependency: bool,
}

impl Package {
    pub fn outdated(&self) -> bool {
        self.latest.is_some()
    }

    /// Outdated and not pinned: what "Upgrade" may act on.
    pub fn upgradable(&self) -> bool {
        self.outdated() && !self.pinned
    }
}

fn object(json: &str, what: &str) -> Result<serde_json::Map<String, Value>> {
    match serde_json::from_str::<Value>(json) {
        Ok(Value::Object(map)) => Ok(map),
        Ok(_) => bail!("`brew {what}` did not print a JSON object"),
        Err(error) => bail!("`brew {what}` printed no valid JSON: {error}"),
    }
}

fn list<'a>(map: &'a serde_json::Map<String, Value>, key: &str) -> &'a [Value] {
    map.get(key)
        .and_then(Value::as_array)
        .map_or(&[], Vec::as_slice)
}

fn text(value: &Value, key: &str) -> Option<String> {
    value
        .get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(str::to_string)
}

fn flag(value: &Value, key: &str) -> bool {
    value.get(key).and_then(Value::as_bool).unwrap_or(false)
}

/// The last entry of an `installed` list that names a version: the newest keg.
fn newest_keg(items: &[Value]) -> Option<&Value> {
    items
        .iter()
        .rev()
        .find(|item| item.is_string() || text(item, "version").is_some())
}

/// The last of a list of versions, or a single version string.
fn last_version(value: Option<&Value>) -> Option<String> {
    match value? {
        Value::String(text) => Some(text.clone()),
        Value::Array(items) => match newest_keg(items)? {
            Value::String(text) => Some(text.clone()),
            other => text(other, "version"),
        },
        _ => None,
    }
    .filter(|text| !text.is_empty())
}

/// Whether the newest keg says it was not installed on request; anything else is top-level.
fn installed_as_dependency(value: Option<&Value>) -> bool {
    value
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .and_then(newest_keg)
        .and_then(|keg| keg.get("installed_on_request"))
        .and_then(Value::as_bool)
        == Some(false)
}

/// The installed packages from `brew info --json=v2 --installed`, none of them outdated yet.
pub fn installed(json: &str) -> Result<Vec<Package>> {
    let map = object(json, "info")?;
    let formulae = list(&map, "formulae").iter().filter_map(|entry| {
        let name = text(entry, "name")?;
        Some(Package {
            full_name: text(entry, "full_name").unwrap_or_else(|| name.clone()),
            name,
            kind: Kind::Formula,
            installed: last_version(entry.get("installed"))
                .or_else(|| text(entry, "linked_keg"))
                .unwrap_or_default(),
            latest: None,
            pinned: flag(entry, "pinned"),
            desc: text(entry, "desc"),
            dependency: installed_as_dependency(entry.get("installed")),
        })
    });
    let casks = list(&map, "casks").iter().filter_map(|entry| {
        let name = text(entry, "token")?;
        Some(Package {
            full_name: text(entry, "full_token").unwrap_or_else(|| name.clone()),
            name,
            kind: Kind::Cask,
            installed: last_version(entry.get("installed")).unwrap_or_default(),
            latest: None,
            pinned: flag(entry, "pinned"),
            desc: text(entry, "desc"),
            dependency: false,
        })
    });
    Ok(formulae.chain(casks).collect())
}

/// The outdated packages from `brew outdated --json=v2`, with the newest version.
pub fn outdated(json: &str) -> Result<Vec<Package>> {
    let map = object(json, "outdated")?;
    let read = |kind: Kind| {
        move |entry: &Value| {
            let full_name = text(entry, "name")?;
            Some(Package {
                name: full_name
                    .rsplit('/')
                    .next()
                    .unwrap_or(&full_name)
                    .to_string(),
                full_name,
                kind,
                installed: last_version(entry.get("installed_versions")).unwrap_or_default(),
                latest: Some(text(entry, "current_version").unwrap_or_else(|| "newer".into())),
                pinned: flag(entry, "pinned"),
                desc: None,
                dependency: false,
            })
        }
    };
    let formulae = list(&map, "formulae")
        .iter()
        .filter_map(read(Kind::Formula));
    let casks = list(&map, "casks").iter().filter_map(read(Kind::Cask));
    Ok(formulae.chain(casks).collect())
}

/// `installed` with the outdated ones marked (each keeps its `dependency`); an outdated
/// package missing from `installed` is added as top-level.
pub fn merge(mut installed: Vec<Package>, outdated: Vec<Package>) -> Vec<Package> {
    for old in outdated {
        let same = |package: &&mut Package| {
            package.kind == old.kind
                && (package.full_name == old.full_name || package.name == old.full_name)
        };
        match installed.iter_mut().find(same) {
            Some(package) => {
                if !old.installed.is_empty() {
                    package.installed = old.installed;
                }
                package.latest = old.latest;
                package.pinned |= old.pinned;
            }
            None => installed.push(old),
        }
    }
    installed
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// `brew info --json=v2 --installed`, trimmed, with invented packages.
    pub(crate) const INFO: &str = r#"{
      "formulae": [
        { "name": "fetcher", "full_name": "fetcher", "tap": "homebrew/core",
          "desc": "Fetches files over the network", "versions": { "stable": "2.0" },
          "installed": [ { "version": "1.9", "built_as_bottle": true,
                           "installed_on_request": true, "installed_as_dependency": false } ],
          "linked_keg": "1.9", "pinned": false, "outdated": true },
        { "name": "lang@3", "full_name": "lang@3", "desc": "A language",
          "installed": [ { "version": "3.1", "installed_on_request": true },
                         { "version": "3.2", "installed_on_request": false,
                           "installed_as_dependency": true } ],
          "pinned": true, "outdated": true },
        { "name": "tool", "full_name": "some-user/some-tap/tool",
          "installed": [ { "version": "0.4" } ], "pinned": false },
        { "full_name": "nameless" }
      ],
      "casks": [
        { "token": "viewer-app", "full_token": "viewer-app", "name": ["Viewer"],
          "desc": "Shows pictures", "version": "5.0", "installed": "4.2", "outdated": true,
          "pinned": false },
        { "token": "quiet-app", "installed": "1.0", "desc": "" }
      ]
    }"#;

    /// `brew outdated --json=v2`, trimmed, for `INFO`.
    pub(crate) const OUTDATED: &str = r#"{
      "formulae": [
        { "name": "fetcher", "installed_versions": ["1.9"], "current_version": "2.0",
          "pinned": false, "pinned_version": null },
        { "name": "lang@3", "installed_versions": ["3.2"], "current_version": "3.3",
          "pinned": true, "pinned_version": "3.2" },
        { "installed_versions": ["9"] }
      ],
      "casks": [
        { "name": "viewer-app", "installed_versions": ["4.2"], "current_version": "5.0",
          "pinned": false }
      ]
    }"#;

    fn find<'a>(packages: &'a [Package], name: &str) -> &'a Package {
        packages
            .iter()
            .find(|package| package.name == name)
            .unwrap()
    }

    #[test]
    fn formulae_and_casks_are_read_with_versions_pins_and_descriptions() {
        let packages = installed(INFO).unwrap();
        assert_eq!(packages.len(), 5, "the nameless entry is skipped");
        let fetcher = find(&packages, "fetcher");
        assert_eq!(
            (fetcher.kind, fetcher.installed.as_str(), fetcher.pinned),
            (Kind::Formula, "1.9", false)
        );
        assert_eq!(
            fetcher.desc.as_deref(),
            Some("Fetches files over the network")
        );
        assert_eq!(fetcher.latest, None, "info alone marks nothing outdated");
        let lang = find(&packages, "lang@3");
        assert_eq!(
            (lang.installed.as_str(), lang.pinned),
            ("3.2", true),
            "the newest keg"
        );
        let tool = find(&packages, "tool");
        assert_eq!(tool.full_name, "some-user/some-tap/tool");
        assert_eq!(tool.desc, None, "no description");
        let viewer = find(&packages, "viewer-app");
        assert_eq!(
            (viewer.kind, viewer.installed.as_str()),
            (Kind::Cask, "4.2")
        );
        let quiet = find(&packages, "quiet-app");
        assert_eq!(
            (quiet.full_name.as_str(), quiet.desc.as_ref()),
            ("quiet-app", None),
            "missing full token, empty description"
        );
    }

    #[test]
    fn the_outdated_list_marks_the_installed_packages() {
        let merged = merge(installed(INFO).unwrap(), outdated(OUTDATED).unwrap());
        assert_eq!(merged.len(), 5);
        let fetcher = find(&merged, "fetcher");
        assert_eq!(fetcher.latest.as_deref(), Some("2.0"));
        assert!(fetcher.upgradable());
        let lang = find(&merged, "lang@3");
        assert!(
            lang.outdated() && !lang.upgradable(),
            "pinned: outdated, not upgradable"
        );
        assert!(find(&merged, "viewer-app").upgradable());
        assert!(!find(&merged, "tool").outdated());
        assert!(!find(&merged, "quiet-app").outdated());
    }

    #[test]
    fn nothing_outdated_and_empty_lists_are_fine() {
        let none = outdated(r#"{"formulae": [], "casks": []}"#).unwrap();
        assert!(none.is_empty());
        let merged = merge(installed(INFO).unwrap(), none);
        assert!(merged.iter().all(|package| !package.outdated()));
        assert!(installed("{}").unwrap().is_empty(), "no lists at all");
        assert!(
            installed(r#"{"formulae": null, "casks": 3}"#)
                .unwrap()
                .is_empty()
        );
        assert!(merge(Vec::new(), Vec::new()).is_empty());
    }

    #[test]
    fn a_tap_formula_is_matched_by_its_full_name_and_a_stranger_is_added() {
        let json = r#"{"formulae": [
            {"name": "some-user/some-tap/tool", "installed_versions": ["0.4"], "current_version": "0.5"},
            {"name": "orphan", "installed_versions": "1", "current_version": "2"}
        ]}"#;
        let merged = merge(installed(INFO).unwrap(), outdated(json).unwrap());
        assert_eq!(find(&merged, "tool").latest.as_deref(), Some("0.5"));
        let orphan = find(&merged, "orphan");
        assert_eq!(
            (orphan.installed.as_str(), orphan.latest.as_deref()),
            ("1", Some("2")),
            "a single version string is read too"
        );
        assert_eq!(merged.len(), 6);
    }

    #[test]
    fn a_cask_and_a_formula_of_the_same_name_stay_apart() {
        let info = r#"{"formulae": [{"name": "twin", "installed": [{"version": "1"}]}],
                       "casks": [{"token": "twin", "installed": "7"}]}"#;
        let old =
            r#"{"casks": [{"name": "twin", "installed_versions": ["7"], "current_version": "8"}]}"#;
        let merged = merge(installed(info).unwrap(), outdated(old).unwrap());
        let formula = merged.iter().find(|p| p.kind == Kind::Formula).unwrap();
        let cask = merged.iter().find(|p| p.kind == Kind::Cask).unwrap();
        assert!(!formula.outdated());
        assert_eq!(cask.latest.as_deref(), Some("8"));
    }

    #[test]
    fn missing_optional_fields_take_plain_defaults() {
        let packages = outdated(r#"{"formulae": [{"name": "bare"}]}"#).unwrap();
        assert_eq!(
            packages[0],
            Package {
                name: "bare".into(),
                full_name: "bare".into(),
                kind: Kind::Formula,
                installed: String::new(),
                latest: Some("newer".into()),
                pinned: false,
                desc: None,
                dependency: false,
            }
        );
        let info = installed(r#"{"formulae": [{"name": "bare", "linked_keg": "2.1"}]}"#).unwrap();
        assert_eq!(info[0].installed, "2.1", "the linked keg when no list");
    }

    fn dependency_of(installed_list: &str) -> bool {
        let json = format!(r#"{{"formulae": [{{"name": "f", "installed": {installed_list}}}]}}"#);
        installed(&json).unwrap()[0].dependency
    }

    #[test]
    fn only_a_newest_keg_not_installed_on_request_is_a_dependency() {
        assert!(dependency_of(
            r#"[{"version": "1", "installed_on_request": false}]"#
        ));
        assert!(!dependency_of(
            r#"[{"version": "1", "installed_on_request": true, "installed_as_dependency": true}]"#
        ));
        assert!(
            !dependency_of(r#"[{"version": "1"}]"#),
            "missing: top-level"
        );
        for odd in ["\"false\"", "0", "null", "[]"] {
            let list = format!(r#"[{{"version": "1", "installed_on_request": {odd}}}]"#);
            assert!(!dependency_of(&list), "not a bool: {odd}");
        }
        assert!(!dependency_of("[]"), "no keg");
        assert!(!dependency_of(r#""1.0""#), "a version string, no entries");
        assert!(
            !dependency_of(r#"["1.0"]"#),
            "a bare version keg says nothing"
        );
    }

    #[test]
    fn with_several_kegs_the_one_the_version_comes_from_decides() {
        let packages = installed(INFO).unwrap();
        let lang = find(&packages, "lang@3");
        assert_eq!((lang.installed.as_str(), lang.dependency), ("3.2", true));
        assert!(!find(&packages, "fetcher").dependency, "on request");
        assert!(!find(&packages, "tool").dependency, "not said");
        assert!(!dependency_of(
            r#"[{"version": "1", "installed_on_request": false},
                {"version": "2", "installed_on_request": true}]"#
        ));
        assert!(
            dependency_of(
                r#"[{"version": "1", "installed_on_request": false},
                    {"version": "", "installed_on_request": true}]"#
            ),
            "a keg without a version is skipped like for the version"
        );
    }

    #[test]
    fn casks_are_always_top_level() {
        let info = r#"{"casks": [{"token": "app", "installed": "1",
                                  "installed_on_request": false},
                                 {"token": "other", "installed": [{"version": "2",
                                  "installed_on_request": false}]}]}"#;
        assert!(installed(info).unwrap().iter().all(|p| !p.dependency));
    }

    #[test]
    fn merging_keeps_the_dependency_flag_and_an_added_stranger_is_top_level() {
        let merged = merge(installed(INFO).unwrap(), outdated(OUTDATED).unwrap());
        let lang = find(&merged, "lang@3");
        assert!(
            lang.dependency && lang.latest.is_some(),
            "kept after the merge"
        );
        assert!(!find(&merged, "fetcher").dependency);
        let stranger = r#"{"formulae": [{"name": "orphan", "current_version": "2"}]}"#;
        let merged = merge(installed(INFO).unwrap(), outdated(stranger).unwrap());
        assert!(!find(&merged, "orphan").dependency);
    }

    #[test]
    fn output_that_is_not_a_json_object_fails() {
        for bad in [
            "",
            "Error: something",
            "{\"formulae\": [",
            "[]",
            "\"text\"",
            "null",
        ] {
            assert!(installed(bad).is_err(), "{bad:?}");
            assert!(outdated(bad).is_err(), "{bad:?}");
        }
        let message = format!("{:#}", outdated("nope").unwrap_err());
        assert!(message.contains("brew outdated"), "{message}");
    }
}
