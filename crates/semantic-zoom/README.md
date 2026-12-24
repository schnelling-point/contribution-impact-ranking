# semantic-zoom

Texts at several lengths, and the word alignment between adjacent lengths
that lets a renderer morph one into the next.

A list of items can be pinched like a photo. Zoomed out, each item is a
title; zooming in, the title grows into a line, a sentence, a paragraph.
Nothing is generated during the gesture: each item carries a ladder of
stored texts, and the gesture only picks the two rungs that bracket the
zoom value and lays them out. The words the two rungs share stay where
they are, and the rest fade in or out between them.

This crate is the part that knows nothing about where the texts come from:

- `words`: a text split into words, each marked content or function.
- `align(short, long)`: which words of a shorter text are the same word in
  a longer one, as index pairs in order, and the share of the shorter
  text's content words that found a place (its coverage, 0 to 1). Content
  words are aligned by longest common subsequence, taking the earliest
  occurrence in the longer text when a word repeats; function words are
  aligned only inside the gap between two anchored content words, and
  take the occurrence next to the content word that follows, so "the"
  attaches to the content beside it instead of flying across the text.
- `Ladder`: an item's rungs sorted by zoom value, with the alignment of
  each rung into the next, and `bracket(z)` for the two rungs around a
  zoom value.
- `prefix(text, lengths)`: the first n words for each length, a ladder
  that is nested by construction, for an item that has no written rungs.

With the `serde` feature the types serialize. With the `cli` feature the
`semantic-zoom` binary runs `check SHORT LONG` and `prefix FILE N,N,...`
and prints JSON, for scripts in other languages.

The fixtures in `tests/fixtures/pairs.json` are pairs of texts with their
expected anchors and coverage, so another implementation can be checked
against the same cases.

The first consumer is the report page of
[contribution-impact-ranking](https://github.com/schnelling-point/contribution-impact-ranking),
whose design note for the zoom is `docs/semantic-zoom.md` there.

Licensed under MIT or Apache-2.0, at your option.
