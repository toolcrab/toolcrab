//! The distribution's name and version from `/etc/os-release`.

/// `PRETTY_NAME` of an os-release file's `text`, unquoted; `None` when missing or empty.
pub fn pretty_name(text: &str) -> Option<String> {
    let value = text
        .lines()
        .find_map(|line| line.trim().strip_prefix("PRETTY_NAME="))?
        .trim();
    let unquoted = ['"', '\'']
        .iter()
        .find_map(|quote| value.strip_prefix(*quote)?.strip_suffix(*quote))
        .unwrap_or(value)
        .trim();
    (!unquoted.is_empty()).then(|| unquoted.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_pretty_name_is_read_with_or_without_quotes() {
        let text = "NAME=\"Ubuntu\"\nPRETTY_NAME=\"Ubuntu 24.04.1 LTS\"\nID=ubuntu\n";
        assert_eq!(pretty_name(text).as_deref(), Some("Ubuntu 24.04.1 LTS"));
        assert_eq!(
            pretty_name("PRETTY_NAME='Fedora Linux 41'").as_deref(),
            Some("Fedora Linux 41")
        );
        assert_eq!(
            pretty_name("PRETTY_NAME=Arch").as_deref(),
            Some("Arch"),
            "unquoted"
        );
        assert_eq!(
            pretty_name("PRETTY_NAME=\"half").as_deref(),
            Some("\"half"),
            "an unclosed quote stays"
        );
    }

    #[test]
    fn a_missing_or_empty_pretty_name_is_none() {
        assert_eq!(pretty_name(""), None);
        assert_eq!(pretty_name("NAME=Debian\nID=debian"), None);
        assert_eq!(pretty_name("PRETTY_NAME="), None);
        assert_eq!(pretty_name("PRETTY_NAME=\"\""), None);
        assert_eq!(pretty_name("PRETTY_NAME=\" \""), None);
        assert_eq!(pretty_name("# PRETTY_NAME=\"x\""), None, "a comment");
    }
}
