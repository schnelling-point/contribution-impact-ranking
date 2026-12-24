//! The alignment of a shorter text into a longer one: which words of the
//! two are the same word, so that a morph can keep them in place.
//!
//! Content words are aligned first, by longest common subsequence over
//! their normalized forms, so that every anchor keeps the order of both
//! texts. Function words are then aligned the same way, but only inside
//! the gap between two neighbouring content anchors, so "the" attaches to
//! the content it sits beside instead of flying to another "the" far away.

use crate::words::{Word, words};

/// Above this many cells the quadratic subsequence is replaced by a greedy
/// scan, which is exact when the shorter text really is inside the longer
/// one and otherwise finds fewer anchors.
const MAX_CELLS: usize = 25_000_000;

/// How a shorter text sits inside a longer one.
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Alignment {
    /// Pairs of word indices, (shorter, longer), increasing on both sides:
    /// the words that stay in place during a morph.
    pub anchors: Vec<(usize, usize)>,
    /// The share of the shorter text's content words that have an anchor,
    /// in [0, 1]. When the shorter text has no content words, the share of
    /// its words that are more than punctuation; 1.0 for a text with
    /// nothing to anchor.
    pub coverage: f64,
    /// How many words each text has.
    pub short_words: usize,
    pub long_words: usize,
}

/// Align `short` into `long`.
pub fn align(short: &str, long: &str) -> Alignment {
    align_words(&words(short), &words(long))
}

/// Align two texts already split into words.
pub fn align_words(short: &[Word], long: &[Word]) -> Alignment {
    let content_short: Vec<usize> = (0..short.len()).filter(|&i| short[i].content).collect();
    let content_long: Vec<usize> = (0..long.len()).filter(|&j| long[j].content).collect();
    let a: Vec<&str> = content_short
        .iter()
        .map(|&i| short[i].norm.as_str())
        .collect();
    let b: Vec<&str> = content_long
        .iter()
        .map(|&j| long[j].norm.as_str())
        .collect();
    let mut anchors: Vec<(usize, usize)> = lcs(&a, &b)
        .into_iter()
        .map(|(x, y)| (content_short[x], content_long[y]))
        .collect();
    let matched = anchors.len();

    // Function words, gap by gap. A gap runs from one content anchor to the
    // next, with the text's ends as the outer bounds.
    let mut bounds: Vec<(isize, isize)> = Vec::with_capacity(anchors.len() + 2);
    bounds.push((-1, -1));
    bounds.extend(anchors.iter().map(|&(i, j)| (i as isize, j as isize)));
    bounds.push((short.len() as isize, long.len() as isize));
    for pair in bounds.windows(2) {
        let ((i0, j0), (i1, j1)) = (pair[0], pair[1]);
        let gap_short: Vec<usize> = ((i0 + 1) as usize..i1 as usize)
            .filter(|&i| !short[i].content && !short[i].norm.is_empty())
            .collect();
        if gap_short.is_empty() {
            continue;
        }
        let gap_long: Vec<usize> = ((j0 + 1) as usize..j1 as usize)
            .filter(|&j| !long[j].content && !long[j].norm.is_empty())
            .collect();
        if gap_long.is_empty() {
            continue;
        }
        // Within its gap a function word takes the latest matching
        // occurrence, the one next to the content word that follows,
        // which is usually the word it belongs to ("the" with "cache").
        let a: Vec<&str> = gap_short.iter().map(|&i| short[i].norm.as_str()).collect();
        let b: Vec<&str> = gap_long.iter().map(|&j| long[j].norm.as_str()).collect();
        anchors.extend(
            lcs_from_end(&a, &b)
                .into_iter()
                .map(|(x, y)| (gap_short[x], gap_long[y])),
        );
    }
    anchors.sort_unstable();

    let coverage = if !content_short.is_empty() {
        matched as f64 / content_short.len() as f64
    } else {
        // A text of function words alone: the share of its words that
        // could anchor, which leaves out words that are only punctuation.
        let able = short.iter().filter(|w| !w.norm.is_empty()).count();
        if able == 0 {
            1.0
        } else {
            anchors.len() as f64 / able as f64
        }
    };
    Alignment {
        anchors,
        coverage,
        short_words: short.len(),
        long_words: long.len(),
    }
}

/// A longest common subsequence of `a` and `b`, as index pairs in order:
/// among the longest, the one whose matches come earliest in `b`. Ties
/// are broken the same way every time, so the same texts give the same
/// anchors.
fn lcs(a: &[&str], b: &[&str]) -> Vec<(usize, usize)> {
    let (n, m) = (a.len(), b.len());
    if n == 0 || m == 0 {
        return Vec::new();
    }
    if n.saturating_mul(m) > MAX_CELLS {
        return greedy(a, b);
    }
    // dp[i][j] is the length of the longest common subsequence of a[i..]
    // and b[j..]. Walking forward from the start, taking a match as soon
    // as one keeps that length, picks, among the longest subsequences,
    // the one whose matches come earliest in `b`: a word that `b` repeats
    // anchors to its first occurrence, which is where a morph should send
    // it.
    let w = m + 1;
    let mut dp = vec![0u32; (n + 1) * w];
    for i in (0..n).rev() {
        for j in (0..m).rev() {
            dp[i * w + j] = if a[i] == b[j] {
                dp[(i + 1) * w + j + 1] + 1
            } else {
                dp[(i + 1) * w + j].max(dp[i * w + j + 1])
            };
        }
    }
    let mut pairs = Vec::with_capacity(dp[0] as usize);
    let (mut i, mut j) = (0, 0);
    while i < n && j < m {
        if a[i] == b[j] {
            pairs.push((i, j));
            i += 1;
            j += 1;
        } else if dp[(i + 1) * w + j] == dp[i * w + j] {
            i += 1;
        } else {
            j += 1;
        }
    }
    pairs
}

/// A longest common subsequence whose matches come latest in `b`: `lcs`
/// run from the ends of both texts.
fn lcs_from_end(a: &[&str], b: &[&str]) -> Vec<(usize, usize)> {
    let ra: Vec<&str> = a.iter().rev().copied().collect();
    let rb: Vec<&str> = b.iter().rev().copied().collect();
    let mut pairs: Vec<(usize, usize)> = lcs(&ra, &rb)
        .into_iter()
        .map(|(x, y)| (a.len() - 1 - x, b.len() - 1 - y))
        .collect();
    pairs.reverse();
    pairs
}

/// Each word of `a` matched to the first later occurrence in `b`.
fn greedy(a: &[&str], b: &[&str]) -> Vec<(usize, usize)> {
    let mut pairs = Vec::new();
    let mut j = 0;
    for (i, x) in a.iter().enumerate() {
        if let Some(k) = b[j..].iter().position(|y| y == x) {
            pairs.push((i, j + k));
            j += k + 1;
        }
    }
    pairs
}

#[cfg(test)]
mod tests {
    use super::*;

    fn anchors(short: &str, long: &str) -> Vec<(usize, usize)> {
        align(short, long).anchors
    }

    #[test]
    fn a_repeated_word_anchors_to_its_first_occurrence() {
        // The gist repeats the line's last word; the morph sends the word
        // to the first copy, which continues the line, not the later one.
        let got = anchors(
            "MLP instead of SiLU",
            "MLP instead of SiLU, matching gemma3.rs, since hardcoded SiLU degraded output.",
        );
        assert_eq!(got, [(0, 0), (1, 1), (2, 2), (3, 3)]);
        let got = anchors(
            "speech model",
            "speech model to Candle as a foundation model",
        );
        assert_eq!(got, [(0, 0), (1, 1)]);
    }

    #[test]
    fn nested_text_is_fully_covered() {
        let a = align(
            "drink with Mark",
            "Had a drink with Mark and talked about a reunion.",
        );
        assert_eq!(a.anchors, [(0, 2), (1, 3), (2, 4)]);
        assert_eq!(a.coverage, 1.0);
        assert_eq!((a.short_words, a.long_words), (3, 10));
    }

    #[test]
    fn order_is_kept_and_reordered_words_cost_coverage() {
        let a = align("KV cache growable", "a growable KV cache");
        assert_eq!(a.anchors, [(0, 2), (1, 3)]);
        assert!((a.coverage - 2.0 / 3.0).abs() < 1e-12);
    }

    #[test]
    fn function_words_stay_in_their_gap() {
        // "the" before "cache" must not fly to the "the" after it.
        let a = align("the cache", "we flush the buffer and the cache");
        assert_eq!(a.anchors, [(0, 5), (1, 6)]);
    }

    #[test]
    fn nothing_shared_is_zero() {
        let a = align("Metal buffer pool", "CPU matmul speedup");
        assert!(a.anchors.is_empty());
        assert_eq!(a.coverage, 0.0);
    }

    #[test]
    fn function_words_only_fall_back_to_all_words() {
        let a = align(
            "to be or not to be",
            "to be, or not to be, that is the question",
        );
        assert_eq!(a.anchors, [(0, 0), (1, 1), (2, 2), (3, 3), (4, 4), (5, 5)]);
        assert_eq!(a.coverage, 1.0);
        // A dash alone is a word that can't anchor, and doesn't count.
        let a = align(
            "to be - or not to be",
            "to be - or not to be, that is the question",
        );
        assert_eq!(a.anchors.len(), 6);
        assert_eq!(a.coverage, 1.0);
        assert_eq!(align("- -", "- - -").coverage, 1.0);
    }

    #[test]
    fn empty_texts() {
        assert_eq!(align("", "anything").coverage, 1.0);
        assert_eq!(align("something", "").coverage, 0.0);
        assert!(anchors("", "").is_empty());
    }

    #[test]
    fn punctuation_and_case_do_not_matter() {
        let a = align(
            "Fix layer_norm backward",
            "fix: `layer_norm` Backward pass.",
        );
        assert_eq!(a.anchors, [(0, 0), (1, 1), (2, 2)]);
        assert_eq!(a.coverage, 1.0);
    }

    #[test]
    fn greedy_agrees_with_lcs_on_nested_text() {
        let a = ["x", "y", "z"];
        let b = ["q", "x", "q", "y", "z", "q"];
        assert_eq!(greedy(&a, &b), lcs(&a, &b));
    }
}
