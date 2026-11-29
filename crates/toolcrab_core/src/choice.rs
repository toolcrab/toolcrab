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

/// Every id of `builtin` in the configured order: configured ids that are built in, each once,
/// then the built-in ones the list does not name, in their built-in order.
pub fn ordered<'a>(configured: Option<&[String]>, builtin: &[&'a str]) -> Vec<&'a str> {
    let mut order: Vec<&'a str> = Vec::new();
    for id in configured.into_iter().flatten() {
        if let Some(found) = builtin.iter().find(|builtin| **builtin == id.as_str())
            && !order.contains(found)
        {
            order.push(found);
        }
    }
    order.extend(
        builtin
            .iter()
            .filter(|id| !order.contains(id))
            .copied()
            .collect::<Vec<_>>(),
    );
    order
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

/// A saved list after the `defaults` it was not offered yet are added once, and the new record
/// of the offered ids (`offered` plus `defaults`). Each default in neither `offered` nor
/// `saved` goes before the first saved id that comes after it in `order`, else at the end.
/// `saved` is `None` when the key is absent (the defaults apply): nothing is added. An id
/// removed after it was offered stays removed; unknown ids stay where they are.
pub fn with_new_defaults(
    saved: Option<&[String]>,
    offered: &[String],
    defaults: &[&str],
    order: &[&str],
) -> (Option<Vec<String>>, Vec<String>) {
    let place = |id: &str| order.iter().position(|ordered| *ordered == id);
    let mut list = saved.map(<[String]>::to_vec);
    let mut record = offered.to_vec();
    for id in defaults {
        if record.iter().any(|known| known == id) {
            continue;
        }
        record.push(id.to_string());
        let Some(list) = list
            .as_mut()
            .filter(|list| !list.iter().any(|saved| saved == id))
        else {
            continue;
        };
        let at = place(id)
            .and_then(|rank| {
                list.iter()
                    .position(|saved| place(saved).is_some_and(|other| other > rank))
            })
            .unwrap_or(list.len());
        list.insert(at, id.to_string());
    }
    (list, record)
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

    #[test]
    fn ordered_keeps_the_configured_order_and_appends_the_rest() {
        let builtin = ["clipboard", "audio", "color", "monitor"];
        assert_eq!(ordered(None, &builtin), builtin);
        assert_eq!(ordered(Some(&[]), &builtin), builtin);
        assert_eq!(
            ordered(Some(&ids(&["monitor", "x", "audio", "monitor"])), &builtin),
            ["monitor", "audio", "clipboard", "color"],
            "unknown and repeated ids dropped, missing appended"
        );
        assert_eq!(ordered(Some(&ids(&["a"])), &[]), Vec::<&str>::new());
    }

    const ORDER: &[&str] = &["a", "b", "new", "c", "d"];

    #[test]
    fn a_new_default_is_added_once_at_its_place_in_the_order() {
        let saved = ids(&["a", "c", "d"]);
        let (list, record) =
            with_new_defaults(Some(&saved), &ids(&["a", "c"]), &["a", "new", "c"], ORDER);
        assert_eq!(
            list,
            Some(ids(&["a", "new", "c", "d"])),
            "before c, the first saved after it"
        );
        assert_eq!(record, ids(&["a", "c", "new"]));
        let (again, same) = with_new_defaults(list.as_deref(), &record, &["a", "new", "c"], ORDER);
        assert_eq!(again, list, "the second load adds nothing");
        assert_eq!(same, record);
        let removed = ids(&["a", "c", "d"]);
        let (kept, _) = with_new_defaults(Some(&removed), &record, &["a", "new", "c"], ORDER);
        assert_eq!(kept, Some(removed), "removed after the add: stays removed");
    }

    #[test]
    fn where_a_new_default_goes() {
        let add = |saved: &[&str]| {
            with_new_defaults(Some(&ids(saved)), &[], &["new"], ORDER)
                .0
                .unwrap()
        };
        assert_eq!(
            add(&["a", "b"]),
            ids(&["a", "b", "new"]),
            "all before it: the end"
        );
        assert_eq!(
            add(&["d", "c"]),
            ids(&["new", "d", "c"]),
            "all after it: the start"
        );
        assert_eq!(
            add(&["x", "c"]),
            ids(&["x", "new", "c"]),
            "an unknown id has no place"
        );
        assert_eq!(add(&["x"]), ids(&["x", "new"]));
        assert_eq!(
            with_new_defaults(Some(&ids(&["c"])), &[], &["y"], ORDER).0,
            Some(ids(&["c", "y"])),
            "a default outside the order: the end"
        );
    }

    #[test]
    fn a_default_already_saved_or_offered_is_not_added_again() {
        let saved = ids(&["new", "a"]);
        let (list, record) = with_new_defaults(Some(&saved), &[], &["new"], ORDER);
        assert_eq!(list, Some(saved), "not duplicated");
        assert_eq!(record, ids(&["new"]));
        let (empty, record) = with_new_defaults(Some(&[]), &ids(&["new"]), &["new"], ORDER);
        assert_eq!(empty, Some(Vec::new()), "everything removed: stays empty");
        assert_eq!(record, ids(&["new"]));
        let (doubled, record) = with_new_defaults(Some(&[]), &[], &["new", "new"], ORDER);
        assert_eq!(doubled, Some(ids(&["new"])), "a doubled default once");
        assert_eq!(record, ids(&["new"]));
    }

    #[test]
    fn an_absent_list_keeps_its_defaults_and_only_the_record_grows() {
        let (list, record) = with_new_defaults(None, &ids(&["a", "gone"]), &["a", "new"], ORDER);
        assert_eq!(list, None);
        assert_eq!(
            record,
            ids(&["a", "gone", "new"]),
            "an old entry stays recorded"
        );
        let (list, record) = with_new_defaults(Some(&ids(&["a"])), &[], &[], ORDER);
        assert_eq!(
            (list, record),
            (Some(ids(&["a"])), Vec::new()),
            "no defaults"
        );
    }
}
