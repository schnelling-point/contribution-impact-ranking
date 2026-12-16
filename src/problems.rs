//! Problems: groups of open issues that report the same problem, so that a
//! pull request that closes three reports of one problem solves one
//! problem, and one that closes three unrelated issues solves three.
//!
//! Two issues are one problem when they share a fix and their titles share
//! a word that is rare among the titles of open issues: "Vulkan support"
//! and "Vulkan accelerator backend" share `vulkan`, which few of Candle's
//! issue titles contain. A common word ("cuda", "support") only says that
//! two issues are in the same area, and one fix can close issues that are
//! different problems. Among only a few titles, counts can't tell a common
//! word from a rare one, so words that any issue's title might use ("the",
//! "fails", "error") are never rare.

use std::collections::{BTreeMap, BTreeSet};

use serde::Serialize;

/// A word is rare when at most one title in this many contains it...
const RARE_ONE_IN: usize = 100;
/// ...or, among few titles, when at most this many titles contain it.
const RARE_AT_LEAST: usize = 3;

/// Words that an issue's title might use whatever it is about. They are
/// never rare.
const COMMON: &[&str] = &[
    "a",
    "add",
    "an",
    "and",
    "are",
    "as",
    "at",
    "be",
    "bug",
    "but",
    "by",
    "can",
    "cannot",
    "crash",
    "crashes",
    "doesn",
    "does",
    "don",
    "error",
    "errors",
    "fail",
    "failed",
    "fails",
    "failure",
    "feature",
    "fix",
    "for",
    "from",
    "how",
    "if",
    "in",
    "into",
    "is",
    "issue",
    "it",
    "its",
    "new",
    "no",
    "not",
    "of",
    "on",
    "or",
    "panic",
    "panics",
    "request",
    "support",
    "t",
    "the",
    "to",
    "use",
    "using",
    "when",
    "with",
    "without",
    "work",
    "working",
    "works",
    "wrong",
    "all",
    "any",
    "could",
    "different",
    "first",
    "gives",
    "good",
    "like",
    "there",
    "way",
    "yet",
];

/// Two titles are alike when they share this many rare words. One shared
/// word joins issues only when they also share a fix (see [`group`]);
/// without a fix to go on, one word ("path", "over") is chance.
const ALIKE_WORDS: usize = 2;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Problem {
    /// The problem's issues, by number.
    pub issues: Vec<u64>,
    /// The rare words that joined the issues into one problem. Each is in
    /// the titles of two of the issues that share a fix. Empty for a
    /// problem of one issue.
    pub words: Vec<String>,
}

/// The words of a title: its runs of ASCII letters and digits, in
/// lowercase, except runs that are only digits. `_` splits an identifier,
/// so `arg_sort_last_dim` contains the word `sort`.
pub fn words(title: &str) -> BTreeSet<String> {
    title
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|word| !word.is_empty() && !word.bytes().all(|b| b.is_ascii_digit()))
        .map(str::to_ascii_lowercase)
        .collect()
}

/// Groups `issues`, given as (number, title, the changes that fix it),
/// into problems, ordered by each problem's first issue. `titles` are the
/// titles of every open issue, which decide which words are rare.
pub fn group<'a>(
    issues: &[(u64, &str, Vec<u64>)],
    titles: impl IntoIterator<Item = &'a str>,
) -> Vec<Problem> {
    let mut held: BTreeMap<String, usize> = BTreeMap::new();
    let mut count = 0;
    for title in titles {
        count += 1;
        for word in words(title) {
            *held.entry(word).or_default() += 1;
        }
    }
    let rare = RARE_AT_LEAST.max(count / RARE_ONE_IN);
    let rare_words: Vec<BTreeSet<String>> = issues
        .iter()
        .map(|(_, title, _)| {
            words(title)
                .into_iter()
                .filter(|word| !COMMON.contains(&word.as_str()))
                .filter(|word| held.get(word).is_none_or(|&n| n <= rare))
                .collect()
        })
        .collect();

    // Join issues that share a fix and a rare word.
    let mut root: Vec<usize> = (0..issues.len()).collect();
    fn find(root: &mut [usize], i: usize) -> usize {
        let mut at = i;
        while root[at] != at {
            root[at] = root[root[at]];
            at = root[at];
        }
        at
    }
    let mut why: BTreeMap<usize, BTreeSet<String>> = BTreeMap::new();
    for i in 0..issues.len() {
        for j in i + 1..issues.len() {
            if !issues[i].2.iter().any(|fix| issues[j].2.contains(fix)) {
                continue;
            }
            let shared: BTreeSet<String> = rare_words[i]
                .intersection(&rare_words[j])
                .cloned()
                .collect();
            if shared.is_empty() {
                continue;
            }
            let (a, b) = (find(&mut root, i), find(&mut root, j));
            let mut words = why.remove(&a).unwrap_or_default();
            words.extend(why.remove(&b).unwrap_or_default());
            words.extend(shared);
            root[b] = a;
            why.insert(a, words);
        }
    }

    let mut problems: Vec<Problem> = Vec::new();
    let mut at: BTreeMap<usize, usize> = BTreeMap::new();
    for (i, (number, _, _)) in issues.iter().enumerate() {
        let r = find(&mut root, i);
        let p = *at.entry(r).or_insert_with(|| {
            problems.push(Problem {
                issues: Vec::new(),
                words: why.get(&r).into_iter().flatten().cloned().collect(),
            });
            problems.len() - 1
        });
        problems[p].issues.push(*number);
    }
    problems
}

/// Pairs of `issues`, given as (number, title), whose titles share at
/// least [`ALIKE_WORDS`] rare words, with the words they share: issues
/// that may report the same thing though no pull request fixes both.
/// `titles` are the titles of every open issue, which decide which words
/// are rare. Each pair comes once, lower number first, in order.
pub fn alike<'a>(
    issues: &[(u64, &str)],
    titles: impl IntoIterator<Item = &'a str>,
) -> Vec<(u64, u64, Vec<String>)> {
    let mut held: BTreeMap<String, usize> = BTreeMap::new();
    let mut count = 0;
    for title in titles {
        count += 1;
        for word in words(title) {
            *held.entry(word).or_default() += 1;
        }
    }
    let rare = RARE_AT_LEAST.max(count / RARE_ONE_IN);
    let rare_words: Vec<BTreeSet<String>> = issues
        .iter()
        .map(|(_, title)| {
            words(title)
                .into_iter()
                .filter(|word| !COMMON.contains(&word.as_str()))
                .filter(|word| held.get(word).is_none_or(|&n| n <= rare))
                .collect()
        })
        .collect();
    let mut pairs = Vec::new();
    for i in 0..issues.len() {
        for j in i + 1..issues.len() {
            let shared: Vec<String> = rare_words[i]
                .intersection(&rare_words[j])
                .cloned()
                .collect();
            if shared.len() >= ALIKE_WORDS {
                let (a, b) = (issues[i].0, issues[j].0);
                pairs.push((a.min(b), a.max(b), shared));
            }
        }
    }
    pairs.sort();
    pairs
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Titles of other open issues, so that `cuda` and `slice` are common,
    /// along with the filler words `thing`, `other` and `misbehaves`.
    fn others() -> Vec<String> {
        (0..400)
            .map(|i| match i % 4 {
                0 => format!("cuda issue on {i}"),
                1 => format!("support for thing {i}"),
                2 => format!("slice {i} misbehaves"),
                _ => format!("other {i}"),
            })
            .collect()
    }

    fn grouped(issues: &[(u64, &str, Vec<u64>)]) -> Vec<Problem> {
        let others = others();
        let titles = issues
            .iter()
            .map(|(_, title, _)| *title)
            .chain(others.iter().map(String::as_str));
        group(issues, titles)
    }

    #[test]
    fn issues_sharing_a_fix_and_a_rare_word_are_one_problem() {
        let issues = [
            (1810, "Vulkan support", vec![4110]),
            (3272, "Added support for Vulkan, any interest?", vec![4110]),
            (
                3985,
                "Vulkan accelerator backend (Device::Vulkan)",
                vec![4110],
            ),
            (2181, "`sort_last_dim` fails on cuda", vec![3955]),
            (2361, "arg_sort_last_dim on CUDA does not work", vec![3955]),
        ];
        let problems = grouped(&issues);
        assert_eq!(
            problems,
            [
                Problem {
                    issues: vec![1810, 3272, 3985],
                    words: vec!["vulkan".into()],
                },
                Problem {
                    issues: vec![2181, 2361],
                    words: vec!["dim".into(), "last".into(), "sort".into()],
                },
            ]
        );
    }

    #[test]
    fn a_fix_of_different_problems_solves_each() {
        let issues = [
            // One fix, two problems: only common words are shared.
            (3095, "Support step parameter in slice_assign", vec![3615]),
            (3534, "from_slice returns Ok on a bad shape", vec![3615]),
            // A rare word, but no fix in common.
            (3884, "maxpool drops the kernel name", vec![3895, 3920]),
            (3886, "maxpool kernels are unreachable", vec![3911]),
            // Alone.
            (9, "Vulkan support", vec![1]),
        ];
        let problems = grouped(&issues);
        let numbers: Vec<&[u64]> = problems.iter().map(|p| p.issues.as_slice()).collect();
        assert_eq!(numbers, [&[3095][..], &[3534], &[3884], &[3886], &[9]]);
        assert!(problems.iter().all(|p| p.words.is_empty()));
    }

    #[test]
    fn few_titles_still_have_rare_words() {
        // `vulkan` is in all three titles, but there are only three
        // titles, so it is still rare.
        let issues = [
            (1, "Vulkan support", vec![7]),
            (2, "Vulkan backend", vec![7]),
            (3, "Vulkan again", vec![7]),
        ];
        let titles = issues.iter().map(|(_, title, _)| *title);
        assert_eq!(group(&issues, titles).len(), 1);
        // Among few titles, words that any title might use are still
        // common, so one fix for two different failures solves two
        // problems.
        let issues = [
            (1, "Slice fails on the empty tensor", vec![7]),
            (2, "Matmul fails on f16", vec![7]),
        ];
        let others: Vec<String> = (0..18).map(|i| format!("thing {i}")).collect();
        let titles = issues
            .iter()
            .map(|(_, title, _)| *title)
            .chain(others.iter().map(String::as_str));
        assert_eq!(group(&issues, titles).len(), 2);
        assert_eq!(
            words("arg_sort_last_dim, 2 of F16"),
            ["arg", "dim", "f16", "last", "of", "sort"]
                .map(String::from)
                .into()
        );
    }

    #[test]
    fn titles_sharing_two_rare_words_are_alike_without_a_fix() {
        let others = others();
        let issues = [
            (1, "No backward pass for RmsNorm if contiguous"),
            (2, "No backward pass for LayerNorm if contiguous"),
            (3, "16GB mem unable to build candle anymore"),
            (4, "16GB mem: llama slow on a macbook"),
            (5, "cuda slice over the path"),
            (6, "another slice over a path"),
        ];
        let titles = issues
            .iter()
            .map(|(_, t)| *t)
            .chain(others.iter().map(String::as_str));
        let pairs = alike(&issues, titles);
        // "cuda" and "slice" are common among the titles and don't count;
        // "over" and "path" are rare, and two shared rare words make #5
        // and #6 alike. #1 and #3 share nothing.
        let of = |a: u64, b: u64| {
            pairs
                .iter()
                .find(|(x, y, _)| (*x, *y) == (a, b))
                .map(|(_, _, w)| w.clone())
        };
        assert_eq!(
            of(1, 2),
            Some(vec!["backward".into(), "contiguous".into(), "pass".into()])
        );
        assert_eq!(of(3, 4), Some(vec!["16gb".into(), "mem".into()]));
        assert_eq!(of(5, 6), Some(vec!["over".into(), "path".into()]));
        assert_eq!(of(1, 3), None);
        assert_eq!(pairs.len(), 3);
    }
}
