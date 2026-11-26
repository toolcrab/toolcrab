//! Free tags on dictations. A tag is `{ id, name, created_at }`; a dictation holds the ids of
//! its tags in `Dictation::labels`. Pure: names are cleaned and compared here, the controller
//! writes the files.

use serde::{Deserialize, Serialize};

use super::dictation::Dictation;

/// The longest name, in characters.
pub const MAX_CHARS: usize = 40;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Tag {
    /// Never changes, not even on a rename (`new_id`).
    pub id: String,
    /// As `clean` gives it, unique ignoring case.
    pub name: String,
    /// Unix milliseconds.
    pub created_at: u64,
}

/// A tag with the number of dictations that carry it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TagUse {
    pub tag: Tag,
    pub count: usize,
}

/// Why a name is refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NameError {
    /// Nothing but whitespace.
    Empty,
    /// Longer than `MAX_CHARS` characters.
    TooLong,
    /// Another tag has this name; its spelling.
    Taken(String),
}

/// `name` trimmed, with each run of whitespace inside made one space.
pub fn clean(name: &str) -> Result<String, NameError> {
    let name = name.split_whitespace().collect::<Vec<_>>().join(" ");
    if name.is_empty() {
        Err(NameError::Empty)
    } else if name.chars().count() > MAX_CHARS {
        Err(NameError::TooLong)
    } else {
        Ok(name)
    }
}

/// The form names are compared in.
fn fold(name: &str) -> String {
    name.to_lowercase()
}

/// The tag named `name` (cleaned, ignoring case).
pub fn by_name<'a>(tags: &'a [Tag], name: &str) -> Option<&'a Tag> {
    let wanted = fold(&clean(name).ok()?);
    tags.iter().find(|tag| fold(&tag.name) == wanted)
}

/// The tag whose id is `name_or_id`, else the one with that name.
pub fn resolve<'a>(tags: &'a [Tag], name_or_id: &str) -> Option<&'a Tag> {
    tags.iter()
        .find(|tag| tag.id == name_or_id)
        .or_else(|| by_name(tags, name_or_id))
}

/// A tag id from a random part, such as `t7f3a`.
pub fn new_id(random: u16) -> String {
    format!("t{random:04x}")
}

/// Whether `id` is free: no tag has it and it is not among the `stale` ids that dictation files
/// may still name (a tag deleted before a crash), which a new tag must not take over.
pub fn id_free(tags: &[Tag], stale: &[String], id: &str) -> bool {
    !tags.iter().any(|tag| tag.id == id) && !stale.iter().any(|s| s == id)
}

/// Every tag with its use count, most used first, then by name ignoring case.
pub fn uses(tags: &[Tag], dictations: &[Dictation]) -> Vec<TagUse> {
    let mut uses: Vec<TagUse> = tags
        .iter()
        .map(|tag| TagUse {
            tag: tag.clone(),
            count: dictations
                .iter()
                .filter(|d| d.labels.contains(&tag.id))
                .count(),
        })
        .collect();
    uses.sort_by(|a, b| {
        b.count
            .cmp(&a.count)
            .then_with(|| fold(&a.tag.name).cmp(&fold(&b.tag.name)))
            .then_with(|| a.tag.name.cmp(&b.tag.name))
    });
    uses
}

/// The known tags of `d`, in its order; ids no tag has are left out.
pub fn of<'a>(tags: &'a [Tag], d: &Dictation) -> Vec<&'a Tag> {
    d.labels
        .iter()
        .filter_map(|id| tags.iter().find(|tag| &tag.id == id))
        .collect()
}

/// Drops the ids of `d` that no tag has; the dropped ones.
pub fn prune(tags: &[Tag], d: &mut Dictation) -> Vec<String> {
    let (kept, dropped) = std::mem::take(&mut d.labels)
        .into_iter()
        .partition(|id| tags.iter().any(|tag| &tag.id == id));
    d.labels = kept;
    dropped
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::service::State;
    use crate::service::dictation::tests::in_state;

    fn tag(id: &str, name: &str) -> Tag {
        Tag {
            id: id.into(),
            name: name.into(),
            created_at: 0,
        }
    }

    #[test]
    fn names_are_trimmed_and_inner_whitespace_collapsed() {
        assert_eq!(clean("  work  ").unwrap(), "work");
        assert_eq!(clean("deep \t\n  work").unwrap(), "deep work");
        assert_eq!(clean("a b").unwrap(), "a b", "a single space stays");
        assert_eq!(clean(""), Err(NameError::Empty));
        assert_eq!(clean(" \t\n "), Err(NameError::Empty));
    }

    #[test]
    fn the_length_counts_characters_not_bytes() {
        let forty = "ж".repeat(MAX_CHARS);
        assert_eq!(forty.len(), 80, "two bytes each");
        assert_eq!(clean(&forty).unwrap(), forty);
        assert_eq!(clean(&format!("{forty}ж")), Err(NameError::TooLong));
        let emoji = "🦀".repeat(MAX_CHARS);
        assert_eq!(clean(&emoji).unwrap(), emoji);
        assert_eq!(clean(&format!("{emoji}a")), Err(NameError::TooLong));
        let padded = format!("   {forty}   ");
        assert_eq!(clean(&padded).unwrap(), forty, "padding does not count");
        let spaced = format!("{}  {}", "a".repeat(20), "b".repeat(19));
        assert_eq!(
            clean(&spaced).unwrap().chars().count(),
            40,
            "collapsed first"
        );
    }

    #[test]
    fn names_match_ignoring_case_in_any_script() {
        let tags = [tag("t0001", "Работа"), tag("t0002", "Ideas")];
        assert_eq!(by_name(&tags, "работа").unwrap().id, "t0001");
        assert_eq!(by_name(&tags, "РАБОТА").unwrap().id, "t0001");
        assert_eq!(by_name(&tags, "  ideas ").unwrap().id, "t0002");
        assert_eq!(by_name(&tags, "IDEAS").unwrap().id, "t0002");
        assert!(by_name(&tags, "idea").is_none());
        assert!(by_name(&tags, "").is_none());
    }

    #[test]
    fn an_id_wins_over_a_name_and_a_name_finds_the_rest() {
        let tags = [tag("t0001", "t0002"), tag("t0002", "other")];
        assert_eq!(resolve(&tags, "t0002").unwrap().name, "other");
        assert_eq!(resolve(&tags, "OTHER").unwrap().id, "t0002");
        assert!(resolve(&tags, "t0003").is_none());
    }

    #[test]
    fn uses_count_and_sort_most_used_first_then_by_name() {
        let tags = [
            tag("t0001", "beta"),
            tag("t0002", "Alpha"),
            tag("t0003", "gamma"),
            tag("t0004", "zeta"),
        ];
        let mut a = in_state(State::Done);
        a.labels = vec!["t0004".into(), "t0001".into()];
        let mut b = in_state(State::Done);
        b.labels = vec!["t0004".into(), "gone".into()];
        let none = in_state(State::Done);
        let listed: Vec<(String, usize)> = uses(&tags, &[a, b, none])
            .iter()
            .map(|u| (u.tag.id.clone(), u.count))
            .collect();
        assert_eq!(
            listed,
            [("t0004", 2), ("t0001", 1), ("t0002", 0), ("t0003", 0)]
                .map(|(id, n)| (id.to_string(), n)),
            "Alpha before gamma ignoring case"
        );
        assert!(uses(&[], &[]).is_empty());
    }

    #[test]
    fn unknown_ids_are_left_out_and_pruned() {
        let tags = [tag("t0001", "work")];
        let mut d = in_state(State::Done);
        d.labels = vec!["gone".into(), "t0001".into()];
        let names: Vec<&str> = of(&tags, &d).iter().map(|t| t.name.as_str()).collect();
        assert_eq!(names, ["work"]);
        assert_eq!(prune(&tags, &mut d), ["gone"]);
        assert_eq!(d.labels, ["t0001"]);
        assert!(prune(&tags, &mut d).is_empty(), "nothing left to drop");
        assert_eq!(prune(&[], &mut d), ["t0001"]);
        assert!(d.labels.is_empty());
    }

    #[test]
    fn a_new_id_avoids_the_tags_and_the_stale_ids() {
        assert_eq!(new_id(0x7f3a), "t7f3a");
        assert_eq!(new_id(1), "t0001");
        let tags = [tag("t0001", "work")];
        let stale = ["t0002".to_string()];
        assert!(!id_free(&tags, &stale, "t0001"));
        assert!(!id_free(&tags, &stale, "t0002"));
        assert!(id_free(&tags, &stale, "t0003"));
        assert!(id_free(&[], &[], "t0001"));
    }
}
