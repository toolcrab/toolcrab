//! The X11 startup-notification message that ends a launch sequence
//! (<https://specifications.freedesktop.org/startup-notification-spec/>), as plain bytes so it
//! is tested on every OS.

/// Bytes a `_NET_STARTUP_INFO` client message carries (format 8).
pub const CHUNK: usize = 20;

/// The `remove` message for the sequence `id`, NUL-terminated and cut into client-message
/// chunks, the last padded with NULs: the first goes as `_NET_STARTUP_INFO_BEGIN`, the rest as
/// `_NET_STARTUP_INFO`. A space, quote or backslash in `id` is escaped with a backslash.
pub fn remove_message(id: &str) -> Vec<[u8; CHUNK]> {
    let mut text = String::from("remove: ID=");
    for c in id.chars() {
        if matches!(c, ' ' | '"' | '\\') {
            text.push('\\');
        }
        text.push(c);
    }
    let mut bytes = text.into_bytes();
    bytes.push(0);
    bytes
        .chunks(CHUNK)
        .map(|part| {
            let mut chunk = [0; CHUNK];
            chunk[..part.len()].copy_from_slice(part);
            chunk
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn joined(chunks: &[[u8; CHUNK]]) -> Vec<u8> {
        chunks.concat()
    }

    #[test]
    fn a_short_id_fits_in_one_padded_chunk() {
        let chunks = remove_message("a");
        assert_eq!(chunks.len(), 1);
        assert_eq!(&chunks[0][..13], b"remove: ID=a\0");
        assert!(chunks[0][13..].iter().all(|byte| *byte == 0));
    }

    #[test]
    fn a_message_ending_on_a_chunk_edge_gets_a_chunk_for_its_nul() {
        // "remove: ID=" is 11 bytes, so a 9-byte id fills 20 exactly.
        let chunks = remove_message("123456789");
        assert_eq!(chunks.len(), 2);
        assert_eq!(&chunks[0], b"remove: ID=123456789");
        assert_eq!(chunks[1], [0; CHUNK]);
        assert_eq!(remove_message("12345678").len(), 1, "one byte shorter");
    }

    #[test]
    fn a_gnome_shell_id_spans_chunks_unchanged() {
        let id = "gnome-shell/Toolcrab/4242-1-vm_TIME123456";
        let bytes = joined(&remove_message(id));
        let text = format!("remove: ID={id}\0");
        assert_eq!(&bytes[..text.len()], text.as_bytes());
        assert_eq!(bytes.len(), text.len().div_ceil(CHUNK) * CHUNK);
    }

    #[test]
    fn spaces_quotes_and_backslashes_are_escaped() {
        let bytes = joined(&remove_message(r#"a b"c\d"#));
        let text = b"remove: ID=a\\ b\\\"c\\\\d\0";
        assert_eq!(&bytes[..text.len()], text);
    }

    #[test]
    fn an_empty_id_still_makes_a_message() {
        assert_eq!(&remove_message("")[0][..12], b"remove: ID=\0");
    }
}
