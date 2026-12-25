//! Principle checks: things an open change does that a change usually
//! shouldn't, each with the evidence to put to its author. They are what a
//! comment on the pull request would say.
//!
//! - *Already merged:* merged onto the revision, the change changes nothing
//!   there (see [`Conflicts::adds_nothing`](crate::conflicts::Conflicts)):
//!   every line it changes is already on it, because the same change landed
//!   under another number or was cherry-picked. It only needs closing, with
//!   a pointer to what landed it.
//! - *Bumps what the revision has:* every dependency it bumps is already
//!   at that version or newer on the revision (see
//!   [`manifest::landed_bump`]), and it changes nothing else, in the
//!   manifests or beyond them: the
//!   bump landed in another form, as candle's #4137 landed the minijinja
//!   bump of #4036.
//!   The last commit to each dependency's line says where, and names the
//!   pull request when it is a squash merge.
//! - *Fixes a closed issue:* an issue the change claims to fix is closed,
//!   so the change may no longer be needed, or should refer to another
//!   issue. A claim is a closing reference, or a fixing keyword before the
//!   number (see [`Finder::claims`](crate::fixes::Finder::claims)); a title
//!   that only mentions an issue, such as "Follow-up to #12", claims
//!   nothing. Only an issue in the snapshot can be known to be closed.
//!   `snapshot` fetches the closed issues that open changes close by
//!   GitHub's closing references, but not those named only in their text,
//!   which may be pull requests, so a closed issue claimed only in text can
//!   be missed.
//! - *Duplicates an open change* that was opened before it (see
//!   [`workgraph::duplicates`](crate::workgraph::duplicates)). The earlier
//!   change isn't flagged: when it was opened, there was nothing to
//!   duplicate.
//! - *Adds an end point and edits others:* a change of an `adds` type (a
//!   new model, a new backend) also edits end points it doesn't add, as
//!   Candle's #3458 adds Qwen3-Embedding and also edits Gemma 4's files.
//!   An addition is reviewed as self-contained, and edits elsewhere are a
//!   separate change.
//! - *Copies existing code:* the change adds items like code in another
//!   file at the revision (see [`crate::repeats::ChangeCopies`]), which one
//!   shared version could serve, as a new model's `RotaryEmbedding` is like
//!   the ones many other models define. Moving code isn't copying it, and
//!   neither is adding a shared version (outside every end point, of code
//!   that end points copy), whether or not the change yet replaces copies
//!   with calls to it.
//! - *Too large for one review:* more effective lines than one review
//!   covers (`[size] one_review`). Reviewers find fewer defects when they
//!   review more than about 400 lines, or an hour's worth, at a time
//!   (SmartBear's study of code review at Cisco). A stacked change counts
//!   only its own commits.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use jiff::Timestamp;
use serde::Serialize;

use crate::classify::{Classification, Classifier, Touch};
use crate::fixes::{Fix, How};
use crate::manifest::{self, Landing};
use crate::model::{Item, ItemKind, ItemState};
use crate::repeats::{Added, Repeats};
use crate::scores::Size;
use crate::workgraph::Duplicate;

/// A check a change breaks, with its evidence.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "check", rename_all = "kebab-case")]
pub enum Check {
    /// Merged onto the revision, it changes nothing there: every line it
    /// changes is already on it.
    AlreadyMerged {},
    /// Its bumps are all on the revision already, which requires each
    /// version or a newer one, and it changes nothing else.
    BumpLanded {
        bumps: Vec<LandedBump>,
        /// Where the revision got the versions, for the dependencies git
        /// can place.
        landings: Vec<Landing>,
    },
    /// It fixes these issues, which are closed.
    FixesClosed { issues: Vec<ClosedIssue> },
    /// It duplicates these open changes, opened before it.
    Duplicates { earlier: Vec<u64> },
    /// It adds these end points, and edits others.
    EditsOthers {
        adds: Vec<String>,
        edits: Vec<Edited>,
    },
    /// It adds these items, which copy code at the revision.
    CopiesCode { copies: Vec<Added> },
    /// It has more effective lines than one review covers.
    TooLarge {
        effective: f64,
        hours: f64,
        one_review: f64,
    },
}

/// A closed issue that a change fixes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ClosedIssue {
    pub number: u64,
    pub title: String,
    pub url: String,
    pub closed_at: Option<Timestamp>,
    /// Why the issue was closed, as the source reports it: `completed`,
    /// `not_planned` or `duplicate`.
    pub reason: Option<String>,
    /// How the change claims to fix it.
    pub how: How,
}

/// A dependency bump, with the version the revision requires now.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LandedBump {
    pub name: String,
    pub from: String,
    pub to: String,
    /// The version the revision requires now, if its manifest lists the
    /// dependency. A bump the revision doesn't list hasn't landed.
    pub now: Option<String>,
    pub manifests: Vec<String>,
}

/// An end point that an addition edits, and the files it changes there.
/// The list is empty when the addition only moves files out of the end
/// point.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Edited {
    pub kind: String,
    pub endpoint: String,
    pub files: Vec<String>,
}

/// The name of each check, in the order the report lists them: the
/// checks that most likely mean a change can be closed come first.
pub const NAMES: [&str; 7] = [
    "already-merged",
    "bump-landed",
    "fixes-closed",
    "duplicates",
    "edits-others",
    "copies-code",
    "too-large",
];

impl Check {
    /// The check's name in [`NAMES`], which the JSON, the CSV and the page
    /// use.
    pub fn name(&self) -> &'static str {
        match self {
            Check::AlreadyMerged {} => NAMES[0],
            Check::BumpLanded { .. } => NAMES[1],
            Check::FixesClosed { .. } => NAMES[2],
            Check::Duplicates { .. } => NAMES[3],
            Check::EditsOthers { .. } => NAMES[4],
            Check::CopiesCode { .. } => NAMES[5],
            Check::TooLarge { .. } => NAMES[6],
        }
    }
}

/// A check's title, phrased as a description of a change that breaks
/// it.
pub fn title(name: &str) -> &'static str {
    match name {
        "already-merged" => "already merged",
        "bump-landed" => "bumps what the revision has",
        "fixes-closed" => "fixes a closed issue",
        "duplicates" => "duplicates an open pull request",
        "edits-others" => "adds an end point and edits others",
        "copies-code" => "copies existing code",
        "too-large" => "too large for one review",
        _ => "",
    }
}

/// A change to check, with what the report found about it.
pub struct Subject<'a> {
    pub item: &'a Item,
    pub classification: &'a Classification,
    /// The issues it claims to fix.
    pub claims: &'a [Fix],
    pub size: &'a Size,
    /// The dependencies it bumps; how many files it changes that aren't
    /// manifests or lock files; and how many manifests it does more to
    /// than bump versions.
    pub bumps: &'a [LandedBump],
    pub beyond_manifests: usize,
    pub beyond_bumps: usize,
}

/// The data the checks compare a change with.
pub struct Checker<'a> {
    pub repo: &'a str,
    pub classifier: &'a Classifier,
    pub one_review: f64,
    /// Duplicate pairs among the open changes.
    pub duplicates: &'a [Duplicate],
    /// The changes and issues in the snapshot, by number.
    pub changes: &'a HashMap<u64, &'a Item>,
    pub issues: &'a HashMap<u64, &'a Item>,
    /// The repeated code at the revision, and what each change does to
    /// it.
    pub repeats: &'a Repeats,
    /// The open changes that merge cleanly onto the revision, or onto the
    /// branch they merge into, and change nothing there (see
    /// [`Conflicts::adds_nothing`](crate::conflicts::Conflicts)).
    pub already_merged: &'a [u64],
    /// For each change whose bumps have all landed, where the revision
    /// got the versions (see [`crate::local::LocalFacts::landings`]).
    pub landings: &'a BTreeMap<u64, Vec<Landing>>,
}

impl Checker<'_> {
    /// Every check the change breaks, in the order of [`NAMES`]. A change
    /// that isn't open breaks none, because the checks are for changes
    /// that can still be revised.
    pub fn check(&self, subject: &Subject) -> Vec<Check> {
        if subject.item.state != ItemState::Open {
            return Vec::new();
        }
        [
            already_merged(subject.item.number, self.already_merged),
            bump_landed(
                subject.bumps,
                subject.beyond_manifests + subject.beyond_bumps,
                self.landings
                    .get(&subject.item.number)
                    .map_or(&[], Vec::as_slice),
            ),
            fixes_closed(subject.claims, self.repo, |n| self.issues.get(&n).copied()),
            duplicates(subject.item, self.duplicates, |n| {
                self.changes.get(&n).copied()
            }),
            edits_others(self.classifier, subject.item, subject.classification),
            copies_code(subject.item.number, self.repeats),
            too_large(subject.size, self.one_review),
        ]
        .into_iter()
        .flatten()
        .collect()
    }
}

/// Whether `number` is among `adds_nothing`, the changes that merge
/// cleanly onto the revision and change nothing there.
pub fn already_merged(number: u64, adds_nothing: &[u64]) -> Option<Check> {
    adds_nothing
        .contains(&number)
        .then_some(Check::AlreadyMerged {})
}

/// The change's bumps, when there are some, the revision has them all
/// (see [`manifest::landed_bump`]) and the change does nothing else: `beyond`
/// is how many files it changes that aren't manifests or lock files, plus
/// how many manifests it does more to than bump versions. `landings` is
/// where the revision got the versions.
pub fn bump_landed(bumps: &[LandedBump], beyond: usize, landings: &[Landing]) -> Option<Check> {
    let landed = !bumps.is_empty()
        && beyond == 0
        && bumps
            .iter()
            .all(|bump| manifest::landed_bump(&bump.from, &bump.to, bump.now.as_deref()));
    landed.then(|| Check::BumpLanded {
        bumps: bumps.to_vec(),
        landings: landings.to_vec(),
    })
}

/// The issues of `repo` among `fixes` that `issue` reports as closed.
/// Pull requests among them don't count.
pub fn fixes_closed<'a>(
    fixes: &[Fix],
    repo: &str,
    issue: impl Fn(u64) -> Option<&'a Item>,
) -> Option<Check> {
    let issues: Vec<ClosedIssue> = fixes
        .iter()
        .filter(|fix| fix.issue.repo == repo)
        .filter_map(|fix| {
            let issue = issue(fix.issue.number)?;
            (issue.kind == ItemKind::Issue && issue.state != ItemState::Open).then(|| ClosedIssue {
                number: issue.number,
                title: issue.title.clone(),
                url: issue.url.clone(),
                closed_at: issue.closed_at,
                reason: issue.state_reason.clone(),
                how: fix.how,
            })
        })
        .collect();
    (!issues.is_empty()).then_some(Check::FixesClosed { issues })
}

/// The numbers of the open changes that `item` duplicates and that were
/// opened before it. Of two changes opened in the same second, the one
/// with the lower number counts as earlier.
pub fn duplicates<'a>(
    item: &Item,
    duplicates: &[Duplicate],
    change: impl Fn(u64) -> Option<&'a Item>,
) -> Option<Check> {
    let earlier: BTreeSet<u64> = duplicates
        .iter()
        .filter_map(|duplicate| match duplicate.pair {
            (a, b) if a == item.number => Some(b),
            (a, b) if b == item.number => Some(a),
            _ => None,
        })
        .filter(|&number| {
            change(number).is_some_and(|other| {
                other.state == ItemState::Open
                    && (other.created_at, other.number) < (item.created_at, item.number)
            })
        })
        .collect();
    (!earlier.is_empty()).then(|| Check::Duplicates {
        earlier: earlier.into_iter().collect(),
    })
}

/// For a change of an `adds` type, the end points it edits besides those
/// it adds. An end point edited only in files that the type allows
/// (`allow_edits`) doesn't count.
pub fn edits_others(
    classifier: &Classifier,
    item: &Item,
    classification: &Classification,
) -> Option<Check> {
    let additions: Vec<_> = classification
        .types
        .iter()
        .filter(|t| t.adds.is_some())
        .collect();
    if additions.is_empty() {
        return None;
    }
    let also: BTreeSet<&str> = additions
        .iter()
        .flat_map(|t| t.also_changes.iter().map(String::as_str))
        .collect();
    let listed: Vec<&str> = item.change.as_ref().map_or_else(Vec::new, |change| {
        change.files.iter().map(|f| f.path.as_str()).collect()
    });
    let mut adds = Vec::new();
    let mut edits = Vec::new();
    for (kind, endpoints) in &classification.reach.endpoints {
        for (endpoint, touch) in endpoints {
            if *touch == Touch::Adds {
                adds.push(endpoint.clone());
                continue;
            }
            let within = |path: &str| classifier.endpoint_in(kind, path) == Some(endpoint.as_str());
            let files: Vec<String> = also
                .iter()
                .filter(|path| within(path))
                .map(|path| path.to_string())
                .collect();
            // The change has files here, but none of them is reported as
            // also changed, so they are all allowed edits.
            if files.is_empty() && listed.iter().any(|path| within(path)) {
                continue;
            }
            edits.push(Edited {
                kind: kind.clone(),
                endpoint: endpoint.clone(),
                files,
            });
        }
    }
    (!adds.is_empty() && !edits.is_empty()).then_some(Check::EditsOthers { adds, edits })
}

/// The items added by change `number` that copy code at the revision,
/// leaving out the shared versions it adds (see [`Added::shares`]).
pub fn copies_code(number: u64, repeats: &Repeats) -> Option<Check> {
    let adds = repeats.of(number).map_or(&[][..], |c| c.adds.as_slice());
    let copies: Vec<Added> = adds.iter().filter(|a| !a.shares).cloned().collect();
    (!copies.is_empty()).then_some(Check::CopiesCode { copies })
}

/// Whether `size` is more than one review covers.
pub fn too_large(size: &Size, one_review: f64) -> Option<Check> {
    (size.effective > one_review).then_some(Check::TooLarge {
        effective: size.effective,
        hours: size.hours,
        one_review,
    })
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;
    use crate::config::Config;
    use crate::model::{Change, ChangedFile, FileStatus, ItemRef};
    use crate::repo::Tree;

    const CONFIG: &str = r#"
        [repository]
        owner = "o"
        name = "n"

        [endpoints.models]
        paths = ["models/*"]
        exclude = ["models/mod.rs"]
        [endpoints.examples]
        paths = ["examples/*"]

        [[types.model-add]]
        adds = "models"
        allow_edits = ["models/mod.rs", "examples/llama/README.md"]
        [[types.model-change]]
        match = "all"
        files = "existing"
        paths = ["models/**", "examples/**"]
    "#;

    fn classifier() -> Classifier {
        let tree = Tree::from_files([
            "examples/llama/README.md",
            "examples/llama/main.rs",
            "models/gemma/mod.rs",
            "models/llama.rs",
            "models/mod.rs",
        ]);
        Classifier::new(&Config::parse(CONFIG).unwrap(), tree).unwrap()
    }

    fn at(day: u32) -> Timestamp {
        format!("2026-06-{day:02}T00:00:00Z").parse().unwrap()
    }

    fn item(number: u64, kind: ItemKind, state: ItemState, created: u32) -> Item {
        Item {
            repo: "o/n".into(),
            number,
            kind,
            url: format!("https://github.com/o/n/issues/{number}"),
            title: format!("item {number}"),
            body: String::new(),
            author: None,
            state,
            state_reason: None,
            created_at: at(created),
            updated_at: at(created),
            closed_at: None,
            labels: Vec::new(),
            thumbs_up: 0,
            comment_count: 0,
            change: None,
        }
    }

    fn change(number: u64, created: u32, files: &[(&str, FileStatus)]) -> Item {
        Item {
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
                file_count: files.len() as u64,
                commit_count: 1,
                files: files
                    .iter()
                    .map(|&(path, status)| ChangedFile {
                        path: path.into(),
                        status,
                        additions: 1,
                        deletions: 0,
                    })
                    .collect(),
                commits: Vec::new(),
                closes: Vec::new(),
            }),
            ..item(number, ItemKind::Change, ItemState::Open, created)
        }
    }

    fn fix(repo: &str, number: u64, how: How) -> Fix {
        Fix {
            issue: ItemRef {
                repo: repo.into(),
                number,
            },
            how,
        }
    }

    fn size(effective: f64) -> Size {
        Size {
            effective,
            classes: BTreeMap::new(),
            hours: effective / 400.0,
        }
    }

    use FileStatus::{Added, Modified, Renamed};

    #[test]
    fn a_fixed_issue_counts_only_when_it_is_known_and_closed() {
        let closed = Item {
            closed_at: Some(at(30)),
            state_reason: Some("not_planned".into()),
            ..item(10, ItemKind::Issue, ItemState::Closed, 1)
        };
        let open = item(11, ItemKind::Issue, ItemState::Open, 1);
        // A pull request with an issue's number isn't a closed issue.
        let pr = item(12, ItemKind::Change, ItemState::Merged, 1);
        let known = [closed, open, pr];
        let lookup = |n: u64| known.iter().find(|i| i.number == n);
        let fixes = [
            fix("o/n", 10, How::Body),
            fix("o/n", 11, How::Closes),
            fix("o/n", 12, How::Closes),
            // Not in the snapshot, so its state is unknown.
            fix("o/n", 13, How::Closes),
            fix("other/repo", 10, How::Closes),
        ];
        let Some(Check::FixesClosed { issues }) = fixes_closed(&fixes, "o/n", lookup) else {
            panic!("no check");
        };
        assert_eq!(
            issues,
            [ClosedIssue {
                number: 10,
                title: "item 10".into(),
                url: "https://github.com/o/n/issues/10".into(),
                closed_at: Some(at(30)),
                reason: Some("not_planned".into()),
                how: How::Body,
            }]
        );
        assert_eq!(fixes_closed(&fixes[1..], "o/n", lookup), None);
    }

    #[test]
    fn only_the_later_of_a_duplicate_pair_duplicates_the_other() {
        let changes = [
            change(1, 1, &[]),
            change(2, 5, &[]),
            change(3, 9, &[]),
            Item {
                state: ItemState::Closed,
                ..change(4, 2, &[])
            },
        ];
        let lookup = |n: u64| changes.iter().find(|i| i.number == n);
        let pair = |a, b| Duplicate {
            pair: (a, b),
            evidence: Vec::new(),
        };
        let pairs = [pair(1, 3), pair(2, 3), pair(1, 2), pair(3, 4), pair(4, 9)];
        assert_eq!(duplicates(&changes[0], &pairs, lookup), None);
        assert_eq!(
            duplicates(&changes[1], &pairs, lookup),
            Some(Check::Duplicates { earlier: vec![1] })
        );
        // #4 was opened first, but is closed.
        assert_eq!(
            duplicates(&changes[2], &pairs, lookup),
            Some(Check::Duplicates {
                earlier: vec![1, 2]
            })
        );
        // Of two opened in the same second, the higher number is the
        // later.
        let twins = [change(5, 3, &[]), change(6, 3, &[])];
        let lookup = |n: u64| twins.iter().find(|i| i.number == n);
        let pairs = [pair(5, 6)];
        assert_eq!(duplicates(&twins[0], &pairs, lookup), None);
        assert_eq!(
            duplicates(&twins[1], &pairs, lookup),
            Some(Check::Duplicates { earlier: vec![5] })
        );
    }

    #[test]
    fn an_addition_that_edits_another_end_point_breaks_its_check() {
        let classifier = classifier();
        let check = |item: &Item| edits_others(&classifier, item, &classifier.classify(item));
        // Adding a model with its example, and registering it, is one
        // addition.
        let alone = change(
            1,
            1,
            &[
                ("models/qwen.rs", Added),
                ("examples/qwen/main.rs", Added),
                ("models/mod.rs", Modified),
            ],
        );
        assert_eq!(check(&alone), None);
        // So is an allowed edit to another end point.
        let allowed = change(
            1,
            1,
            &[
                ("models/qwen.rs", Added),
                ("examples/llama/README.md", Modified),
            ],
        );
        assert_eq!(check(&allowed), None);
        let stray = change(
            1,
            1,
            &[
                ("models/qwen.rs", Added),
                ("models/gemma/mod.rs", Modified),
                ("models/gemma/text.rs", Added),
                ("examples/llama/main.rs", Modified),
                ("examples/llama/README.md", Modified),
            ],
        );
        assert_eq!(
            check(&stray),
            Some(Check::EditsOthers {
                adds: vec!["models/qwen.rs".into()],
                edits: vec![
                    Edited {
                        kind: "examples".into(),
                        endpoint: "examples/llama".into(),
                        files: vec!["examples/llama/main.rs".into()],
                    },
                    Edited {
                        kind: "models".into(),
                        endpoint: "models/gemma".into(),
                        files: vec!["models/gemma/mod.rs".into(), "models/gemma/text.rs".into()],
                    },
                ],
            })
        );
        // Editing end points without adding one isn't an addition.
        let edits = change(1, 1, &[("models/gemma/mod.rs", Modified)]);
        assert_eq!(check(&edits), None);
    }

    #[test]
    fn an_allowed_edit_counts_for_every_kind_its_end_point_is_of() {
        // `models/vit` is an end point of both kinds.
        let config = Config::parse(
            r#"
            [repository]
            owner = "o"
            name = "n"
            [endpoints.models]
            paths = ["models/*"]
            [endpoints.vision]
            paths = ["models/vit"]
            [[types.model-add]]
            adds = "models"
            allow_edits = ["models/vit/a.rs"]
            "#,
        )
        .unwrap();
        let tree = Tree::from_files(["models/vit/a.rs", "models/llama.rs"]);
        let classifier = Classifier::new(&config, tree).unwrap();
        let item = change(
            1,
            1,
            &[("models/qwen.rs", Added), ("models/vit/a.rs", Modified)],
        );
        let classification = classifier.classify(&item);
        assert_eq!(edits_others(&classifier, &item, &classification), None);
    }

    #[test]
    fn moving_files_out_of_an_end_point_edits_it() {
        let classifier = classifier();
        // A model moved into a module of its own, as Candle's #3325 moves
        // Gemma's models: the module is new, and the file it used to be is
        // edited.
        let item = change(1, 1, &[("models/llama/mod.rs", Renamed)]);
        let facts = crate::repo::Facts {
            files: vec![crate::repo::FileFacts {
                path: "models/llama/mod.rs".into(),
                old_path: Some("models/llama.rs".into()),
                ..Default::default()
            }],
            ..Default::default()
        };
        let classification = classifier.classify_with(&item, Some(&facts));
        let Some(Check::EditsOthers { edits, .. }) =
            edits_others(&classifier, &item, &classification)
        else {
            panic!("no check");
        };
        assert_eq!(
            edits,
            [Edited {
                kind: "models".into(),
                endpoint: "models/llama.rs".into(),
                files: Vec::new(),
            }]
        );
    }

    #[test]
    fn more_than_one_review_covers_is_too_large() {
        assert_eq!(too_large(&size(400.0), 400.0), None);
        assert_eq!(
            too_large(&size(401.0), 400.0),
            Some(Check::TooLarge {
                effective: 401.0,
                hours: 401.0 / 400.0,
                one_review: 400.0
            })
        );
    }

    #[test]
    fn a_change_that_is_not_open_breaks_nothing() {
        let classifier = classifier();
        let closed = Item {
            state: ItemState::Merged,
            ..change(1, 1, &[])
        };
        let changes = HashMap::new();
        let repeats = Repeats::default();
        let landings = BTreeMap::new();
        let checker = Checker {
            repo: "o/n",
            classifier: &classifier,
            one_review: 10.0,
            duplicates: &[],
            changes: &changes,
            issues: &changes,
            repeats: &repeats,
            already_merged: &[],
            landings: &landings,
        };
        let classification = classifier.classify(&closed);
        let large = size(400.0);
        let subject = |item| Subject {
            item,
            classification: &classification,
            claims: &[],
            size: &large,
            bumps: &[],
            beyond_manifests: 0,
            beyond_bumps: 0,
        };
        assert!(checker.check(&subject(&closed)).is_empty());
        let open = change(1, 1, &[]);
        assert_eq!(checker.check(&subject(&open))[0].name(), "too-large");
    }

    #[test]
    fn a_change_that_adds_nothing_to_the_revision_is_already_merged() {
        assert_eq!(
            already_merged(4036, &[4036, 4100]),
            Some(Check::AlreadyMerged {})
        );
        assert_eq!(already_merged(4037, &[4036, 4100]), None);
        assert_eq!(already_merged(4036, &[]), None);
        assert_eq!(Check::AlreadyMerged {}.name(), "already-merged");
    }

    #[test]
    fn bumps_the_revision_has_all_caught_up_with_have_landed() {
        let bump = |name: &str, to: &str, now: Option<&str>| LandedBump {
            name: name.into(),
            from: "0.1".into(),
            to: to.into(),
            now: now.map(String::from),
            manifests: vec!["Cargo.toml".into()],
        };
        let landed = [
            bump("minijinja", "3", Some("3")),
            bump("rand", "0.9.0", Some("0.9.2")),
        ];
        let check = bump_landed(&landed, 0, &[]).unwrap();
        assert_eq!(check.name(), "bump-landed");
        assert!(
            matches!(&check, Check::BumpLanded { bumps, landings } if bumps == &landed && landings.is_empty())
        );
        // One bump the revision lacks keeps the change open work, as does
        // any change beyond the bumps; a change with no bumps isn't one.
        let open = [
            bump("minijinja", "3", Some("3")),
            bump("pyo3", "0.30", Some("0.29")),
        ];
        assert_eq!(bump_landed(&open, 0, &[]), None);
        assert_eq!(bump_landed(&[bump("minijinja", "3", None)], 0, &[]), None);
        // A rollback asks for what the revision doesn't have.
        let rollback = LandedBump {
            from: "3".into(),
            to: "2".into(),
            ..bump("minijinja", "2", Some("3"))
        };
        assert_eq!(bump_landed(&[rollback], 0, &[]), None);
        assert_eq!(bump_landed(&landed, 1, &[]), None);
        assert_eq!(bump_landed(&[], 0, &[]), None);
    }

    #[test]
    fn checks_serialize_with_their_name() {
        let check = Check::Duplicates { earlier: vec![3] };
        assert_eq!(
            serde_json::to_string(&check).unwrap(),
            r#"{"check":"duplicates","earlier":[3]}"#
        );
        assert_eq!(
            serde_json::to_string(&Check::AlreadyMerged {}).unwrap(),
            r#"{"check":"already-merged"}"#
        );
    }
}
