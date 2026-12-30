# 0110. The typo check tries an edit only at the first letter that differs

- Status: Accepted
- Date: 2026-12-28

## Context

The launcher forgives one typo in a query word: one wrong, extra, missing or swapped letter. The
query word may also be only the start of a word of the title. The check runs for each word of a
title or a file name, so it must be cheap.

The general way to compare two words with typos is a table of edit distances. For one typo it does
more work than the question needs.

## Decision

`starts_with_one_typo` walks both words together to the first letter that differs. It tries the
edit only there:

| Typo in the query | What must agree after it |
| --- | --- |
| Extra letter | The query after its letter, with the word from its own letter on |
| Wrong letter | Both after their letters |
| Missing letter | The query from its letter on, with the word after its letter |
| Swapped letters | Both after the two letters, which must be the same two in the other order |

"Agree" means that the rest of the word starts with the rest of the query.

One place is enough, because the edit can always be placed at the first letter that differs:

- A wrong letter and two swapped letters make the first difference themselves.
- An extra or a missing letter can show later than it was typed, but only inside a run of the same
  letter. In `firefoxx` it does not matter which `x` is the extra one.

So what follows the edit must agree, and a second difference means a second typo.

## Consequences

- The check needs one walk and at most four comparisons of the rest. It allocates nothing.
- The method holds for one typo only. Two typos would need another method.
- The function is also true for a query with no typo at all. The callers of `has_one_typo` look for
  an exact match first.

## Code

- `toolcrab_launcher/src/service/score.rs`: `starts_with_one_typo`, `has_one_typo`; tests
  `each_kind_of_typo_at_the_first_a_middle_and_the_last_letter`,
  `a_typo_is_forgiven_in_the_start_of_a_word`,
  `a_typo_needs_four_letters_and_there_may_be_only_one`.
