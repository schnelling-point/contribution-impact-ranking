//! `fixes` edges: the issues a change fixes, found from the source's
//! closing references and from what the change's title, body and commit
//! headlines say.
//!
//! GitHub links an issue only when a closing keyword comes right before
//! its number ("fixes #12"). Contributors also write "This fixes issue
//! `<url>`", "Closes the kernel part of #3515", "Toward #3708", a heading
//! "Related issues fixed with this PR" over a list of links, or just the
//! number in the title. A keyword earlier in the same sentence as a
//! reference counts, unless a negation near them says otherwise: "A fix
//! for #3534 would not address it" fixes nothing, but "Fixes #12 where
//! weights don't load" fixes #12. The lines of a paragraph are read as one
//! line, since bodies are often wrapped. On Candle, the text alone finds
//! all of GitHub's closing references and many links that GitHub misses,
//! with few false ones, such as a body that describes another pull request
//! "addressing issue #3011". "Related issue: #N" is left out, because the
//! issue is as often context as it is the request the change implements.

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::LazyLock;

use regex::Regex;
use serde::Serialize;

use crate::model::{Item, ItemRef};

/// An issue a change fixes, and how that was found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fix {
    pub issue: ItemRef,
    pub how: How,
}

/// How a fix was found, strongest first. An issue found in several ways
/// keeps the strongest.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum How {
    /// The source links the issue as closed by the change.
    Closes,
    /// The title mentions it.
    Title,
    /// A fixing keyword comes before it in the body.
    Body,
    /// A fixing keyword comes before it in a commit headline.
    Commit,
}

/// The most bytes that can come between a keyword and a reference it
/// applies to: "Closes the long-context divergence portion of #3515" has
/// 40.
const WINDOW: usize = 60;

static KEYWORD: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)\b(?:fix(?:e[sd])?|close[sd]?|resolve[sd]?|solve[sd]?|address(?:e[sd]|ing)?|towards?|part of|implement(?:s|ed|ing)?|requested)\b",
    )
    .unwrap()
});

/// Where a sentence ends: a period, question mark, exclamation mark or
/// semicolon followed by a space, or a dash between words.
static BREAK: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[.?!;](?:\s|$)|\s-+\s|\x{2014}").unwrap());

static NEGATION: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)\b(?:not|never|no longer)\b|n't\b").unwrap());

/// A Markdown heading.
static HEADING: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^#{1,6}\s").unwrap());

/// A Markdown list item.
static ITEM: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\s*(?:[-*+]|\d+[.)])\s").unwrap());

/// A line that starts a block of its own rather than continuing a
/// paragraph: a heading, a list item, a fence, a table row or a quote.
static BLOCK: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^\s*(?:#{1,6}\s|[-*+]\s|\d+[.)]\s|```|~~~|\||>)").unwrap());

/// Keywords that also mean something else ("close to", "an address"), so
/// they count only right before a reference.
const BARE: &[&str] = &["close", "address"];

/// How many words before a keyword, and after a reference, are searched
/// for a negation: "This doesn't fix #8" and "A fix for #8 would not
/// address it" are negated, but "Fixes #8 where weights don't load" isn't.
const NEGATION_BEFORE: usize = 3;
const NEGATION_AFTER: usize = 2;

/// What may surround references on a line that only lists them:
/// punctuation, "issue" and "and" ("#11, #12 and #13").
static LIST: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)^(?:[\s*+\-.,:;()\[\]]|issues?\b|and\b)*$").unwrap());

/// The list mark and task box, if any, at the start of a line, before the
/// phrase that declares a stack. The box's mark is captured as `tick`; it
/// is a space when the box is unticked.
static DECLARING: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^\s*(?:(?:[-*+]|\d+[.)])\s+)?(?:\[(?P<tick>[ xX])\]\s*)?").unwrap()
});

/// What may come between the references in a declared stack's list:
/// "#11, #12 and #13".
static BETWEEN: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(?i:[\s,]*(?:and\s+)?)").unwrap());

/// An HTML comment, which Markdown doesn't show.
static COMMENT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?s)<!--.*?-->").unwrap());

/// The part of a description that Markdown shows: `text` without its HTML
/// comments, where pull request templates keep their instructions.
pub fn shown(text: &str) -> Cow<'_, str> {
    COMMENT.replace_all(text, "")
}

/// The texts of `item` that a reference to an issue counts in, each with
/// where it is from: the title, the description as Markdown shows it, and
/// the commit headlines. An HTML comment in the description is left out
/// for fixes and mentions alike: pull request templates keep "Fixes #..."
/// instructions there, which no one sees.
fn texts(item: &Item) -> Vec<(How, Cow<'_, str>)> {
    let mut texts = vec![
        (How::Title, Cow::Borrowed(item.title.as_str())),
        (How::Body, shown(&item.body)),
    ];
    if let Some(change) = &item.change {
        texts.extend(
            change
                .commits
                .iter()
                .map(|c| (How::Commit, Cow::Borrowed(c.headline.as_str()))),
        );
    }
    texts
}

/// Finds references to one repository's issues and pull requests.
pub struct Finder {
    repo: String,
    reference: Regex,
}

impl Finder {
    /// Creates a finder for the repository `owner/name`.
    pub fn new(repo: &str) -> Self {
        // GitHub's owner and repository names are case-insensitive.
        let quoted = regex::escape(repo);
        let reference = Regex::new(&format!(
            r"(?:https?://github\.com/(?i:{quoted})/(?:issues|pull)/|(?P<full>\b(?i:{quoted}))?#)(?P<number>\d+)\b"
        ))
        .unwrap();
        Self {
            repo: repo.to_string(),
            reference,
        }
    }

    /// The issues `item` fixes. A reference in its text counts only when
    /// `is_issue` says the number is an issue of this repository; closing
    /// references from the source always count.
    pub fn fixes(&self, item: &Item, is_issue: impl Fn(u64) -> bool) -> Vec<Fix> {
        self.found(item, is_issue, true)
    }

    /// Like [`Finder::fixes`], but only the issues that `item` claims to
    /// fix: an issue mentioned in its title counts only after a fixing
    /// keyword, as in its body. "Follow-up to #12" mentions #12 without
    /// claiming to fix it.
    pub fn claims(&self, item: &Item, is_issue: impl Fn(u64) -> bool) -> Vec<Fix> {
        self.found(item, is_issue, false)
    }

    /// The issues `item` mentions anywhere in its title, description or
    /// commit headlines, fixed or not, in ascending order. An issue that
    /// an open pull request mentions without fixing may still be the one
    /// its author had in mind ("related to #12", "partial progress on
    /// #12"), which a reader looking for unclaimed work wants to know.
    pub fn mentions(&self, item: &Item, is_issue: impl Fn(u64) -> bool) -> Vec<u64> {
        let mut numbers: BTreeSet<u64> = BTreeSet::new();
        if let Some(change) = &item.change {
            for issue in &change.closes {
                if issue.repo == self.repo && issue.number != item.number {
                    numbers.insert(issue.number);
                }
            }
        }
        for (_, text) in texts(item) {
            numbers.extend(
                self.references(&text)
                    .map(|(_, _, n)| n)
                    .filter(|n| *n != item.number && is_issue(*n)),
            );
        }
        numbers.into_iter().collect()
    }

    /// The issues `item` fixes. With `bare_titles`, any issue its title
    /// mentions counts, with or without a keyword.
    fn found(&self, item: &Item, is_issue: impl Fn(u64) -> bool, bare_titles: bool) -> Vec<Fix> {
        let mut found: BTreeMap<ItemRef, How> = BTreeMap::new();
        let mut add = |issue: ItemRef, how: How| {
            let kept = found.entry(issue).or_insert(how);
            *kept = (*kept).min(how);
        };
        if let Some(change) = &item.change {
            for issue in &change.closes {
                add(issue.clone(), How::Closes);
            }
        }
        let own = |number: u64| ItemRef {
            repo: self.repo.clone(),
            number,
        };
        for (how, text) in texts(item) {
            let numbers = match how {
                How::Title if bare_titles => self.references(&text).map(|(_, _, n)| n).collect(),
                _ => self.fixed_in(&text, how == How::Body),
            };
            for number in numbers {
                if number != item.number && is_issue(number) {
                    add(own(number), how);
                }
            }
        }
        found
            .into_iter()
            .map(|(issue, how)| Fix { issue, how })
            .collect()
    }

    /// The changes that `text` declares its change is stacked on, in
    /// order: on each line that starts with one of `phrases` (ignoring
    /// case, and after a list mark and an unticked task box, if any), the
    /// references right after the phrase, as in
    /// `- [ ] depends on: #12, #13 [text]`. A ticked box means the change
    /// it refers to has merged, and text in an HTML comment isn't shown,
    /// so neither counts.
    pub fn declared(&self, text: &str, phrases: &[String]) -> Vec<u64> {
        let text = shown(text);
        let mut numbers = Vec::new();
        for line in text.lines() {
            let lead = DECLARING.captures(line).expect("matches any line");
            if lead.name("tick").is_some_and(|tick| tick.as_str() != " ") {
                continue;
            }
            let rest = &line[lead.get(0).map_or(0, |m| m.end())..];
            let Some(after) = phrases.iter().find_map(|phrase| after_phrase(rest, phrase)) else {
                continue;
            };
            let mut at = line.len() - after.len();
            at += after.len() - after.trim_start_matches([' ', '\t', ':']).len();
            while let Some((start, end, number)) =
                self.references(line).find(|&(start, _, _)| start >= at)
            {
                if start != at {
                    break;
                }
                numbers.push(number);
                at = end + BETWEEN.find(&line[end..]).map_or(0, |m| m.end());
            }
        }
        numbers
    }

    /// References in `text`, as (start, end, number).
    fn references<'a>(&'a self, text: &'a str) -> impl Iterator<Item = (usize, usize, u64)> + 'a {
        self.reference.captures_iter(text).filter_map(move |c| {
            let all = c.get(0)?;
            // `#12` inside a word or path is something else.
            let inside = text[..all.start()]
                .chars()
                .next_back()
                .is_some_and(|ch| ch.is_alphanumeric() || ch == '_' || ch == '/');
            if inside && c.name("full").is_none() && all.as_str().starts_with('#') {
                return None;
            }
            let number = c.name("number")?.as_str().parse().ok()?;
            Some((all.start(), all.end(), number))
        })
    }

    /// The numbers that `text` says are fixed: those after a keyword in
    /// the same sentence, or, with `sections`, those listed under a heading
    /// or label that contains a keyword.
    fn fixed_in(&self, text: &str, sections: bool) -> Vec<u64> {
        let mut numbers = Vec::new();
        let mut section_fixes = false;
        for line in paragraphs(text) {
            let line = line.as_str();
            let trimmed = line.trim();
            let refs: Vec<(usize, usize, u64)> = self.references(line).collect();
            // The references at the start of a line, before any words: a
            // whole list of them, or the subject of a list item. `at` ends
            // up just after the last of them, where the rest of the line
            // starts.
            let mut at = ITEM.find(line).map_or(0, |m| m.end());
            let leading = refs
                .iter()
                .take_while(|&&(start, end, _)| {
                    let before = LIST.is_match(&line[at..start]);
                    if before {
                        at = end;
                    }
                    before
                })
                .count();
            let listed = leading > 0 && (ITEM.is_match(line) || LIST.is_match(&line[at..]));
            if sections && listed {
                if section_fixes {
                    numbers.extend(refs[..leading].iter().map(|&(_, _, n)| n));
                }
            } else {
                let label = trimmed.trim_end_matches(['*', '_']).ends_with(':');
                section_fixes = (HEADING.is_match(trimmed) || label) && says_fixed(trimmed);
            }
            for &(start, end, number) in &refs {
                if fixed_by_keyword(line, start, end) {
                    numbers.push(number);
                }
            }
        }
        numbers
    }
}

/// The rest of `text` after `phrase`, if `text` starts with it, ignoring
/// case. A word that continues past the phrase ("depends onto #12") leaves
/// no reference right after it.
fn after_phrase<'a>(text: &'a str, phrase: &str) -> Option<&'a str> {
    let head = text.get(..phrase.len())?;
    head.eq_ignore_ascii_case(phrase)
        .then(|| &text[phrase.len()..])
}

/// The lines of `text`, with blank lines dropped and the wrapped lines of
/// each paragraph joined into one. A line continues the one before unless
/// it starts a block or follows a heading, so headings and list items
/// each start a line of their own.
fn paragraphs(text: &str) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    let mut open = false;
    for line in text.lines() {
        if line.trim().is_empty() {
            open = false;
            continue;
        }
        match lines.last_mut() {
            Some(last) if open && !BLOCK.is_match(line) => {
                last.push(' ');
                last.push_str(line.trim());
            }
            _ => lines.push(line.to_string()),
        }
        open = !HEADING.is_match(line.trim_start());
    }
    lines
}

/// Whether a keyword comes before the reference at `start..end` in the
/// same sentence, with no negation near them.
fn fixed_by_keyword(line: &str, start: usize, end: usize) -> bool {
    KEYWORD.find_iter(&line[..start]).any(|keyword| {
        let gap = &line[keyword.end()..start];
        if gap.len() > WINDOW || BREAK.is_match(gap) {
            return false;
        }
        let bare = BARE.contains(&keyword.as_str().to_lowercase().as_str());
        if bare && !gap.chars().all(|c| c.is_whitespace() || ":[(".contains(c)) {
            return false;
        }
        let from = BREAK
            .find_iter(&line[..keyword.start()])
            .last()
            .map_or(0, |b| b.end());
        let to = BREAK.find_at(line, end).map_or(line.len(), |b| b.start());
        let before: Vec<&str> = line[from..keyword.start()].split_whitespace().collect();
        let before = before[before.len().saturating_sub(NEGATION_BEFORE)..].join(" ");
        let after: Vec<&str> = line[end..to]
            .split_whitespace()
            .take(NEGATION_AFTER)
            .collect();
        ![before.as_str(), gap, &after.join(" ")]
            .iter()
            .any(|text| NEGATION.is_match(text))
    })
}

/// Whether a heading or label says that what follows it is fixed.
fn says_fixed(line: &str) -> bool {
    KEYWORD.is_match(line) && !NEGATION.is_match(line)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Change, Commit, ItemKind, ItemState};

    fn item(title: &str, body: &str, headlines: &[&str], closes: &[u64]) -> Item {
        let at = "2026-01-01T00:00:00Z".parse().unwrap();
        Item {
            repo: "o/n".into(),
            number: 100,
            kind: ItemKind::Change,
            url: "https://github.com/o/n/pull/100".into(),
            title: title.into(),
            body: body.into(),
            author: None,
            state: ItemState::Open,
            state_reason: None,
            created_at: at,
            updated_at: at,
            closed_at: None,
            labels: Vec::new(),
            thumbs_up: 0,
            comment_count: 0,
            change: Some(Change {
                draft: false,
                merged_at: None,
                base_ref: "main".into(),
                base_sha: String::new(),
                head_ref: "pr".into(),
                head_sha: String::new(),
                head_repo: None,
                additions: 0,
                deletions: 0,
                file_count: 0,
                commit_count: 0,
                files: Vec::new(),
                commits: headlines
                    .iter()
                    .map(|headline| Commit {
                        sha: String::new(),
                        headline: headline.to_string(),
                        author: None,
                        authored_at: at,
                    })
                    .collect(),
                closes: closes
                    .iter()
                    .map(|&number| ItemRef {
                        repo: "o/n".into(),
                        number,
                    })
                    .collect(),
            }),
        }
    }

    /// Every number below 90 is an issue.
    fn fixed(item: &Item) -> Vec<(u64, How)> {
        Finder::new("o/n")
            .fixes(item, |n| n < 90)
            .into_iter()
            .map(|fix| (fix.issue.number, fix.how))
            .collect()
    }

    fn in_body(body: &str) -> Vec<u64> {
        fixed(&item("t", body, &[], &[]))
            .into_iter()
            .map(|(n, _)| n)
            .collect()
    }

    #[test]
    fn a_claim_needs_a_keyword_in_the_title_too() {
        let claimed = |item: &Item| -> Vec<(u64, How)> {
            Finder::new("o/n")
                .claims(item, |n| n < 90)
                .into_iter()
                .map(|fix| (fix.issue.number, fix.how))
                .collect()
        };
        let follow_up = item("Follow-up to #12: handle the empty case", "", &[], &[]);
        assert_eq!(fixed(&follow_up), [(12, How::Title)]);
        assert!(claimed(&follow_up).is_empty());
        let fix = item("Fix the causal mask (#12)", "", &[], &[]);
        assert_eq!(claimed(&fix), [(12, How::Title)]);
        // A claim in the body still counts when the title only mentions
        // the issue.
        let named = item("Follow-up to #12", "Fixes #12.", &[], &[]);
        assert_eq!(claimed(&named), [(12, How::Body)]);
    }

    #[test]
    fn a_keyword_before_a_reference_in_its_sentence_fixes_it() {
        assert_eq!(
            in_body(
                "Fixes #1. This fixes issue https://github.com/o/n/issues/2 and adds f16.\n\
                 Closes the kernel-vendoring portion of #3.\n\
                 Fix for o/n#4, and toward #5 and #6."
            ),
            [1, 2, 3, 4, 5, 6]
        );
    }

    #[test]
    fn a_reference_in_another_sentence_or_far_away_is_not_fixed() {
        assert!(in_body("Fixes a crash in the loader. See #7 for details.").is_empty());
        assert!(in_body("Fixes a crash; #7 is another one.").is_empty());
        let far = format!("Fixes the {} in #7", "x".repeat(WINDOW));
        assert!(in_body(&far).is_empty());
    }

    #[test]
    fn a_negation_near_the_keyword_or_reference_fixes_nothing() {
        assert!(in_body("A fix for #8 would not address it.").is_empty());
        assert!(in_body("This doesn't fix #8.").is_empty());
        // A negation in the sentence before doesn't count.
        assert_eq!(in_body("Not a duplicate. Fixes #8."), [8]);
        // Words that describe the bug can be negative without negating
        // the fix.
        assert_eq!(
            in_body(
                "This fixes issue https://github.com/o/n/issues/12 where f16 weights don't load.\n\n\
                 Fixes #5 so the loader no longer crashes.\n\n\
                 Not ideal, but this fixes #3."
            ),
            [3, 5, 12]
        );
    }

    #[test]
    fn close_and_address_count_only_right_before_a_reference() {
        assert!(in_body("This is close to the approach in #9, but fused.").is_empty());
        assert!(in_body("It moves the address of #9 elsewhere.").is_empty());
        assert_eq!(in_body("Close #9. Address: [#10](x)."), [9, 10]);
    }

    #[test]
    fn a_sentence_wrapped_across_lines_is_one() {
        let body = "This PR fixes the out-of-bounds read that was reported\n\
                    in #34 when the batch is empty.\n\
                    \n\
                    ## Notes\n\
                    See #35.";
        assert_eq!(in_body(body), [34]);
    }

    #[test]
    fn a_heading_that_fixes_covers_the_list_under_it() {
        let body = "## Related issues fixed with this PR\n\n\
                    * https://github.com/o/n/issues/11\n\
                    * #12\n\
                    \n\
                    The rest mentions #13.\n\
                    - #14\n\
                    ## Related Issues\n\
                    - #15\n\
                    **Part of:**\n\
                    issue #16\n\
                    \n\
                    ## Fixes\n\
                    - #17 Model fails to load in f16, unlike #18\n\
                    - #19 Wrong dtype";
        assert_eq!(in_body(body), [11, 12, 16, 17, 19]);
        // A sentence that starts with a reference isn't a list, whatever
        // follows it, and it ends the section.
        for line in [
            "#21 is also related",
            "#21 is also related to #22",
            "#21 and #22 are also related",
        ] {
            let body = format!("## Fixes\n\n{line}\n\n- #23");
            assert_eq!(in_body(&body), [0u64; 0], "{line}");
        }
        // References joined by "and" are a list.
        let body = "## Fixes\n\n#24, #25 and #26\n\n- #27";
        assert_eq!(in_body(body), [24, 25, 26, 27]);
    }

    #[test]
    fn the_title_names_what_it_fixes_and_commits_need_a_keyword() {
        let found = fixed(&item(
            "Fix RmsNorm backward (issue #21)",
            "",
            &["Fix #22", "Mention #23"],
            &[24],
        ));
        assert_eq!(
            found,
            [(21, How::Title), (22, How::Commit), (24, How::Closes)]
        );
    }

    #[test]
    fn only_issues_count_and_the_strongest_link_is_kept() {
        // #95 is a pull request; #31 is in the source's closing references
        // and is also mentioned in the body.
        let found = fixed(&item("t", "Fixes #95 and #31.", &[], &[31]));
        assert_eq!(found, [(31, How::Closes)]);
    }

    #[test]
    fn a_line_that_starts_with_a_phrase_declares_what_it_is_built_on() {
        let finder = Finder::new("o/n");
        let phrases = ["depends on".to_string(), "Stacked on".to_string()];
        let declared = |text: &str| finder.declared(text, &phrases);
        assert_eq!(
            declared(
                "Adds a lemma.\n\n---\n\n- [ ] depends on: #12\n- [ ] Depends on #13, #14 and \
                 https://github.com/o/n/pull/15 [the API]\n* [x] depends on: #16\n\
                 stacked on o/n#17\n1. [ ] depends on: #18 (after #19)"
            ),
            [12, 13, 14, 15, 17, 18]
        );
        // Prose, a commented line, another repository, a template's
        // placeholder and a longer word aren't declarations.
        assert!(
            declared(
                "This depends on #20.\n<!-- - [ ] depends on: #21 -->\n<!--\n- [ ] depends on: \
                 #22\n-->\n- [ ] depends on: other/repo#23\n- [ ] depends on: #abc [optional \
                 extra text]\n- [ ] depends onto #24\n- [ ] depends on: see #25"
            )
            .is_empty()
        );
        assert!(finder.declared("- [ ] depends on: #26", &[]).is_empty());
    }

    #[test]
    fn a_number_inside_a_word_or_path_is_no_reference() {
        assert!(in_body("Fixes abc#41, x/#42, #43abc and other/repo#44.").is_empty());
        assert!(in_body("Fixes https://github.com/o/n2/issues/45.").is_empty());
        // Repository names are case-insensitive.
        assert_eq!(
            in_body("Fixes https://github.com/O/N/issues/46 and O/n#47."),
            [46, 47]
        );
    }

    #[test]
    fn mentions_find_every_reference_whether_or_not_it_is_fixed() {
        let item = item(
            "Speed up #7's path",
            "Related to #12 and https://github.com/o/n/issues/13. Fixes #14. See also #15 (a pull \
             request) and candle#16, which is another repository's.",
            &["Part of #17"],
            &[18],
        );
        let finder = Finder::new("o/n");
        let is_issue = |n: u64| n != 15 && n != 16;
        assert_eq!(finder.mentions(&item, is_issue), [7, 12, 13, 14, 17, 18]);
        // Fixing is narrower: only #14, #17 (a keyword in a commit) and
        // #18 (closed by the source) count, and #7 only because it is in
        // the title.
        let fixed: Vec<u64> = fixed(&item).into_iter().map(|(n, _)| n).collect();
        assert!(fixed.contains(&14) && fixed.contains(&18));
        assert!(!fixed.contains(&12));
    }

    #[test]
    fn a_reference_in_an_html_comment_is_neither_a_fix_nor_a_mention() {
        // A pull request template's instructions, left in place.
        let item = item(
            "Add the model",
            "<!-- Fixes #41 -->\nSome text.\n<!--\nRelated to #42.\n-->\nFixes #43.",
            &[],
            &[],
        );
        let finder = Finder::new("o/n");
        assert_eq!(fixed(&item), [(43, How::Body)]);
        assert_eq!(finder.mentions(&item, |n| n < 90), [43]);
        assert!(
            finder
                .claims(&item, |n| n < 90)
                .iter()
                .all(|f| f.issue.number == 43)
        );
    }
}
