//! Words: the units a morph moves. A word is a run of non-whitespace as
//! written, so that a renderer can lay it out, plus the form two words are
//! compared by, and whether it carries content.

use std::collections::HashSet;
use std::sync::LazyLock;

/// One word of a text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Word<'a> {
    /// As written, punctuation and all.
    pub text: &'a str,
    /// Byte offsets into the text.
    pub start: usize,
    pub end: usize,
    /// The form words are compared by: the text with punctuation trimmed
    /// from both ends and lowercased. Empty for a word that is only
    /// punctuation, which never anchors.
    pub norm: String,
    /// Whether the word carries content: a non-empty `norm` that is not a
    /// function word. Only content words decide an alignment's coverage.
    pub content: bool,
}

/// Function words, which attach to the content words around them rather
/// than anchoring on their own: aligning them freely would send "the" and
/// "and" to arbitrary places in a long text.
static FUNCTION: LazyLock<HashSet<&'static str>> = LazyLock::new(|| {
    [
        "a", "about", "above", "after", "again", "against", "all", "also", "although", "am", "an",
        "and", "another", "any", "are", "around", "as", "at", "back", "be", "because", "been",
        "before", "being", "below", "between", "both", "but", "by", "can", "could", "did", "do",
        "does", "done", "down", "during", "each", "either", "etc", "even", "ever", "every", "few",
        "for", "from", "further", "had", "has", "have", "having", "he", "her", "here", "his",
        "how", "i", "if", "in", "into", "is", "it", "its", "just", "many", "may", "me", "might",
        "more", "most", "much", "must", "my", "neither", "never", "no", "nor", "not", "now", "of",
        "off", "on", "once", "only", "or", "other", "our", "out", "over", "own", "per", "same",
        "she", "should", "since", "so", "some", "still", "such", "than", "that", "the", "their",
        "them", "then", "there", "these", "they", "this", "those", "though", "through", "to",
        "too", "under", "until", "up", "us", "very", "via", "vs", "was", "we", "well", "were",
        "what", "when", "where", "whether", "which", "while", "who", "whom", "whose", "why",
        "will", "with", "within", "without", "would", "yet", "you", "your",
    ]
    .into_iter()
    .collect()
});

/// Whether `norm` is a function word.
pub fn is_function(norm: &str) -> bool {
    FUNCTION.contains(norm)
}

/// The words of `text`, in order: each run of non-whitespace.
pub fn words(text: &str) -> Vec<Word<'_>> {
    let mut out = Vec::new();
    let mut start = None;
    for (i, ch) in text.char_indices() {
        if ch.is_whitespace() {
            if let Some(s) = start.take() {
                out.push(word(text, s, i));
            }
        } else if start.is_none() {
            start = Some(i);
        }
    }
    if let Some(s) = start {
        out.push(word(text, s, text.len()));
    }
    out
}

fn word(text: &str, start: usize, end: usize) -> Word<'_> {
    let raw = &text[start..end];
    let core = raw.trim_matches(|c: char| !c.is_alphanumeric());
    let norm = core.to_lowercase();
    let content = !norm.is_empty() && !is_function(&norm);
    Word {
        text: raw,
        start,
        end,
        norm,
        content,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_on_whitespace_and_keeps_offsets() {
        let text = "  Had a drink\twith Mark.\n";
        let ws = words(text);
        let texts: Vec<&str> = ws.iter().map(|w| w.text).collect();
        assert_eq!(texts, ["Had", "a", "drink", "with", "Mark."]);
        for w in &ws {
            assert_eq!(&text[w.start..w.end], w.text);
        }
    }

    #[test]
    fn normalizes_and_marks_content() {
        let ws = words("**Metal** `layer_norm()`, 1.9x, --- a Tensor::slice_assign; and");
        let norms: Vec<&str> = ws.iter().map(|w| w.norm.as_str()).collect();
        assert_eq!(
            norms,
            [
                "metal",
                "layer_norm",
                "1.9x",
                "",
                "a",
                "tensor::slice_assign",
                "and"
            ]
        );
        let content: Vec<bool> = ws.iter().map(|w| w.content).collect();
        assert_eq!(content, [true, true, true, false, false, true, false]);
    }

    #[test]
    fn unicode_is_handled() {
        let ws = words("na\u{ef}ve r\u{e9}sum\u{e9}, \u{65e5}\u{672c}\u{8a9e} test");
        let norms: Vec<&str> = ws.iter().map(|w| w.norm.as_str()).collect();
        assert_eq!(
            norms,
            [
                "na\u{ef}ve",
                "r\u{e9}sum\u{e9}",
                "\u{65e5}\u{672c}\u{8a9e}",
                "test"
            ]
        );
    }
}
