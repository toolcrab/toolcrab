//! The clipboard's commands. `list` and `get` read a snapshot of the history; `copy` writes
//! the pasteboard; `pin`, `unpin`, `delete` and `clear` change the history and save it;
//! `apps` and `app_rule` read and change the per-app rules (the app saves them). They
//! run on the main thread; the only disk work is the small history save and, for `copy`,
//! reading an image's PNG or a text's formatting files (each at most 1 MiB).

use std::path::PathBuf;

use anyhow::{Context, Result, bail};
use serde_json::{Value, json};
use toolcrab_core::{Command, CommandSpec};
use toolcrab_platform::{Pasteboard, PasteboardContent, RichText};

use crate::service::{AppRule, AppRules, ClipboardService, Entry, EntryKind, matches};

pub const LIST: &str = "clipboard.list";
pub const GET: &str = "clipboard.get";
pub const COPY: &str = "clipboard.copy";
pub const PIN: &str = "clipboard.pin";
pub const UNPIN: &str = "clipboard.unpin";
pub const DELETE: &str = "clipboard.delete";
pub const CLEAR: &str = "clipboard.clear";
pub const APPS: &str = "clipboard.apps";
pub const APP_RULE: &str = "clipboard.app_rule";

/// The `rule` word of `app_rule` that removes an app's rule.
const SAVE: &str = "save";

/// Characters of text shown in a `list` preview.
pub(crate) const PREVIEW_CHARS: usize = 200;

/// Params of a command that takes one entry by index or id.
fn entry_params() -> Value {
    json!({
        "type": "object",
        "properties": {
            "entry": {
                "type": "string",
                "description": "Index shown by `list` (1 = first) or entry id.",
            },
        },
        "required": ["entry"],
        "x-positional": ["entry"],
    })
}

fn entry_spec(name: &str, description: &str) -> CommandSpec {
    CommandSpec {
        name: name.into(),
        description: description.into(),
        params: entry_params(),
    }
}

pub fn specs() -> Vec<CommandSpec> {
    vec![
        CommandSpec {
            name: LIST.into(),
            description: "List clipboard history entries: pinned first, then newest first.".into(),
            params: json!({
                "type": "object",
                "properties": {
                    "type": {
                        "type": "string",
                        "enum": ["text", "link", "image", "files"],
                        "description": "Only entries of this type.",
                    },
                    "query": {
                        "type": "string",
                        "description": "Only entries containing every word (case-insensitive).",
                    },
                    "limit": {
                        "type": "integer",
                        "minimum": 1,
                        "maximum": 1000,
                        "description": "At most this many entries.",
                    },
                },
            }),
        },
        entry_spec(
            GET,
            "Get one entry's content: text, image file path or file paths.",
        ),
        CommandSpec {
            name: COPY.into(),
            description: "Put an entry back on the clipboard, with its formatting (with --plain: \
                          the plain text only). Never pastes."
                .into(),
            params: {
                let mut params = entry_params();
                params["properties"]["plain"] = json!({
                    "type": "boolean",
                    "description": "Only the plain text, without the formatting it was copied with.",
                });
                params
            },
        },
        entry_spec(
            PIN,
            "Pin an entry: it stays on top and is never dropped by the limit.",
        ),
        entry_spec(UNPIN, "Unpin an entry."),
        entry_spec(DELETE, "Delete an entry from the history."),
        CommandSpec {
            name: CLEAR.into(),
            description: "Delete every unpinned entry (with --all: pinned ones too).".into(),
            params: json!({
                "type": "object",
                "properties": {
                    "all": { "type": "boolean", "description": "Also delete pinned entries." },
                },
            }),
        },
        CommandSpec {
            name: APPS.into(),
            description: "List the apps whose copies are never saved.".into(),
            params: json!({ "type": "object", "properties": {} }),
        },
        CommandSpec {
            name: APP_RULE.into(),
            description: "Never save copies made in an app (never), or save them again (save)."
                .into(),
            params: json!({
                "type": "object",
                "properties": {
                    "app": {
                        "type": "string",
                        "description": "The app's bundle id, e.g. com.apple.Notes.",
                    },
                    "rule": {
                        "type": "string",
                        "enum": [AppRule::Never.as_config(), SAVE],
                        "description": "never: skip its copies; save: save them as usual.",
                    },
                },
                "required": ["app", "rule"],
                "x-positional": ["app", "rule"],
            }),
        },
    ]
}

/// Runs a validated clipboard command on the running service. `pasteboard` is written by
/// `copy`.
pub fn handle(
    service: &ClipboardService,
    pasteboard: &dyn Pasteboard,
    command: &Command,
) -> Result<Value> {
    let entries = service.entries();
    let image_path = |file: &str| service.image_path(file);
    let wanted = command.args["entry"].as_str().unwrap_or_default();
    match command.name.as_str() {
        LIST | GET => read(&entries, &image_path, command),
        COPY => {
            let entry = find(&entries, wanted)?;
            let plain = command.args["plain"].as_bool().unwrap_or(false);
            let rich = written_rich(plain, || service.rich_text(entry));
            pasteboard.write(&content_of(entry, &image_path)?, &rich)?;
            Ok(json!({ "id": entry.id, "type": type_name(&entry.kind) }))
        }
        PIN | UNPIN => {
            let id = find(&entries, wanted)?.id.clone();
            let pinned = command.name == PIN;
            if !service.set_pinned(&id, pinned)? {
                bail!("no entry with id `{id}`");
            }
            Ok(json!({ "id": id, "pinned": pinned }))
        }
        DELETE => {
            let id = find(&entries, wanted)?.id.clone();
            if !service.delete(&id)? {
                bail!("no entry with id `{id}`");
            }
            Ok(json!({ "id": id, "deleted": true }))
        }
        CLEAR => {
            let all = command.args["all"].as_bool().unwrap_or(false);
            Ok(json!({ "removed": service.clear(all)? }))
        }
        APPS => Ok(apps(&service.app_rules())),
        APP_RULE => {
            let (app, rule) = app_rule(&command.args)?;
            service.set_app_rule(&app, rule);
            Ok(json!({ "app": app, "rule": rule.map_or(SAVE, AppRule::as_config) }))
        }
        other => bail!("unknown command `{other}`"),
    }
}

/// `apps`: one `{ app, rule }` per rule, by bundle id.
fn apps(rules: &AppRules) -> Value {
    rules
        .iter()
        .map(|(app, rule)| json!({ "app": app, "rule": rule.as_config() }))
        .collect()
}

/// The app (trimmed, not empty) and rule (`None` for `save`) of validated `app_rule` args.
fn app_rule(args: &Value) -> Result<(String, Option<AppRule>)> {
    let app = args["app"].as_str().unwrap_or_default().trim();
    if app.is_empty() {
        bail!("`app` must be a bundle id, e.g. com.apple.Notes");
    }
    let rule = match args["rule"].as_str().unwrap_or_default() {
        SAVE => None,
        word => Some(AppRule::parse(word).with_context(|| format!("unknown rule `{word}`"))?),
    };
    Ok((app.to_string(), rule))
}

/// `list` and `get` over a snapshot (pure). `image_path` maps an image file name to its path.
fn read(
    entries: &[Entry],
    image_path: &dyn Fn(&str) -> PathBuf,
    command: &Command,
) -> Result<Value> {
    match command.name.as_str() {
        LIST => Ok(list(
            entries,
            command.args["type"].as_str(),
            command.args["query"].as_str().unwrap_or_default(),
            command.args["limit"].as_i64(),
        )),
        GET => get(
            entries,
            image_path,
            command.args["entry"].as_str().unwrap_or_default(),
        ),
        other => bail!("unknown command `{other}`"),
    }
}

/// What to put on the pasteboard for an entry. An image is read from its PNG file.
/// The formatting a `copy` writes next to the text: none for a plain copy, else the stored.
fn written_rich(plain: bool, stored: impl FnOnce() -> RichText) -> RichText {
    if plain { RichText::default() } else { stored() }
}

fn content_of(entry: &Entry, image_path: &dyn Fn(&str) -> PathBuf) -> Result<PasteboardContent> {
    Ok(match &entry.kind {
        EntryKind::Text { text } | EntryKind::Link { url: text } => {
            PasteboardContent::Text(text.clone())
        }
        EntryKind::Image { file, .. } => {
            let path = image_path(file);
            let png =
                std::fs::read(&path).with_context(|| format!("cannot read {}", path.display()))?;
            PasteboardContent::Image(png)
        }
        EntryKind::Files { paths } => PasteboardContent::Files(paths.clone()),
    })
}

/// `index` is the 1-based position in the whole history, so it stays valid for `get` after a
/// filtered list.
fn list(entries: &[Entry], kind: Option<&str>, query: &str, limit: Option<i64>) -> Value {
    let limit = limit.map_or(usize::MAX, |limit| limit.max(0) as usize);
    let items: Vec<Value> = entries
        .iter()
        .enumerate()
        .filter(|(_, entry)| kind.is_none_or(|kind| type_name(&entry.kind) == kind))
        .filter(|(_, entry)| matches(entry, query))
        .take(limit)
        .map(|(position, entry)| {
            json!({
                "index": position + 1,
                "id": entry.id,
                "type": type_name(&entry.kind),
                "created_at": entry.created_at,
                "pinned": entry.pinned,
                "source_app": entry.source_app,
                "preview": preview(&entry.kind),
            })
        })
        .collect();
    Value::Array(items)
}

fn get(entries: &[Entry], image_path: &dyn Fn(&str) -> PathBuf, wanted: &str) -> Result<Value> {
    let entry = find(entries, wanted)?;
    Ok(match &entry.kind {
        EntryKind::Text { text } => json!({ "type": "text", "text": text }),
        EntryKind::Link { url } => json!({ "type": "link", "text": url }),
        EntryKind::Image {
            file,
            width,
            height,
            ..
        } => json!({
            "type": "image",
            "path": image_path(file),
            "width": width,
            "height": height,
        }),
        EntryKind::Files { paths } => json!({ "type": "files", "paths": paths }),
    })
}

/// An entry by 1-based index (all digits) or by id (anything else).
pub(crate) fn find<'a>(entries: &'a [Entry], wanted: &str) -> Result<&'a Entry> {
    if !wanted.is_empty() && wanted.chars().all(|c| c.is_ascii_digit()) {
        let count = entries.len();
        return match wanted.parse::<usize>() {
            Ok(0) => bail!("entry indexes start at 1"),
            Ok(index) if index <= count => Ok(&entries[index - 1]),
            _ => bail!("no entry {wanted}: the history has {count} entries"),
        };
    }
    entries
        .iter()
        .find(|entry| entry.id == wanted)
        .ok_or_else(|| anyhow::anyhow!("no entry with id `{wanted}`"))
}

pub(crate) fn type_name(kind: &EntryKind) -> &'static str {
    match kind {
        EntryKind::Text { .. } => "text",
        EntryKind::Link { .. } => "link",
        EntryKind::Image { .. } => "image",
        EntryKind::Files { .. } => "files",
    }
}

/// One line: up to 200 characters of text (with `…` when cut), `WxH image`, or file names.
pub(crate) fn preview(kind: &EntryKind) -> String {
    match kind {
        EntryKind::Text { text } | EntryKind::Link { url: text } => {
            let mut line: String = text
                .trim()
                .chars()
                .take(PREVIEW_CHARS)
                .map(|c| if c.is_whitespace() { ' ' } else { c })
                .collect();
            if text.trim().chars().nth(PREVIEW_CHARS).is_some() {
                line.push('…');
            }
            line
        }
        EntryKind::Image {
            width: Some(width),
            height: Some(height),
            ..
        } => format!("{width}x{height} image"),
        EntryKind::Image { .. } => "image".to_string(),
        EntryKind::Files { paths } => paths
            .iter()
            .map(|path| {
                path.file_name()
                    .unwrap_or(path.as_os_str())
                    .to_string_lossy()
                    .into_owned()
            })
            .collect::<Vec<_>>()
            .join(", "),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(id: &str, kind: EntryKind) -> Entry {
        Entry {
            id: id.into(),
            kind,
            created_at: 1_700_000_000,
            pinned: false,
            source_app: None,
            rich: None,
        }
    }

    fn text(id: &str, text: &str) -> Entry {
        entry(id, EntryKind::Text { text: text.into() })
    }

    fn image(id: &str, size: Option<(u32, u32)>) -> Entry {
        entry(
            id,
            EntryKind::Image {
                file: format!("{id}.png"),
                sha256: "h".into(),
                width: size.map(|s| s.0),
                height: size.map(|s| s.1),
            },
        )
    }

    fn files(id: &str, paths: &[&str]) -> Entry {
        entry(
            id,
            EntryKind::Files {
                paths: paths.iter().map(PathBuf::from).collect(),
            },
        )
    }

    /// text, link, image, files, text — newest first.
    fn sample() -> Vec<Entry> {
        let mut pinned = text("t1", "first text");
        pinned.pinned = true;
        pinned.source_app = Some("com.apple.Notes".into());
        vec![
            pinned,
            entry(
                "l1",
                EntryKind::Link {
                    url: "https://example.com".into(),
                },
            ),
            image("i1", Some((640, 480))),
            files("f1", &["/a/one.txt", "/b/two.pdf"]),
            text("t2", "second text"),
        ]
    }

    fn run(entries: &[Entry], name: &str, args: Value) -> Result<Value> {
        read(
            entries,
            &|file| PathBuf::from("/data/images").join(file),
            &Command::new(name, args),
        )
    }

    fn indexes(result: &Value) -> Vec<(u64, String)> {
        result
            .as_array()
            .unwrap()
            .iter()
            .map(|item| {
                (
                    item["index"].as_u64().unwrap(),
                    item["id"].as_str().unwrap().to_string(),
                )
            })
            .collect()
    }

    #[test]
    fn list_returns_every_field_for_each_entry() {
        let result = run(&sample(), LIST, json!({})).unwrap();
        assert_eq!(
            result[0],
            json!({
                "index": 1, "id": "t1", "type": "text", "created_at": 1_700_000_000,
                "pinned": true, "source_app": "com.apple.Notes", "preview": "first text",
            })
        );
        let types: Vec<&str> = result
            .as_array()
            .unwrap()
            .iter()
            .map(|i| i["type"].as_str().unwrap())
            .collect();
        assert_eq!(types, ["text", "link", "image", "files", "text"]);
        let previews: Vec<&str> = result
            .as_array()
            .unwrap()
            .iter()
            .map(|i| i["preview"].as_str().unwrap())
            .collect();
        assert_eq!(
            previews,
            [
                "first text",
                "https://example.com",
                "640x480 image",
                "one.txt, two.pdf",
                "second text"
            ]
        );
    }

    #[test]
    fn list_of_empty_history_is_empty() {
        assert_eq!(run(&[], LIST, json!({})).unwrap(), json!([]));
        assert_eq!(
            run(&[], LIST, json!({ "type": "image", "limit": 1 })).unwrap(),
            json!([])
        );
    }

    #[test]
    fn filtered_list_keeps_full_history_indexes() {
        let result = run(&sample(), LIST, json!({ "type": "text" })).unwrap();
        assert_eq!(indexes(&result), [(1, "t1".into()), (5, "t2".into())]);
        let result = run(&sample(), LIST, json!({ "type": "files" })).unwrap();
        assert_eq!(indexes(&result), [(4, "f1".into())]);
    }

    #[test]
    fn index_from_filtered_list_gets_the_same_entry() {
        let listed = run(&sample(), LIST, json!({ "type": "text" })).unwrap();
        let index = listed[1]["index"].as_u64().unwrap().to_string();
        let got = run(&sample(), GET, json!({ "entry": index })).unwrap();
        assert_eq!(got, json!({ "type": "text", "text": "second text" }));
    }

    #[test]
    fn filter_with_no_match_is_empty() {
        let only_text = vec![text("a", "x")];
        assert_eq!(
            run(&only_text, LIST, json!({ "type": "image" })).unwrap(),
            json!([])
        );
    }

    #[test]
    fn limit_applies_after_the_filter() {
        let result = run(&sample(), LIST, json!({ "type": "text", "limit": 1 })).unwrap();
        assert_eq!(indexes(&result), [(1, "t1".into())]);
    }

    #[test]
    fn limit_boundaries() {
        let entries: Vec<Entry> = (0..1001)
            .map(|i| text(&format!("e{i}"), &format!("t{i}")))
            .collect();
        let count = |limit: i64| {
            run(&entries, LIST, json!({ "limit": limit }))
                .unwrap()
                .as_array()
                .unwrap()
                .len()
        };
        assert_eq!(count(1), 1);
        assert_eq!(count(2), 2);
        assert_eq!(count(999), 999);
        assert_eq!(count(1000), 1000);
        // Bounds are enforced by the registry's validation; here a larger value is harmless.
        assert_eq!(count(1001), 1001);
        assert_eq!(count(5000), 1001);
    }

    #[test]
    fn limit_larger_than_history_returns_everything() {
        assert_eq!(
            run(&sample(), LIST, json!({ "limit": 1000 }))
                .unwrap()
                .as_array()
                .unwrap()
                .len(),
            5
        );
    }

    #[test]
    fn spec_validation_enforces_limit_and_type() {
        let list_spec = &specs()[0];
        let check = |args: Value| toolcrab_core::validate_args(list_spec, &args);
        assert!(check(json!({ "limit": 0 })).is_err());
        assert!(check(json!({ "limit": 1 })).is_ok());
        assert!(check(json!({ "limit": 1000 })).is_ok());
        assert!(check(json!({ "limit": 1001 })).is_err());
        assert!(check(json!({ "limit": -1 })).is_err());
        for kind in ["text", "link", "image", "files"] {
            assert!(check(json!({ "type": kind })).is_ok(), "{kind}");
        }
        assert!(check(json!({ "type": "file" })).is_err());
        assert!(check(json!({ "type": "Text" })).is_err());
    }

    #[test]
    fn get_spec_requires_entry_and_marks_it_positional() {
        let get_spec = &specs()[1];
        assert_eq!(get_spec.positional(), ["entry"]);
        assert!(toolcrab_core::validate_args(get_spec, &json!({})).is_err());
        assert!(toolcrab_core::validate_args(get_spec, &json!({ "entry": 1 })).is_err());
        assert!(toolcrab_core::validate_args(get_spec, &json!({ "entry": "1" })).is_ok());
    }

    #[test]
    fn get_returns_each_kind() {
        let entries = sample();
        assert_eq!(
            run(&entries, GET, json!({ "entry": "1" })).unwrap(),
            json!({ "type": "text", "text": "first text" })
        );
        assert_eq!(
            run(&entries, GET, json!({ "entry": "2" })).unwrap(),
            json!({ "type": "link", "text": "https://example.com" })
        );
        assert_eq!(
            run(&entries, GET, json!({ "entry": "3" })).unwrap(),
            json!({ "type": "image", "path": "/data/images/i1.png", "width": 640, "height": 480 })
        );
        assert_eq!(
            run(&entries, GET, json!({ "entry": "4" })).unwrap(),
            json!({ "type": "files", "paths": ["/a/one.txt", "/b/two.pdf"] })
        );
    }

    #[test]
    fn get_image_without_size_has_null_size() {
        let result = run(&[image("x", None)], GET, json!({ "entry": "1" })).unwrap();
        assert_eq!(
            result,
            json!({ "type": "image", "path": "/data/images/x.png", "width": null, "height": null })
        );
    }

    #[test]
    fn get_by_id() {
        assert_eq!(
            run(&sample(), GET, json!({ "entry": "t2" })).unwrap()["text"],
            "second text"
        );
    }

    #[test]
    fn get_index_boundaries() {
        let entries = sample();
        let error = |entry: &str| {
            run(&entries, GET, json!({ "entry": entry }))
                .unwrap_err()
                .to_string()
        };
        assert_eq!(error("0"), "entry indexes start at 1");
        assert_eq!(error("00"), "entry indexes start at 1");
        assert!(
            run(&entries, GET, json!({ "entry": "5" })).is_ok(),
            "last entry"
        );
        assert!(
            run(&entries, GET, json!({ "entry": "005" })).is_ok(),
            "leading zeros"
        );
        assert_eq!(error("6"), "no entry 6: the history has 5 entries");
        assert_eq!(
            error("99999999999999999999999"),
            "no entry 99999999999999999999999: the history has 5 entries"
        );
    }

    #[test]
    fn get_on_empty_history() {
        let error = run(&[], GET, json!({ "entry": "1" }))
            .unwrap_err()
            .to_string();
        assert_eq!(error, "no entry 1: the history has 0 entries");
    }

    #[test]
    fn non_numeric_entry_is_looked_up_as_id() {
        let entries = sample();
        for wanted in ["-1", "1.0", " 1", "nope", "", "１"] {
            let error = run(&entries, GET, json!({ "entry": wanted }))
                .unwrap_err()
                .to_string();
            assert_eq!(error, format!("no entry with id `{wanted}`"), "{wanted:?}");
        }
    }

    #[test]
    fn preview_is_one_line_of_at_most_200_chars() {
        let long = format!("  line one\nline\ttwo {}", "ж".repeat(300));
        let result = run(&[text("a", &long)], LIST, json!({})).unwrap();
        let preview = result[0]["preview"].as_str().unwrap();
        assert!(preview.starts_with("line one line two жж"), "{preview}");
        assert_eq!(preview.chars().count(), PREVIEW_CHARS + 1);
        assert!(preview.ends_with('…'));
        assert!(!preview.contains('\n') && !preview.contains('\t'));
    }

    #[test]
    fn preview_at_exactly_200_chars_is_not_cut() {
        let exact = "a".repeat(PREVIEW_CHARS);
        let result = run(&[text("a", &exact)], LIST, json!({})).unwrap();
        assert_eq!(result[0]["preview"], exact);
        let over = "a".repeat(PREVIEW_CHARS + 1);
        let result = run(&[text("a", &over)], LIST, json!({})).unwrap();
        assert_eq!(result[0]["preview"], format!("{exact}…"));
    }

    #[test]
    fn preview_of_image_without_size_and_of_root_path() {
        let entries = [image("x", None), files("f", &["/"])];
        let result = run(&entries, LIST, json!({})).unwrap();
        assert_eq!(result[0]["preview"], "image");
        assert_eq!(result[1]["preview"], "/");
    }

    #[test]
    fn unknown_command_is_an_error() {
        assert_eq!(
            run(&[], "clipboard.nope", json!({}))
                .unwrap_err()
                .to_string(),
            "unknown command `clipboard.nope`"
        );
    }

    #[test]
    fn list_query_filters_and_keeps_full_history_indexes() {
        let result = run(&sample(), LIST, json!({ "query": "TEXT" })).unwrap();
        assert_eq!(indexes(&result), [(1, "t1".into()), (5, "t2".into())]);
        let result = run(&sample(), LIST, json!({ "query": "second text" })).unwrap();
        assert_eq!(indexes(&result), [(5, "t2".into())]);
        let result = run(&sample(), LIST, json!({ "query": "two.pdf" })).unwrap();
        assert_eq!(indexes(&result), [(4, "f1".into())]);
        let result = run(&sample(), LIST, json!({ "query": "example" })).unwrap();
        assert_eq!(indexes(&result), [(2, "l1".into())]);
    }

    #[test]
    fn list_query_with_no_match_is_empty() {
        assert_eq!(
            run(&sample(), LIST, json!({ "query": "nothing like this" })).unwrap(),
            json!([])
        );
        assert_eq!(
            run(&sample(), LIST, json!({ "query": "640x480" })).unwrap(),
            json!([]),
            "images have no text"
        );
    }

    #[test]
    fn list_blank_query_lists_everything() {
        let all = run(&sample(), LIST, json!({})).unwrap();
        assert_eq!(run(&sample(), LIST, json!({ "query": "" })).unwrap(), all);
        assert_eq!(
            run(&sample(), LIST, json!({ "query": "   " })).unwrap(),
            all
        );
    }

    #[test]
    fn list_query_combines_with_type_then_limit() {
        let result = run(
            &sample(),
            LIST,
            json!({ "query": "text", "type": "text", "limit": 1 }),
        )
        .unwrap();
        assert_eq!(indexes(&result), [(1, "t1".into())]);
        let result = run(
            &sample(),
            LIST,
            json!({ "query": "example", "type": "text" }),
        )
        .unwrap();
        assert_eq!(
            result,
            json!([]),
            "the link matches the query but not the type"
        );
    }

    fn spec(name: &str) -> CommandSpec {
        specs().into_iter().find(|spec| spec.name == name).unwrap()
    }

    #[test]
    fn apps_lists_each_rule_by_bundle_id() {
        assert_eq!(apps(&AppRules::new()), json!([]));
        let rules: AppRules = [("com.b", AppRule::Never), ("com.a", AppRule::Never)]
            .into_iter()
            .map(|(app, rule)| (app.to_string(), rule))
            .collect();
        assert_eq!(
            apps(&rules),
            json!([{ "app": "com.a", "rule": "never" }, { "app": "com.b", "rule": "never" }])
        );
        assert!(toolcrab_core::validate_args(&spec(APPS), &json!({})).is_ok());
    }

    #[test]
    fn app_rule_reads_never_and_save_and_trims_the_app() {
        assert_eq!(
            app_rule(&json!({ "app": " com.a ", "rule": "never" })).unwrap(),
            ("com.a".to_string(), Some(AppRule::Never))
        );
        assert_eq!(
            app_rule(&json!({ "app": "com.a", "rule": "save" })).unwrap(),
            ("com.a".to_string(), None)
        );
        assert_eq!(
            app_rule(&json!({ "app": "Отдел.приложение-1_x", "rule": "never" }))
                .unwrap()
                .0,
            "Отдел.приложение-1_x",
            "odd characters are kept"
        );
        for blank in ["", "   "] {
            let error = app_rule(&json!({ "app": blank, "rule": "never" })).unwrap_err();
            assert!(error.to_string().starts_with("`app` must be"), "{blank:?}");
        }
    }

    #[test]
    fn app_rule_spec_takes_app_and_rule_positionally_and_only_known_rules() {
        let spec = spec(APP_RULE);
        assert_eq!(spec.positional(), ["app", "rule"]);
        let check = |args: Value| toolcrab_core::validate_args(&spec, &args);
        assert!(check(json!({ "app": "com.a", "rule": "never" })).is_ok());
        assert!(check(json!({ "app": "com.a", "rule": "save" })).is_ok());
        for bad in [
            json!({ "app": "com.a" }),
            json!({ "rule": "never" }),
            json!({ "app": "com.a", "rule": "Never" }),
            json!({ "app": "com.a", "rule": "passwords" }),
            json!({ "app": 1, "rule": "never" }),
        ] {
            assert!(check(bad.clone()).is_err(), "{bad}");
        }
    }

    #[test]
    fn list_spec_accepts_query_as_string_only() {
        let list_spec = &specs()[0];
        assert!(toolcrab_core::validate_args(list_spec, &json!({ "query": "привет" })).is_ok());
        assert_eq!(
            toolcrab_core::validate_args(list_spec, &json!({ "query": 5 })),
            Err("`query` must be a string".into())
        );
    }
}
