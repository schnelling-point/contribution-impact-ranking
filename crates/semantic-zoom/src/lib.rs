//! Texts at several lengths, and the alignment between adjacent lengths
//! that lets a renderer morph one into the next: the words the two share
//! stay where they are, and the rest fade in or out.
//!
//! A [`Ladder`] is the rungs of one item, shortest first, each with the zoom
//! value it rests at, and an [`Alignment`] for each adjacent pair. An
//! alignment is a longest common subsequence over the content words of the
//! two texts, with function words attached inside the gaps between content
//! anchors, and the share of the shorter text's content words that found an
//! anchor. Coverage of 1.0 means the shorter text is, in content words and
//! in order, inside the longer one; 0.0 means the two share nothing and a
//! renderer can only crossfade.
//!
//! Nothing here reads files, calls anything or knows what the texts are
//! about. With the `serde` feature the types serialize; with `cli`, the
//! `semantic-zoom` binary runs `check` and `prefix` for scripts in other languages.

pub mod align;
pub mod ladder;
pub mod words;

pub use align::{Alignment, align, align_words};
pub use ladder::{Bracket, Ladder, Rung, prefix};
pub use words::{Word, words};
