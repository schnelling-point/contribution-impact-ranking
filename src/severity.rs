//! Fixes and their severity: which changes repair something rather than
//! add to it, and how serious the problem each one repairs is. Both come
//! from the rules in the target's `[fixes]`.
//!
//! Only the title makes a change a fix. Titles say so ("Fix ...",
//! "fix(metal): ..."), but descriptions don't help: a feature's description
//! often mentions the bugs it avoids. A change to nothing but files outside
//! the library, such as docs, tests or CI, is not a fix of the library,
//! whatever its title says.
//!
//! A fix's severity is the most serious one whose rule matches its title.
//! When no rule matches the title, it is the most serious one whose rule
//! matches the description, since a title often says only where the
//! problem was ("Fix CPU batched matmul with broadcast views") and the
//! description says what went wrong. A fix that no rule places gets the
//! target's default.

use globset::GlobMatcher;
use regex::Regex;
use serde::{Deserialize, Serialize};

use crate::config::{self, Fixes};
use crate::fixes;
use crate::model::{Item, ItemKind};

/// How serious the problem a fix repairs is, the most serious first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Severity {
    /// Output that is wrong without any error: wrong values or gradients,
    /// NaN or zero where a value belongs, or corrupted data.
    WrongResults,
    /// A panic, crash, hang, deadlock, leak, undefined behavior or memory
    /// error, or a failure to build or run on a platform.
    Breaks,
    /// An error returned or reported better, validation added, or a
    /// message fixed.
    ErrorHandling,
    /// Warnings, lints, typos in code, or cosmetic output.
    Minor,
}

impl Severity {
    /// Every severity, the most serious first.
    pub const ALL: [Severity; 4] = [
        Severity::WrongResults,
        Severity::Breaks,
        Severity::ErrorHandling,
        Severity::Minor,
    ];

    /// Its name in the config: `wrong-results`.
    pub fn key(self) -> &'static str {
        match self {
            Severity::WrongResults => "wrong-results",
            Severity::Breaks => "breaks",
            Severity::ErrorHandling => "error-handling",
            Severity::Minor => "minor",
        }
    }

    /// What a fix of this severity repairs, to follow "fixes": `wrong
    /// results`, `breakage`.
    pub fn problem(self) -> &'static str {
        match self {
            Severity::WrongResults => "wrong results",
            Severity::Breaks => "breakage",
            Severity::ErrorHandling => "error handling",
            Severity::Minor => "a minor problem",
        }
    }

    /// The fixes at least this serious, in prose: `fixes of breakage or
    /// worse`.
    pub fn and_worse(self) -> String {
        match self {
            Severity::WrongResults => "fixes of wrong results".to_string(),
            Severity::Minor => "all fixes".to_string(),
            _ => format!("fixes of {} or worse", self.problem()),
        }
    }

    /// Whether it is at least as serious as `other`.
    pub fn at_least(self, other: Severity) -> bool {
        self <= other
    }
}

/// A change that is a fix: the severity of what it fixes, and where that
/// severity was found.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Fixing {
    pub severity: Severity,
    pub from: Found,
}

/// Where a fix's severity was found.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Found {
    /// A rule matched the title.
    Title,
    /// No rule matched the title, and one matched the description.
    Body,
    /// No rule matched either, so it is the target's default.
    Default,
}

impl Found {
    /// Its name in the JSON: `title`, `body` or `default`.
    pub fn key(self) -> &'static str {
        match self {
            Found::Title => "title",
            Found::Body => "body",
            Found::Default => "default",
        }
    }
}

/// The compiled rules of a target's `[fixes]`.
#[derive(Default)]
pub struct Grader {
    rules: Option<Rules>,
}

struct Rules {
    title: Regex,
    title_not: Option<Regex>,
    outside: Vec<GlobMatcher>,
    default: Severity,
    /// The patterns for each severity that has any, the most serious
    /// first: one for the title and one for the description.
    severities: Vec<(Severity, Option<Regex>, Option<Regex>)>,
}

impl Grader {
    /// Compiles the rules of `fixes`. Without them, no change is a fix.
    pub fn new(fixes: Option<&Fixes>) -> anyhow::Result<Self> {
        let Some(fixes) = fixes else {
            return Ok(Self::default());
        };
        let regex = |pattern: &str| {
            config::title_regex(pattern).map_err(|err| anyhow::anyhow!("`{pattern}` {err}"))
        };
        let optional = |pattern: &Option<String>| pattern.as_deref().map(regex).transpose();
        let mut severities = Vec::new();
        for severity in Severity::ALL {
            if let Some(rule) = fixes.severity.get(&severity) {
                severities.push((severity, optional(&rule.title)?, optional(&rule.body)?));
            }
        }
        Ok(Self {
            rules: Some(Rules {
                title: regex(&fixes.title)?,
                title_not: optional(&fixes.title_not)?,
                outside: config::globs(&fixes.outside)?,
                default: fixes.default,
                severities,
            }),
        })
    }

    /// Whether the target has rules for which changes are fixes.
    pub fn any(&self) -> bool {
        self.rules.is_some()
    }

    /// Whether `item` is a fix, and if so, how serious what it fixes is.
    /// Issues are never fixes.
    pub fn grade(&self, item: &Item) -> Option<Fixing> {
        let rules = self.rules.as_ref()?;
        let change = item
            .change
            .as_ref()
            .filter(|_| item.kind == ItemKind::Change)?;
        let title = item.title.as_str();
        if !rules.title.is_match(title)
            || rules
                .title_not
                .as_ref()
                .is_some_and(|re| re.is_match(title))
        {
            return None;
        }
        // A partial list of files can't show that every file is outside.
        let complete = change.files.len() as u64 >= change.file_count;
        if complete
            && !change.files.is_empty()
            && !rules.outside.is_empty()
            && (change.files.iter()).all(|file| config::matches_within(&rules.outside, &file.path))
        {
            return None;
        }
        let body = fixes::shown(&item.body);
        let found = |text: &str, title: bool| {
            rules
                .severities
                .iter()
                .find_map(|(severity, in_title, in_body)| {
                    let pattern = if title { in_title } else { in_body };
                    pattern
                        .as_ref()
                        .is_some_and(|re| re.is_match(text))
                        .then_some(*severity)
                })
        };
        let (severity, from) = match (found(title, true), found(&body, false)) {
            (Some(severity), _) => (severity, Found::Title),
            (None, Some(severity)) => (severity, Found::Body),
            (None, None) => (rules.default, Found::Default),
        };
        Some(Fixing { severity, from })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;
    use crate::model::{Change, ChangedFile, FileStatus, ItemState};

    fn grader(fixes: &str) -> Grader {
        let text = format!(
            "[repository]\nowner = \"o\"\nname = \"n\"\n[endpoints.models]\npaths = [\"m/*\"]\n{fixes}"
        );
        let config = Config::parse(&text).unwrap();
        Grader::new(config.fixes.as_ref()).unwrap()
    }

    fn change(title: &str, body: &str, files: &[&str]) -> Item {
        Item {
            repo: "o/n".into(),
            number: 1,
            kind: ItemKind::Change,
            url: String::new(),
            title: title.into(),
            body: body.into(),
            author: None,
            state: ItemState::Open,
            state_reason: None,
            created_at: jiff::Timestamp::UNIX_EPOCH,
            updated_at: jiff::Timestamp::UNIX_EPOCH,
            closed_at: None,
            labels: Vec::new(),
            thumbs_up: 0,
            comment_count: 0,
            change: Some(Change {
                draft: false,
                merged_at: None,
                base_ref: "main".into(),
                base_sha: String::new(),
                head_ref: String::new(),
                head_sha: String::new(),
                head_repo: None,
                additions: 1,
                deletions: 0,
                file_count: files.len() as u64,
                commit_count: 1,
                files: files
                    .iter()
                    .map(|path| ChangedFile {
                        path: path.to_string(),
                        status: FileStatus::Modified,
                        additions: 1,
                        deletions: 0,
                    })
                    .collect(),
                commits: Vec::new(),
                closes: Vec::new(),
            }),
        }
    }

    const FIXES: &str = r#"
        [fixes]
        title = '(?i)\bfix(es|ed)?\b'
        title_not = '(?i)\badd\b.*\bsupport\b'
        outside = ["docs", "**/tests", ".github"]

        [fixes.severity.wrong-results]
        title = '(?i)\bwrong\b'
        body = '(?i)\bwrong (values|results)\b'

        [fixes.severity.breaks]
        title = '(?i)\bpanic'
        body = '(?i)\bpanic'

        [fixes.severity.minor]
        title = '(?i)\btypo\b'
    "#;

    fn grade(grader: &Grader, title: &str, body: &str) -> Option<Fixing> {
        grader.grade(&change(title, body, &["src/lib.rs"]))
    }

    #[test]
    fn without_fixes_nothing_is_a_fix() {
        let grader = grader("");
        assert!(!grader.any());
        assert_eq!(grade(&grader, "Fix a panic", ""), None);
    }

    #[test]
    fn only_the_title_makes_a_fix() {
        let grader = grader(FIXES);
        assert!(grader.any());
        assert!(grade(&grader, "Fix the matmul", "").is_some());
        assert_eq!(grade(&grader, "Add a model", "This fixes a panic."), None);
        assert_eq!(
            grade(&grader, "fix(metal): add Intel GPU support", ""),
            None
        );
        let mut issue = change("Fix the matmul", "", &[]);
        issue.kind = ItemKind::Issue;
        issue.change = None;
        assert_eq!(grader.grade(&issue), None);
    }

    #[test]
    fn a_change_only_outside_the_library_is_not_a_fix() {
        let grader = grader(FIXES);
        let fixing = |files: &[&str]| grader.grade(&change("Fix a typo", "", files));
        assert_eq!(fixing(&["docs/guide.md"]), None);
        assert_eq!(
            fixing(&["core/tests/ops.rs", ".github/workflows/ci.yml"]),
            None
        );
        assert!(fixing(&["core/tests/ops.rs", "core/src/ops.rs"]).is_some());
        // A partial list of files can't show that every file is outside.
        let mut partial = change("Fix a typo", "", &["docs/guide.md"]);
        partial.change.as_mut().unwrap().file_count = 2;
        assert!(grader.grade(&partial).is_some());
    }

    #[test]
    fn the_title_decides_before_the_description() {
        let grader = grader(FIXES);
        let grade = |title, body| grade(&grader, title, body).unwrap();
        // The most serious severity the title finds.
        assert_eq!(
            grade("Fix a panic and a wrong sum", ""),
            Fixing {
                severity: Severity::WrongResults,
                from: Found::Title
            }
        );
        // A title that finds one keeps it, whatever the description says.
        assert_eq!(
            grade("Fix a panic", "It also gave wrong values.").severity,
            Severity::Breaks
        );
        // Otherwise the description decides.
        assert_eq!(
            grade("Fix the matmul", "It gave wrong values, then a panic."),
            Fixing {
                severity: Severity::WrongResults,
                from: Found::Body
            }
        );
        // Text in an HTML comment isn't shown, so it doesn't count.
        assert_eq!(
            grade("Fix the matmul", "<!-- Say if it fixes a panic. -->").from,
            Found::Default
        );
        // A typo only the description mentions doesn't count, since minor
        // has no rule for descriptions; the default severity is error
        // handling.
        assert_eq!(
            grade("Fix the matmul", "A typo."),
            Fixing {
                severity: Severity::ErrorHandling,
                from: Found::Default
            }
        );
    }

    #[test]
    fn the_default_severity_can_be_set() {
        let grader = grader("[fixes]\ntitle = 'Fix'\ndefault = \"breaks\"\n");
        assert_eq!(
            grade(&grader, "Fix it", "").unwrap().severity,
            Severity::Breaks
        );
    }

    #[test]
    fn severities_go_from_most_to_least_serious() {
        assert!(Severity::WrongResults.at_least(Severity::Breaks));
        assert!(Severity::Breaks.at_least(Severity::Breaks));
        assert!(!Severity::ErrorHandling.at_least(Severity::Breaks));
        let keys: Vec<&str> = Severity::ALL.iter().map(|s| s.key()).collect();
        assert_eq!(keys, ["wrong-results", "breaks", "error-handling", "minor"]);
    }
}
