# 0103. Numbers become words only when their reading is sure

- Status: Accepted
- Date: 2026-12-28

## Context

Before synthesis, `toolcrab_tts::prepare` writes numbers as words. A wrong word is worse than
digits, which the model can read itself. The language of a short sentence is a guess, and the same
digits can be a price, a phone number, a year or a count. The full rules, the evidence rule E1 and
the known ceilings are in [ARCHITECTURE.md, section
8](../../ARCHITECTURE.md#8-dictation-speech-and-text-models). This record keeps the reasons behind
single branches.

## Decision

Language:

- A wrong language for a short sentence is acceptable only where no number can be said in it.
- Short English with a digit that the detector gives to a language outside the seven becomes
  `Other`, so the model reads it as written.
- Parts that a join table joins at a dot are one sentence: German, or `Other` when the joined text
  or a part with a number is not surely German. With a default that is not Latin, a short German
  part alone is taken for English, and then there is no join.
- In `goes_on`, digits before a dot are no ordinal after `:` or `,` (a time or a decimal) or after
  a letter (a code).

Ambiguous shapes:

- Money with more than two decimals stays as written: it may use the group mark of another country
  ("12,505 €").
- A year that a language leaves to the model (`written_years`) stays in digits even when a noun may
  make it a count ("dal 2026 lavoro"). Digits are safe in both readings.
- Numbers with only spaces between them that are no valid phone stay as written: they are a phone
  of another shape or a list.

Grammar:

- In Russian and Ukrainian, a written-out noun makes the number genitive only when the noun is in
  its genitive form ("с 2 минуты" is not).
- In the Romance languages, a decimal before a masculine noun takes the words of the bare number
  ("uno coma cinco metros").
- Minutes after an ordinal hour stay nominative ("до вісімнадцятої тридцять").

## Consequences

- Some numbers that a person could read stay as digits. That is the intended failure.
- A new rule that cannot decide returns the token as written; it does not guess.

## Code

- `crates/toolcrab_tts/src/prepare/language.rs`: tests `short_sentences_alone`,
  `unsure_latin_falls_back`.
- `crates/toolcrab_tts/src/prepare/mod.rs`: test
  `sentences_go_on_only_where_a_join_table_says`.
- `crates/toolcrab_tts/src/prepare/split.rs`: `goes_on`.
- `crates/toolcrab_tts/src/prepare/expand/mod.rs`: `number`.
- `crates/toolcrab_tts/src/prepare/expand/romance.rs`: `amount`, `amount_at`, `phone`.
- `crates/toolcrab_tts/src/prepare/expand/slavic.rs`: `say`.
