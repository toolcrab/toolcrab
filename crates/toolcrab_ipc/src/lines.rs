//! Reading newline-delimited messages with a size cap, shared by the socket server and the
//! MCP stdio server.

use std::io::{self, BufRead, Read};

/// An oversized line longer than this is not read to its end.
const MAX_SKIP_BYTES: usize = 64 * 1024 * 1024;

/// One read from a line-based stream.
#[derive(Debug, PartialEq)]
pub enum Line {
    /// A line without its newline.
    Request(Vec<u8>),
    /// The line is longer than the cap; its start was consumed.
    TooLong,
    /// End of input.
    End,
}

/// Reads up to the next newline, at most `max` bytes plus the newline. A last line without a
/// newline still counts.
pub fn read_line(reader: &mut impl BufRead, max: usize) -> io::Result<Line> {
    let mut line = Vec::new();
    reader
        .by_ref()
        .take(max as u64 + 1)
        .read_until(b'\n', &mut line)?;
    if line.last() == Some(&b'\n') {
        line.pop();
        return Ok(Line::Request(line));
    }
    Ok(match line.len() {
        0 => Line::End,
        len if len > max => Line::TooLong,
        _ => Line::Request(line),
    })
}

/// Discards input up to and including the next newline (or the end of input), after a
/// `TooLong`. False when no newline comes within 64 MiB or reading fails.
pub fn skip_rest_of_line(reader: &mut impl BufRead) -> bool {
    let mut skipped = 0;
    loop {
        let buffer = match reader.fill_buf() {
            Ok(buffer) => buffer,
            Err(_) => return false,
        };
        if buffer.is_empty() {
            return true;
        }
        if let Some(newline) = buffer.iter().position(|&byte| byte == b'\n') {
            reader.consume(newline + 1);
            return true;
        }
        let length = buffer.len();
        reader.consume(length);
        skipped += length;
        if skipped > MAX_SKIP_BYTES {
            return false;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn lines(input: &[u8], max: usize) -> Vec<Line> {
        let mut reader = Cursor::new(input.to_vec());
        let mut out = Vec::new();
        loop {
            let line = read_line(&mut reader, max).unwrap();
            if line == Line::End {
                return out;
            }
            if line == Line::TooLong {
                skip_rest_of_line(&mut reader);
            }
            out.push(line);
        }
    }

    fn request(text: &str) -> Line {
        Line::Request(text.as_bytes().to_vec())
    }

    #[test]
    fn splits_on_newlines_and_keeps_last_unterminated_line() {
        assert_eq!(
            lines(b"a\nbc\n\nd", 10),
            [request("a"), request("bc"), request(""), request("d")]
        );
    }

    #[test]
    fn empty_input_is_end() {
        assert_eq!(lines(b"", 10), []);
    }

    #[test]
    fn carriage_return_is_kept_for_the_caller() {
        assert_eq!(lines(b"a\r\n", 10), [request("a\r")]);
    }

    #[test]
    fn cap_boundaries() {
        assert_eq!(
            lines(b"12345\nok\n", 5),
            [request("12345"), request("ok")],
            "at the cap"
        );
        assert_eq!(lines(b"1234\n", 5), [request("1234")], "one below");
        assert_eq!(
            lines(b"123456\nok\n", 5),
            [Line::TooLong, request("ok")],
            "one above"
        );
        assert_eq!(
            lines(b"12345", 5),
            [request("12345")],
            "unterminated at the cap"
        );
        assert_eq!(
            lines(b"123456", 5),
            [Line::TooLong],
            "unterminated one above"
        );
    }

    #[test]
    fn very_long_line_is_skipped_to_its_end() {
        let mut input = vec![b'x'; 100_000];
        input.extend(b"\nnext\n");
        assert_eq!(lines(&input, 1000), [Line::TooLong, request("next")]);
    }
}
