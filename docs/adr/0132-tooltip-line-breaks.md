# 0132. Tooltips break Korean at spaces and keep a key hint whole

- Status: Accepted
- Date: 2026-12-29

## Context

Tooltip texts are broken into lines by our own code, because gpui-component draws a tooltip without a
width limit. The code has to know where each script may break. Chinese and Japanese have no spaces and
break between characters. Korean characters are as wide as those, but Korean separates its words with
spaces, and a break inside a word reads badly.

## Decision

- No line breaks beside a Hangul character, so Korean breaks at spaces, like CSS
  `word-break: keep-all`. This also holds between Hangul and a Chinese character (Hanja) or Latin, so
  a particle stays with its word.
- A word wider than a line is cut inside, in every script (`split_wide`): after a separator such as
  `/` or `-` if one fits, else at the last character that fits.
- That cut goes inside a key hint such as `(⌘P)`, between the hint and the character before it, or
  before closing punctuation only when nothing else fits.

## Options considered

- **Break between any two Hangul characters, as in Chinese and Japanese.** This was the old
  behaviour. It fills each line to the last character, but Korean separates its words with spaces,
  and a break inside a word reads badly.

## Consequences

- Chinese and Japanese lines still fill up to the last character.
- The app has no Korean locale. The rule matters for Korean in dynamic text, such as names.
- Korean written in decomposed letters is measured and cut by letter, so a word wider than a line can
  be cut inside a syllable. The owner accepted this limit on 2026-12-29.

## Code

- `crates/toolcrab_ui/src/tooltip.rs`: `atoms`, `split_wide`, `may_break`, `hangul`.
