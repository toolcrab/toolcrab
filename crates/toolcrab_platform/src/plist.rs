//! Property lists as XML text, for the launchd jobs of the login entry and the removal watcher.

use anyhow::{Result, bail};

/// A whole property list whose root dictionary holds `entries`, lines of XML that each end in a
/// newline.
pub(crate) fn document(entries: &str) -> String {
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
         <!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \
         \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n\
         <plist version=\"1.0\">\n\
         <dict>\n\
         {entries}\
         </dict>\n\
         </plist>\n"
    )
}

/// `text` as the line of one string in an array of the root dictionary. Errors as [`xml_text`].
pub(crate) fn array_string(text: &str) -> Result<String> {
    Ok(format!("\t\t<string>{}</string>\n", xml_text(text)?))
}

/// `text` as the content of an XML element, which reads back as `text`. An error for a character
/// that XML 1.0 cannot hold: a control character below the space other than tab, line feed and
/// carriage return, U+FFFE and U+FFFF.
pub(crate) fn xml_text(text: &str) -> Result<String> {
    let mut out = String::with_capacity(text.len());
    for char in text.chars() {
        match char {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            '\r' => out.push_str("&#13;"),
            '\t' | '\n' => out.push(char),
            '\0'..='\u{1f}' | '\u{fffe}' | '\u{ffff}' => {
                bail!("{text:?} has the character {char:?}, which XML cannot hold")
            }
            _ => out.push(char),
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    const WRITTEN: [(&str, &str); 14] = [
        ("", ""),
        ("/Applications/a b.app", "/Applications/a b.app"),
        ("&", "&amp;"),
        ("<", "&lt;"),
        (">", "&gt;"),
        ("\"", "&quot;"),
        ("'", "&apos;"),
        ("&amp;&#38;", "&amp;amp;&amp;#38;"),
        (
            "</string>]]>&\"it's\"",
            "&lt;/string&gt;]]&gt;&amp;&quot;it&apos;s&quot;",
        ),
        ("Інструменти/ツール/🦀", "Інструменти/ツール/🦀"),
        ("a\tb\nc", "a\tb\nc"),
        ("a\rb\r\nc", "a&#13;b&#13;\nc"),
        (" \u{7f}\u{85}\u{2028}", " \u{7f}\u{85}\u{2028}"),
        ("\u{fffd}\u{10000}", "\u{fffd}\u{10000}"),
    ];

    #[test]
    fn markup_is_escaped_and_other_text_stays() {
        for (text, xml) in WRITTEN {
            assert_eq!(xml_text(text).unwrap(), xml, "{text:?}");
        }
    }

    #[test]
    fn a_character_that_xml_cannot_hold_is_refused_wherever_it_is() {
        for odd in [
            '\0', '\u{1}', '\u{8}', '\u{b}', '\u{c}', '\u{e}', '\u{1b}', '\u{1f}', '\u{fffe}',
            '\u{ffff}',
        ] {
            for text in [format!("{odd}"), format!("{odd}b"), format!("a&{odd}")] {
                assert!(xml_text(&text).is_err(), "{text:?}");
                assert!(array_string(&text).is_err(), "{text:?}");
            }
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn the_system_reads_every_text_back_as_it_was() {
        let dir = crate::owner_only::testing::test_dir("plist-text");
        let file = dir.join("text.plist");
        for (text, _) in WRITTEN {
            let line = array_string(text).unwrap();
            let entries = format!("\t<key>Texts</key>\n\t<array>\n{line}\t</array>\n");
            std::fs::write(&file, document(&entries)).unwrap();
            let output = std::process::Command::new("/usr/bin/plutil")
                .args(["-extract", "Texts.0", "raw", "-n", "-o", "-"])
                .arg(&file)
                .output()
                .unwrap();
            assert!(output.status.success(), "{text:?}");
            assert_eq!(String::from_utf8(output.stdout).unwrap(), text);
        }
    }
}
