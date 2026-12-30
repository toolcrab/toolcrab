# 0115. Known limit: a German short form can join two Spanish sentences

- Status: Accepted
- Date: 2026-12-29

## Context

Read aloud splits a text into sentences at dots. Each language has a table of short forms after
which a sentence goes on. The tables are tried on every text, because the language of a short
sentence is a guess. The German table holds "h" and "min", so it goes on after "2 h." where Spanish
ends a sentence.

"Son 2 h. Vale 5 euros." is therefore one sentence. With the Spanish table alone it is two.

The words do not change. Each part gets its language before any join, and a joined text that is not
surely German stays as written. In the example both parts are also as written with the Spanish table
alone. What is lost is the cut between the two sentences.

## Decision

The join stays. The owner accepted this limit on 2026-12-28.

It is not fixed now because no measured bar tells the wrong joins from the right ones. We compared
how surely the detector prefers a language on 22 German and 18 foreign joined texts:

- on real German, another language beats German by up to 0.58 ("Rabatt ca. 10 Prozent.");
- on real Spanish and French, the right language beats German by as little as 0.22 to 0.37.

The ranges overlap. A bar that drops the Spanish join would also cut German inside a sentence, as in
"am 8. | Dezember". That is worse than a missing cut.

The proper fix is a surer language for short texts: a detector that separates the two groups, or the
language of the text around the sentence as evidence. Then a German join is dropped where the text
is surely not German.

## Consequences

- Two short Spanish sentences around "h." or "min." can be read as one.
- We look again when the language detector is replaced or updated, or when a user hears the missing
  pause. The measure: on joined texts, the scores of German and of the other languages no longer
  overlap.

## Code

- `crates/toolcrab_tts/src/prepare/mod.rs`: `table_pass`, test `each_table_joins_on_its_own`.
- `crates/toolcrab_tts/src/prepare/expand/de.rs`: `JOINS`.
