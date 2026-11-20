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

/// Reads up to the next newline, at most `max` bytes plus the line ending ("\n" or "\r\n").
/// A last line without a newline still counts; other carriage returns are kept.
pub fn read_line(reader: &mut impl BufRead, max: usize) -> io::Result<Line> {
    let mut line = Vec::new();
    reader
        .by_ref()
        .take(max as u64 + 1)
        .read_until(b'\n', &mut line)?;
    if line.last() == Some(&b'\n') {
        line.pop();
        if line.last() == Some(&b'\r') {
            line.pop();
        }
        return Ok(Line::Request(line));
    }
    // A line of exactly `max` bytes ending in "\r\n": the cap stopped right before the "\n".
    // A failed peek (a timed-out socket) leaves the line too long, so it is still answered.
    if line.len() > max
        && line.last() == Some(&b'\r')
        && reader
            .fill_buf()
            .is_ok_and(|buffer| buffer.first() == Some(&b'\n'))
    {
        reader.consume(1);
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
    fn crlf_line_ending_is_stripped() {
        assert_eq!(
            lines(b"a\r\nb\nc\r\n\r\n", 10),
            [request("a"), request("b"), request("c"), request("")]
        );
    }

    #[test]
    fn only_one_carriage_return_before_the_newline_is_stripped() {
        assert_eq!(lines(b"a\r\r\n", 10), [request("a\r")]);
    }

    #[test]
    fn carriage_return_elsewhere_is_kept() {
        assert_eq!(
            lines(b"a\rb\n\rc\nd\r", 10),
            [request("a\rb"), request("\rc"), request("d\r")]
        );
    }

    #[test]
    fn crlf_line_at_the_cap_is_accepted() {
        assert_eq!(
            lines(b"12345\r\nok\n", 5),
            [request("12345"), request("ok")]
        );
        assert_eq!(lines(b"1234\r\n", 5), [request("1234")]);
        assert_eq!(lines(b"123456\r\nok\n", 5), [Line::TooLong, request("ok")]);
        assert_eq!(lines(b"1234\r\r\n", 5), [request("1234\r")]);
        assert_eq!(lines(b"12345\r", 5), [Line::TooLong], "a bare \\r counts");
        assert_eq!(lines(b"12345\rx\n", 5), [Line::TooLong]);
    }

    /// Gives `data`, then fails every read as a timed-out socket does.
    struct FailsAfter(Cursor<Vec<u8>>);

    impl Read for FailsAfter {
        fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
            match self.0.read(buffer)? {
                0 => Err(io::ErrorKind::TimedOut.into()),
                read => Ok(read),
            }
        }
    }

    #[test]
    fn a_carriage_return_at_the_cap_is_too_long_unless_a_newline_follows_even_when_reading_fails() {
        let read = |input: &[u8]| {
            let mut reader = io::BufReader::new(FailsAfter(Cursor::new(input.to_vec())));
            read_line(&mut reader, 5).unwrap()
        };
        assert_eq!(read(b"12345\r\n"), request("12345"), "cap + \\r\\n");
        assert_eq!(read(b"1234\r\n"), request("1234"), "one below + \\r\\n");
        assert_eq!(
            read(b"12345\r"),
            Line::TooLong,
            "cap + \\r, then a failed read"
        );
        assert_eq!(read(b"12345\rx"), Line::TooLong, "cap + \\r + another byte");
        assert_eq!(
            lines(b"12345\r", 5),
            [Line::TooLong],
            "cap + \\r, then the end"
        );
        let error = read_line(
            &mut io::BufReader::new(FailsAfter(Cursor::new(b"12".to_vec()))),
            5,
        );
        assert!(
            error.is_err(),
            "a failure inside the line is still an error"
        );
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
