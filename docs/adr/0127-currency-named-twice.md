# 0127. A currency named twice is said once

- Status: Accepted
- Date: 2026-12-29

## Context

People write a currency both as a sign and as a word: "€21 Mio. Euro", "$5 USD", "$5 mill. de
dólares". Read one by one, the currency is said twice. A sign can also belong to a longer one:
`US$`, `A$` and `R$` are not a plain dollar.

## Decision

- After an amount that already says its currency, the same currency named again is dropped: a word, a
  code or a sign, with or without a short scale and the linking word of the language
  (`Latin::scale_links`: "de", "di", "d'"). The first name may stand before the number or after it
  ("1 000 000 € d'euros", "5 M€ d'euros").
- Only a currency is dropped (`Noun::is_currency`). In "10 h d'heures supplémentaires" both words are
  meant.
- French "10 £ de livres", "£10 de livres" and "2 k£ de livres" keep both words, because "livres" may
  be books (`Latin::homonyms`). After a round million or a scale the "de" belongs to the number, so
  "1 000 000 £ de livres" and "5 M£ de livres" are said once.
- When the second name is a fuller name of the first, the fuller one is said: "$5 Mio. US-Dollar" is
  "fünf Millionen US-Dollar".
- Nothing is dropped for another currency, over a line break or a tab, for a part of a compound
  ("Euro-Anleihen"), or for a sign that belongs to the next number ("€5 €6").
- In German a sign glued to a letter before it leaves the number as written, with or without a space
  after the sign: "US$ 5" as "US$5".

There is one shared rule, `said_once`, over `named_again`. A language adds data only: its linking words,
and the names that also mean another thing. A language's own rule for an amount, such as `R$` in
Portuguese (`pt::real`), calls it too.

## Options considered

- **Read `US$` as a currency of its own.** It lost because the glued shape "US$5" stays as written,
  and the two spellings of one amount would then be read differently.

## Consequences

- An amount before a scale word written out stays as written whole ("€5 millions d'euros"), so the
  rule does not apply there. The owner accepted this limit on 2026-12-29.
- A new language must fill `scale_links`, or the currency after its linking word is said twice.
- A new rule that says an amount by itself must call `said_once`.

## Code

- `crates/toolcrab_tts/src/prepare/expand/mod.rs`: `said_once`, `named_again`, `named`,
  `Noun::is_currency`, `Latin::scale_links`, `Latin::homonyms`.
- `crates/toolcrab_tts/src/prepare/expand/de.rs`: `sign_first`.
- `crates/toolcrab_tts/src/prepare/expand/pt.rs`: `real`.
