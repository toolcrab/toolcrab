//! A user's choice of items from a list, stored as ids in the config (what a quick strip or the
//! island shows). Pure.

/// The ids to show, in order: the configured ones (or `default` when the key is absent) that
/// are `available` now, each once. Unknown ids are skipped and stay in the config; an empty
/// list means none.
pub fn chosen<'a>(
    configured: Option<&[String]>,
    default: &[&str],
    available: &[&'a str],
) -> Vec<&'a str> {
    let default: Vec<String> = default.iter().map(|id| id.to_string()).collect();
    let wanted = configured.unwrap_or(&default);
    let mut shown: Vec<&'a str> = Vec::new();
    for id in wanted {
        if let Some(found) = available
            .iter()
            .find(|available| **available == id.as_str())
            && !shown.contains(found)
        {
            shown.push(found);
        }
    }
    shown
}

/// The configured list after turning `id` on (appended) or off (removed), starting from
/// `default` when the key is absent; other ids, unknown ones too, stay.
pub fn toggled(configured: Option<&[String]>, default: &[&str], id: &str, on: bool) -> Vec<String> {
    let mut list: Vec<String> = match configured {
        Some(list) => list.to_vec(),
        None => default.iter().map(|id| id.to_string()).collect(),
    };
    list.retain(|existing| existing != id);
    if on {
        list.push(id.to_string());
    }
    list
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ids(list: &[&str]) -> Vec<String> {
        list.iter().map(|id| id.to_string()).collect()
    }

    const ALL: &[&str] = &["a", "b", "c"];

    #[test]
    fn the_configured_order_unknown_and_unavailable_ids() {
        assert_eq!(chosen(Some(&ids(&["c", "a"])), ALL, ALL), ["c", "a"]);
        assert_eq!(
            chosen(Some(&ids(&["x", "b"])), ALL, ALL),
            ["b"],
            "unknown skipped"
        );
        assert_eq!(
            chosen(Some(&ids(&["a", "b"])), ALL, &["b"]),
            ["b"],
            "a's feature is off"
        );
        assert_eq!(
            chosen(Some(&ids(&["b", "a", "b"])), ALL, ALL),
            ["b", "a"],
            "once"
        );
    }

    #[test]
    fn absent_means_the_default_and_empty_means_none() {
        assert_eq!(chosen(None, &["b", "a"], ALL), ["b", "a"]);
        assert!(chosen(Some(&[]), ALL, ALL).is_empty());
        assert!(chosen(None, ALL, &[]).is_empty());
    }

    #[test]
    fn toggling_appends_removes_and_keeps_the_rest() {
        assert_eq!(toggled(None, &["a", "b"], "c", true), ids(&["a", "b", "c"]));
        assert_eq!(toggled(None, &["a", "b"], "a", false), ids(&["b"]));
        let configured = ids(&["x", "a"]);
        assert_eq!(
            toggled(Some(&configured), ALL, "a", true),
            ids(&["x", "a"]),
            "on twice"
        );
        assert_eq!(toggled(Some(&configured), ALL, "a", false), ids(&["x"]));
        assert_eq!(toggled(Some(&[]), ALL, "b", false), Vec::<String>::new());
    }
}
