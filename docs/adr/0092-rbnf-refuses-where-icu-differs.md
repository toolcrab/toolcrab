# 0092. The number-rule reader refuses rules it could read unlike ICU

- Status: Accepted
- Date: 2026-12-28

## Context

`rbnf.rs` reads the number rules of Unicode CLDR. Its contract is that the words equal those of ICU
for the shipped rules but one (10^9 in `pt-PT`, [0126](0126-portuguese-number-words.md)), and that a
language with an unsupported construct is rejected whole ([ARCHITECTURE.md, section
8](../../ARCHITECTURE.md#8-dictation-speech-and-text-models), "Numbers from CLDR rules"). In a few
places ICU behaves in a way that a plain reader would not copy.

## Decision

The loader returns an error for a rule in these cases:

- The rule has a plural and its quotient can pass 2^31. ICU picks the plural form of the quotient
  cut to 32 bits.
- White space after the rule's colon that Rust's ASCII trim does not cover. ICU skips
  `Pattern_White_Space` there, a larger set.
- The base value is 10^15 or more and is not a power of the radix up to 10^18. ICU finds the
  exponent in floating point, which goes wrong for other base values this large.

## Consequences

- A CLDR update that uses one of these forms fails the tests and does not give wrong words.
- To support such a rule, copy ICU's behaviour first and compare the words with ICU.

## Code

- `crates/toolcrab_tts/src/prepare/expand/rbnf.rs`: `check`, `rule`.
