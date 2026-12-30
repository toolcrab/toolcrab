//! The answer in a model's output, shared by all models: thought channels removed, cut at the end
//! of the turn, no template markers, trimmed.

use crate::model::{CHANNEL_CLOSE, CHANNEL_OPEN, MARKERS, TURN_CLOSE, TURN_OPEN};

/// The answer in `raw`, the whole output of the model.
pub fn clean(raw: &str) -> String {
    visible(raw).trim_end().to_owned()
}

/// The answer so far in `raw`, an output that may still grow: as [`clean`], but not trimmed at the
/// end. An unterminated thought channel hides the rest.
fn visible(raw: &str) -> String {
    let end = [TURN_CLOSE, TURN_OPEN]
        .iter()
        .filter_map(|marker| raw.find(marker))
        .min()
        .unwrap_or(raw.len());
    let mut rest = &raw[..end];
    let mut out = String::with_capacity(rest.len());
    while let Some(open) = rest.find(CHANNEL_OPEN) {
        out.push_str(&rest[..open]);
        let thought = &rest[open + CHANNEL_OPEN.len()..];
        rest = match thought.find(CHANNEL_CLOSE) {
            Some(close) => &thought[close + CHANNEL_CLOSE.len()..],
            None => "",
        };
    }
    out.push_str(rest);
    for marker in MARKERS {
        if out.contains(marker) {
            out = out.replace(marker, "");
        }
    }
    out.trim_start().to_owned()
}

/// `raw` without a trailing start of a marker the model has not finished writing.
fn settled(raw: &str) -> &str {
    let Some(lt) = raw.rfind('<') else {
        return raw;
    };
    let tail = &raw[lt..];
    if MARKERS
        .iter()
        .any(|marker| marker.len() > tail.len() && marker.starts_with(tail))
    {
        &raw[..lt]
    } else {
        raw
    }
}

/// Turns the pieces of a growing output into the growing answer.
#[derive(Debug, Default)]
pub(crate) struct Stream {
    raw: String,
    shown: String,
}

impl Stream {
    /// Adds `piece` of the output; returns the text the answer grew by, if any.
    pub(crate) fn push(&mut self, piece: &str) -> Option<String> {
        self.raw.push_str(piece);
        let now = visible(settled(&self.raw));
        if now.len() > self.shown.len() && now.starts_with(&self.shown) {
            let grown = now[self.shown.len()..].to_owned();
            self.shown = now;
            Some(grown)
        } else {
            None
        }
    }

    /// The answer of the whole output so far.
    pub(crate) fn answer(&self) -> String {
        clean(&self.raw)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_text_is_trimmed() {
        assert_eq!(clean("  Hello, world.\n\n"), "Hello, world.");
        assert_eq!(clean(""), "");
        assert_eq!(clean(" \n "), "");
    }

    #[test]
    fn a_thought_channel_at_the_start_is_removed() {
        assert_eq!(clean("<|channel>thought\n<channel|>Answer."), "Answer.");
        assert_eq!(
            clean("<|channel>thought\nLet me think.\n<channel|>\nAnswer."),
            "Answer."
        );
    }

    #[test]
    fn a_thought_channel_in_the_middle_is_removed() {
        assert_eq!(
            clean("First.<|channel>thought\nhmm<channel|> Second."),
            "First. Second."
        );
        assert_eq!(
            clean("a<|channel>x<channel|>b<|channel>y<channel|>c"),
            "abc"
        );
    }

    #[test]
    fn an_unterminated_thought_hides_the_rest() {
        assert_eq!(clean("Answer.<|channel>thought\nstill thinking"), "Answer.");
        assert_eq!(clean("<|channel>thought\nall thoughts"), "");
    }

    #[test]
    fn the_answer_ends_at_the_end_of_the_turn() {
        assert_eq!(clean("Answer.<turn|>\n<|turn>user\nmore"), "Answer.");
        assert_eq!(clean("Answer.<|turn>model\nagain"), "Answer.");
    }

    #[test]
    fn stray_markers_are_removed() {
        assert_eq!(clean("<bos>Answer<channel|>."), "Answer.");
        assert_eq!(clean("<channel|><channel|>"), "");
    }

    #[test]
    fn text_that_looks_like_markup_stays() {
        assert_eq!(
            clean("Use <b>bold</b> and a < b."),
            "Use <b>bold</b> and a < b."
        );
        assert_eq!(clean("<|chan"), "<|chan");
    }

    fn streamed(pieces: &[&str]) -> (String, String) {
        let mut stream = Stream::default();
        let shown: String = pieces.iter().filter_map(|p| stream.push(p)).collect();
        (shown, stream.answer())
    }

    #[test]
    fn the_stream_shows_only_the_answer() {
        let (shown, answer) = streamed(&[
            "<|channel>",
            "thought\n",
            "thinking",
            "<channel|>",
            "\nHel",
            "lo",
            " there.",
            "\n",
        ]);
        assert_eq!(shown, "Hello there.\n");
        assert_eq!(answer, "Hello there.");
    }

    #[test]
    fn the_stream_waits_for_a_marker_written_in_pieces() {
        let mut stream = Stream::default();
        assert_eq!(stream.push("Hi"), Some("Hi".into()));
        assert_eq!(stream.push("<|chan"), None);
        assert_eq!(stream.push("nel>thought"), None);
        assert_eq!(stream.push("<channel|>!"), Some("!".into()));
        assert_eq!(stream.answer(), "Hi!");
    }

    #[test]
    fn the_stream_stops_at_the_end_of_the_turn() {
        let (shown, answer) = streamed(&["Done.", "<turn|>", "more"]);
        assert_eq!(shown, "Done.");
        assert_eq!(answer, "Done.");
    }

    #[test]
    fn a_lone_angle_bracket_is_shown_once_the_text_goes_on() {
        let mut stream = Stream::default();
        assert_eq!(stream.push("a <"), Some("a ".into()));
        assert_eq!(stream.push(" b"), Some("< b".into()));
    }
}
