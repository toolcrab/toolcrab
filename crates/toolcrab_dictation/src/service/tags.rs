//! Free tags on dictations. A tag is `{ id, name, created_at }`; a dictation holds the ids of
//! its tags in `Dictation::labels`. One tag is built in: `PROMPT`, which is always there and
//! cannot be renamed or deleted. Pure: names are cleaned and compared here, the controller
//! writes the files.

use serde::{Deserialize, Serialize};

use super::dictation::Dictation;

/// The longest name, in characters.
pub const MAX_CHARS: usize = 40;

/// The id of the built-in tag of dictations pasted into another app (throwaway prompts).
/// User tag ids are `new_id`s, so they never take it.
pub const PROMPT: &str = "prompt";
/// Its stored name; the UI shows a translated one.
pub const PROMPT_NAME: &str = "Prompt";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Tag {
    /// Never changes, not even on a rename (`new_id`).
    pub id: String,
    /// As `clean` gives it, unique ignoring case.
    pub name: String,
    /// Unix milliseconds.
    pub created_at: u64,
}

impl Tag {
    /// The built-in tag (`PROMPT`): never renamed or deleted.
    pub fn is_system(&self) -> bool {
        self.id == PROMPT
    }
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

/// Adds the built-in tag to `tags` as read from the file, which never holds it. A user tag
/// that has its name (ignoring case), from before it existed, gets the first free `<name> N`
/// from 2; whether any did, so the file is to be written.
pub fn with_system(tags: &mut Vec<Tag>) -> bool {
    tags.retain(|tag| !tag.is_system());
    tags.push(Tag {
        id: PROMPT.into(),
        name: PROMPT_NAME.into(),
        created_at: 0,
    });
    let wanted = fold(PROMPT_NAME);
    let mut renamed = false;
    for i in 0..tags.len() {
        if tags[i].is_system() || fold(&tags[i].name) != wanted {
            continue;
        }
        let name = (2..)
            .map(|n| format!("{} {n}", tags[i].name))
            .find(|name| by_name(tags, name).is_none())
            .expect("a free number");
        tags[i].name = name;
        renamed = true;
    }
    renamed
}

/// The tags the file holds: all but the built-in one.
pub fn stored(tags: &[Tag]) -> Vec<Tag> {
    tags.iter()
        .filter(|tag| !tag.is_system())
        .cloned()
        .collect()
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

    fn names(tags: &[Tag]) -> Vec<(&str, &str)> {
        tags.iter()
            .map(|t| (t.id.as_str(), t.name.as_str()))
            .collect()
    }

    #[test]
    fn the_built_in_tag_is_added_once_and_kept_out_of_the_file() {
        let mut tags = vec![];
        assert!(!with_system(&mut tags), "nothing to write");
        assert_eq!(names(&tags), [(PROMPT, PROMPT_NAME)]);
        assert!(tags[0].is_system());
        assert!(stored(&tags).is_empty());
        let mut stale = vec![tag("t0001", "work"), tag(PROMPT, "Renamed by hand")];
        assert!(!with_system(&mut stale));
        assert_eq!(
            names(&stale),
            [("t0001", "work"), (PROMPT, PROMPT_NAME)],
            "one built-in tag, its own name"
        );
        assert!(!stale[0].is_system());
        assert_eq!(names(&stored(&stale)), [("t0001", "work")]);
        assert!(!tag("Prompt", "x").is_system(), "the id, not the name");
    }

    #[test]
    fn a_user_tag_with_the_built_in_name_gets_a_free_number() {
        let mut tags = vec![
            tag("t0001", "prompt"),
            tag("t0002", "prompt 2"),
            tag("t0003", "PROMPT"),
            tag("t0004", "prompts"),
        ];
        assert!(with_system(&mut tags));
        assert_eq!(
            names(&tags),
            [
                ("t0001", "prompt 3"),
                ("t0002", "prompt 2"),
                ("t0003", "PROMPT 4"),
                ("t0004", "prompts"),
                (PROMPT, PROMPT_NAME),
            ]
        );
        assert_eq!(by_name(&tags, "Prompt").unwrap().id, PROMPT);
        assert_eq!(resolve(&tags, PROMPT).unwrap().id, PROMPT);
        let mut again = tags.clone();
        assert!(!with_system(&mut again), "a second load changes nothing");
        assert_eq!(again, tags);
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
