//! The report: every change with its types, reach, scores and lane, and
//! the edges between changes. It is built once, from the snapshot and the
//! facts read from the work clone. `analyze` prints it as text, and
//! `report` writes it as HTML, CSV and JSON. Every format shows the same
//! parts, so a ranking can be explained from any of them.

mod csv;
mod html;
mod related;
mod text;
mod together;

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use anyhow::Result;
use jiff::Timestamp;
use serde::Serialize;

use crate::checks::{Check, Checker, LandedBump, Subject};
use crate::claims::{self, Claims};
use crate::classify::{Classifier, Touch};
use crate::codegraph::CodeGraph;
use crate::config::{Plan, PlanKind, Rank, Stacks, Waiting, title_regex};
use crate::conflicts::Conflicts;
use crate::fixes::{Finder, How};
use crate::fixtures::to_ascii_json;
use crate::local::LocalFacts;
use crate::manifest::{self, Bump};
use crate::model::{Item, ItemKind, ItemState};
use crate::order::{self, Candidate, Lane};
use crate::problems::{self, Problem};
use crate::repeats::Repeats;
use crate::repo::Facts;
use crate::scores::{self, OwnLines, Risk, Scorer, Size, Votes};
use crate::severity::Fixing;
use crate::summaries::{self, Ladders, Record};
use crate::topics::Topics;
use crate::workgraph::{self, Duplicate, Overlap, Stack, Work};

pub use csv::{csv, unclaimed_csv};
pub use html::html;
pub use related::related_text;
pub use text::text;
pub use together::{built_text, merge_message, together_text};

#[derive(Debug, Serialize)]
pub struct Report {
    /// `owner/name`.
    pub repository: String,
    /// The revision the changes are compared with, as given.
    pub rev: String,
    /// The commit the revision resolved to.
    pub commit: String,
    /// When the snapshot was last updated.
    pub synced_at: Option<Timestamp>,
    /// Who wrote the lines and gists the report carries, when any item
    /// has them (see [`Rungs`]).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub written: Option<Written>,
    /// How many end points of each kind the commit has.
    pub endpoints: BTreeMap<String, usize>,
    /// The reported changes, newest first.
    pub changes: Vec<ChangeReport>,
    /// For each topic, how many reported changes have it, how many issues
    /// are shown under it, and how many unclaimed issues it has. Topics
    /// with none of the three are left out.
    pub topics: Vec<TopicCount>,
    /// How many reported changes, issues and unclaimed issues have no topic.
    pub no_topic: Tally,
    /// The open issues that reported changes fix, by number.
    pub issues: Vec<IssueReport>,
    /// How many issues in the snapshot are open, whether a change fixes
    /// them or not.
    pub open_issues: usize,
    /// The open issues that no open change fixes: unclaimed work, the
    /// most wanted first (thumbs-up, then comments, then the oldest).
    pub unclaimed: Vec<UnclaimedIssue>,
    /// The issues in `issues`, grouped into problems: issues that share a
    /// fix and whose titles share a rare word are one problem.
    pub problems: Vec<Problem>,
    /// Each dependency that reported changes bump, the one bumped by the
    /// most changes first.
    pub bumped: Vec<BumpedDependency>,
    /// How many changes' facts were compared to find the edges below.
    /// Edges are found among all open changes, not only the reported ones.
    pub compared: usize,
    pub stacks: Vec<Stack>,
    pub series: Vec<Vec<u64>>,
    pub overlaps: Vec<Overlap>,
    /// What `git merge-tree` found: the changes that conflict with the
    /// revision, and the pairs that conflict with each other.
    pub conflicts: Conflicts,
    /// Code repeated at the revision, each family with the open changes
    /// that edit one of its copies.
    pub repeats: Repeats,
    /// The code graph at the revision, with the end points each reported
    /// change reaches and the chain by which it reaches each.
    pub graph: CodeGraph,
    pub duplicates: Vec<Duplicate>,
    pub clusters: Vec<Vec<u64>>,
    /// The exponents of the factors in a change's score.
    pub rank_weights: Rank,
    /// Each lane's changes in review order. A lane holds every open change
    /// as well as the reported ones, so a change's place doesn't depend on
    /// which changes are reported, and it may hold changes that aren't.
    pub lanes: BTreeMap<Lane, Vec<u64>>,
    /// What couldn't be found out, one line each.
    pub warnings: Vec<String>,
    /// How many effective lines one review can cover, for the too-large
    /// check.
    pub one_review: f64,
    /// How many effective lines are reviewed in an hour, for review times.
    pub lines_per_hour: f64,
    /// The target's rules for risk and lanes, which the page explains.
    pub rules: Rules,
    /// Merge plans for the first few changes of each lane and of each
    /// topic. `report` adds them after the report is built, since they
    /// need git.
    pub together: Vec<crate::together::Plan>,
    /// The plans whose sets were built (`report --built`). Each is shown
    /// with its plan.
    pub built: Vec<crate::fork::BuiltPlan>,
    /// What the project is, as a sentence from the target's config, for
    /// the line under the page's heading. It isn't part of the JSON.
    #[serde(skip)]
    pub about: Option<String>,
    /// The target's plans, each with the open pull requests in its scope
    /// (see [`Report::apply_plans`]).
    pub plans: Vec<PlanReport>,
}

/// A plan from the target's config (see [`crate::config::Plan`]), with
/// the open pull requests it bears on.
#[derive(Debug, Clone, Serialize)]
pub struct PlanReport {
    pub number: u64,
    pub name: String,
    pub kind: PlanKind,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub said: Option<String>,
    /// For a shared plan, the pull requests in its way; for a revamp, the
    /// fixes in its scope; for alternatives, the implementations. In
    /// review order.
    pub changes: Vec<u64>,
}

/// The rules in the target's config that set a change's risk tier and
/// lane, for the page to explain.
#[derive(Debug, Clone, Default, Serialize)]
pub struct Rules {
    /// Every type a change can have, in the config's order.
    pub types: Vec<String>,
    /// Patterns of the files that make any change to them high risk.
    pub careful: Vec<String>,
    /// The share of a kind's end points that a change must edit, and at
    /// least three of them, to be high risk.
    pub wide: f64,
    /// The most lines of shared source that a high-risk change with tests
    /// can have and still be lowered to medium, and that a change of only
    /// low-risk types can have and still be low risk.
    pub small: u64,
    /// Types that make a change low risk when it has no other types and at
    /// most `small` lines of shared source.
    pub low_types: Vec<String>,
    /// End point kinds that other code runs on: source lines in them count
    /// as shared source.
    pub depended_on: Vec<String>,
    /// Types never reviewed in a batch, so never in the fast lane.
    pub unbatched: Vec<String>,
    /// What sends a change to the waiting lane.
    #[serde(skip_serializing_if = "waits_for_nothing")]
    pub waiting: Waiting,
    /// The phrases that start a line of a description declaring the
    /// changes it is built on.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub declared: Vec<String>,
    /// Whether the target has rules for which changes are fixes (`[fixes]`).
    pub grades_fixes: bool,
    /// Whether the target asks what descriptions claim (`[claims]`).
    pub reads_claims: bool,
}

fn waits_for_nothing(waiting: &Waiting) -> bool {
    !waiting.any()
}

#[derive(Debug, Serialize)]
pub struct ChangeReport {
    pub number: u64,
    pub title: String,
    /// Its written line and gist, when a current record exists.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rungs: Option<Rungs>,
    /// Why it has no rungs, when the target's ladders file leaves a gap.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unwritten: Option<Unwritten>,
    pub url: String,
    pub author: Option<String>,
    pub draft: bool,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
    pub additions: u64,
    pub deletions: u64,
    /// How many files the source lists, and how many the change has. When
    /// fewer are listed, reach is partial.
    pub files_listed: usize,
    pub file_count: u64,
    pub types: Vec<TypeReport>,
    pub machines: Vec<String>,
    pub topics: Vec<TopicTag>,
    /// For each kind, the end points it adds and edits, and those it
    /// reaches through references to the code it edits.
    pub reach: BTreeMap<String, TouchedEndPoints>,
    /// Changed files that are in no end point.
    pub shared_files: Vec<String>,
    pub size: Size,
    /// Whether size and risk count only its own commits, as they do for a
    /// stacked change.
    pub own_commits: bool,
    /// The source listed fewer files than the change has, so its size is a
    /// lower bound.
    pub partial: bool,
    pub risk: Risk,
    pub votes: Votes,
    /// Why it isn't ready for review (see [`Waiting::reasons`]). It is in
    /// the waiting lane when this isn't empty.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub waiting: Vec<String>,
    pub lane: Lane,
    /// Its place in its lane's review order ([`Report::lanes`]), counting
    /// from 1.
    pub rank: usize,
    /// Whether it is a draft with a ready change after it in its lane,
    /// reported or not. Drafts otherwise go after ready changes, so a
    /// change stacked on it, or its duplicate cluster, moved it ahead.
    pub ahead_of_ready: bool,
    /// The score its place comes from: see [`Candidate::score`].
    pub score: f64,
    /// Whether it is a fix, and how serious what it fixes is. A fix at
    /// least as serious as `[rank] fixes_first` comes first in its lane.
    pub fix: Option<Fixing>,
    /// What its title and description say about speed, hardware,
    /// benchmarks and tests, when the target asks (`[claims]`). These are
    /// what the author wrote, not facts the tool checked.
    pub claims: Option<Claims>,
    /// The branch it merges into, when that isn't the revision's branch:
    /// the branch it targets, or, when it targets another change's branch,
    /// the one that change merges into. It is compared with that branch,
    /// and only with the other changes that merge into it.
    pub branch: Option<String>,
    /// The open changes it conflicts with: each merges cleanly onto the
    /// revision, as this one does, but the two don't merge together.
    pub conflicts: Vec<u64>,
    /// It doesn't merge cleanly onto the revision, or onto the branch it
    /// merges into, so its conflicts with other changes aren't known.
    pub conflicts_with_rev: bool,
    /// How many copies of repeated code it replaces with a shared version,
    /// counted by [`crate::repeats::ChangeCopies::replaced`]. Which copies
    /// they are is in [`Report::repeats`].
    pub replaced: usize,
    /// Its duplicate cluster, as an index into [`Report::clusters`].
    pub cluster: Option<usize>,
    /// The open changes stacked directly on it.
    pub base_of: Vec<u64>,
    /// The dependencies whose required version it changes.
    pub bumps: Vec<BumpReport>,
    /// For a change with bumps, how many files it changes that aren't
    /// Cargo manifests or lock files: what it does besides the bumps.
    pub beyond_manifests: usize,
    /// The principle checks it breaks, in the order of
    /// [`crate::checks::NAMES`].
    pub checks: Vec<Check>,
    /// The plans it bears on (see [`PlanReport::changes`]).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub plans: Vec<u64>,
    /// Why it may be closed rather than reviewed, if it looks that way
    /// (see [`MayClose`]). A person still decides.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub may_close: Option<MayClose>,
}

/// A dependency a change bumps, with the manifests it bumps it in.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct BumpReport {
    pub name: String,
    pub from: String,
    pub to: String,
    /// The version the revision requires now, if it lists the dependency.
    pub now: Option<String>,
    pub manifests: Vec<String>,
}

/// The changes that bump one dependency. Two that bump it in the same
/// manifest conflict, since each changes the same line. In different
/// manifests they don't, though the versions may then need to agree.
#[derive(Debug, Serialize)]
pub struct BumpedDependency {
    pub name: String,
    /// In review order: by lane, then by place.
    pub changes: Vec<u64>,
    /// The manifests in which more than one of them bumps it.
    pub conflicts: Vec<String>,
}

impl ChangeReport {
    /// What it is compared with: the branch it merges into, or else `rev`.
    pub fn compared_with<'a>(&'a self, rev: &'a str) -> &'a str {
        self.branch.as_deref().unwrap_or(rev)
    }

    pub fn has_topic(&self, name: &str) -> bool {
        self.topics.iter().any(|t| t.name == name)
    }

    /// The size of its blast radius over every kind of end point.
    pub fn radius(&self) -> usize {
        self.reach.values().map(TouchedEndPoints::radius).sum()
    }
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct TouchedEndPoints {
    pub added: Vec<String>,
    pub edited: Vec<String>,
    /// End points it doesn't add or edit whose code refers to code it
    /// edits, directly or through other code: see [`Report::graph`].
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reached: Vec<String>,
    /// How many of the end points it edits the revision has since removed
    /// or renamed.
    #[serde(skip)]
    pub gone: usize,
}

impl TouchedEndPoints {
    /// The size of its blast radius: the end points it edits that the
    /// revision still has, plus those it reaches.
    pub fn radius(&self) -> usize {
        self.edited.len() - self.gone + self.reached.len()
    }
}

#[derive(Debug, Serialize)]
pub struct TypeReport {
    pub name: String,
    /// For an `adds` type, the kind of end point it adds.
    pub adds: Option<String>,
    /// For an `adds` type, the other files the change touches besides the
    /// addition, grouped by end point or else by top-level directory, the
    /// largest group first.
    pub also_changes: Vec<Group>,
}

#[derive(Debug, Serialize)]
pub struct Group {
    pub label: String,
    /// Whether the label is an end point rather than a directory.
    pub endpoint: bool,
    pub paths: Vec<String>,
}

/// A topic of a change, from the change's own rules or from issues it
/// fixes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TopicTag {
    pub name: String,
    /// The fixed issues the topic comes from, when the change's own rules
    /// don't give it.
    pub from: Vec<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TopicCount {
    pub name: String,
    pub changes: usize,
    /// Issues shown under the topic: see [`Report::issue_topics`].
    pub issues: usize,
    /// Unclaimed issues under the topic, by their own rules.
    pub unclaimed: usize,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct Tally {
    pub changes: usize,
    pub issues: usize,
    pub unclaimed: usize,
}

/// An item's written rungs: the tag that names it, the line that stands
/// in for its title, the gist that extends the line and the summary that
/// extends the gist, written by a model from the item's own text (see
/// `summaries`). Marked as a model's in [`Report::written`]. Absent when
/// the item has no current record; the page then shows the title.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Rungs {
    pub tag: String,
    pub line: String,
    pub gist: String,
    pub summary: String,
}

impl Rungs {
    /// A record from before the tag and the summary stands in with its
    /// line and its gist for them.
    fn of(record: &Record) -> Rungs {
        let or = |text: &str, instead: &str| {
            if text.trim().is_empty() {
                instead
            } else {
                text
            }
            .to_string()
        };
        Rungs {
            tag: or(&record.tag, &record.line),
            line: record.line.clone(),
            gist: record.gist.clone(),
            summary: or(&record.summary, &record.gist),
        }
    }
}

/// The current record of each item that has one, found once per build:
/// deciding whether a record is current hashes the item's text.
fn current_records<'a>(ladders: &'a Ladders, items: &[Item]) -> HashMap<u64, &'a Record> {
    items
        .iter()
        .filter_map(|item| ladders.current(item).map(|record| (item.number, record)))
        .collect()
}

/// The rungs an item has, if its record is current and its line says
/// something.
fn rungs_of(current: &HashMap<u64, &Record>, number: u64) -> Option<Rungs> {
    current
        .get(&number)
        .filter(|record| !record.line.trim().is_empty())
        .map(|record| Rungs::of(record))
}

/// Why an item shows its title though the page has written lines: a gap
/// in the committed ladders file, which a run of `ladders` closes. The
/// daily report cannot ask a model, so it reads that file as committed
/// and marks each gap on the page instead of hiding it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Unwritten {
    /// No record, or one with no line: new since the last run.
    Missing,
    /// A record written from older text or under an older prompt.
    Stale,
}

impl Unwritten {
    /// Its name on the page, as `data-unwritten` and in the JSON.
    pub fn name(self) -> &'static str {
        match self {
            Unwritten::Missing => "missing",
            Unwritten::Stale => "stale",
        }
    }

    /// Why the item shows its title, for its tooltip.
    pub fn reason(self) -> &'static str {
        match self {
            Unwritten::Missing => "No line written yet: new since the lines were last written",
            Unwritten::Stale => "Its line is out of date: the item changed since it was written",
        }
    }
}

/// The gap an item without rungs has, if the target has a ladders file at
/// all: with none, every item shows its title and none is marked.
fn unwritten_of(
    ladders: &Ladders,
    current: &HashMap<u64, &Record>,
    number: u64,
) -> Option<Unwritten> {
    if ladders.records.is_empty() || rungs_of(current, number).is_some() {
        return None;
    }
    match ladders.records.get(&number) {
        Some(record) if !current.contains_key(&number) && !record.line.trim().is_empty() => {
            Some(Unwritten::Stale)
        }
        _ => Some(Unwritten::Missing),
    }
}

/// Who wrote the rungs: for the help and the JSON, so a reader can weigh
/// a model's text against the rest, which rules produce.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Written {
    /// The models, as the transport names them, each once.
    pub models: Vec<String>,
    /// The prompt version the records were written under.
    pub prompt: String,
    /// How many open items have rungs.
    pub items: usize,
    /// How many open items there are.
    pub open: usize,
    /// How many open items show their titles for want of a record.
    pub missing: usize,
    /// How many open items show their titles because their record is
    /// stale.
    pub stale: usize,
}

/// Who wrote the rungs of the open items, if any has them.
fn written(ladders: &Ladders, current: &HashMap<u64, &Record>, items: &[Item]) -> Option<Written> {
    let open: Vec<&Item> = items
        .iter()
        .filter(|i| i.state == ItemState::Open)
        .collect();
    let shown: Vec<&Record> = open
        .iter()
        .filter(|item| rungs_of(current, item.number).is_some())
        .map(|item| current[&item.number])
        .collect();
    let gaps: Vec<Unwritten> = open
        .iter()
        .filter_map(|item| unwritten_of(ladders, current, item.number))
        .collect();
    if shown.is_empty() && gaps.is_empty() {
        return None;
    }
    // When every record is stale, as after a new prompt version, the
    // models named are those of the stale records, so the help still
    // explains the marks.
    let models: BTreeSet<&str> = if shown.is_empty() {
        open.iter()
            .filter_map(|item| ladders.records.get(&item.number))
            .map(|r| r.model.as_str())
            .collect()
    } else {
        shown.iter().map(|r| r.model.as_str()).collect()
    };
    let count = |kind: Unwritten| gaps.iter().filter(|&&g| g == kind).count();
    Some(Written {
        models: models.into_iter().map(String::from).collect(),
        prompt: summaries::PROMPT_VERSION.to_string(),
        items: shown.len(),
        open: open.len(),
        missing: count(Unwritten::Missing),
        stale: count(Unwritten::Stale),
    })
}

#[derive(Debug, Serialize)]
pub struct IssueReport {
    pub number: u64,
    pub title: String,
    /// Its written line and gist, when a current record exists.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rungs: Option<Rungs>,
    /// Why it has no rungs, when the target's ladders file leaves a gap.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unwritten: Option<Unwritten>,
    pub url: String,
    pub votes: u64,
    /// The topics its own rules give it. It is also shown under the topics
    /// of the changes that fix it: see [`Report::issue_topics`].
    pub topics: Vec<String>,
    /// The reported changes that fix it, and how each fix was found.
    pub fixed_by: Vec<(u64, How)>,
    /// Its problem, as an index into [`Report::problems`].
    pub problem: usize,
}

/// An open issue that no open change fixes. Everything here is in the
/// snapshot, so the list needs no more fetching than the report does.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct UnclaimedIssue {
    pub number: u64,
    pub title: String,
    /// Its written line and gist, when a current record exists.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rungs: Option<Rungs>,
    /// Why it has no rungs, when the target's ladders file leaves a gap.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unwritten: Option<Unwritten>,
    pub url: String,
    pub author: Option<String>,
    /// Thumbs-up on the issue.
    pub votes: u64,
    pub comments: u64,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
    pub labels: Vec<String>,
    /// The topics its own rules give it.
    pub topics: Vec<String>,
    /// Open changes that mention it without fixing it, ascending.
    pub mentioned_by: Vec<u64>,
    /// Other open issues whose titles are alike (see
    /// [`problems::alike`]), which may report the same thing.
    pub alike: Vec<Alike>,
    /// Days since it was opened, at the snapshot's time.
    pub age_days: i64,
    /// Days since anything happened on it (its last update), at the
    /// snapshot's time.
    pub quiet_days: i64,
    /// Whether its title is a question ("How to ...?", "Any plan to
    /// ...?"), which an answer closes rather than a change.
    pub question: bool,
    /// Why it may be closed without a change, if it looks that way: quiet
    /// for [`STALE_DAYS`] or more, no thumbs-up, and a question, or no
    /// comments, or an author whose account is gone. Empty otherwise. A
    /// person still decides; this only says where to look first.
    pub may_close: Vec<String>,
}

/// Why an open pull request may be closed rather than reviewed: the
/// strongest of these that holds. It only says where to look first; a
/// person decides, and a fix is never closed for being quiet or
/// unrequested.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "reason", rename_all = "kebab-case")]
pub enum MayClose {
    /// What it does is done: it is already merged, its bump already
    /// landed, or the issue it fixes is closed (the checks of those
    /// names).
    Superseded { checks: Vec<String> },
    /// It duplicates open pull requests opened before it, which are kept.
    Duplicate { earlier: Vec<u64> },
    /// Not a fix, it patches one model's copy of what a shared plan
    /// replaces with one piece, and changes nothing shared: it is in the
    /// plan's way.
    Covered { plan: u64 },
    /// Not a fix, quiet for [`ABANDONED_DAYS`] or more, no longer merges
    /// onto the revision, and no votes.
    Abandoned { quiet_days: i64 },
    /// Not a fix, no votes, no issue it fixes, and quiet for
    /// [`UNREQUESTED_DAYS`] or more: a change nobody asked for that its
    /// author has left. Ask the author before closing.
    Unrequested { quiet_days: i64 },
}

/// How long a pull request that conflicts and has no votes must have been
/// quiet, in days, to count as abandoned.
pub const ABANDONED_DAYS: i64 = 365;

/// How long an unrequested pull request must have been quiet, in days.
pub const UNREQUESTED_DAYS: i64 = 180;

impl MayClose {
    /// Its name on the page and in the CSV.
    pub fn name(&self) -> &'static str {
        match self {
            MayClose::Superseded { .. } => "superseded",
            MayClose::Duplicate { .. } => "duplicate",
            MayClose::Covered { .. } => "covered",
            MayClose::Abandoned { .. } => "abandoned",
            MayClose::Unrequested { .. } => "unrequested",
        }
    }
}

/// Why `change` may be closed, `now` being the snapshot's time.
fn change_may_close(change: &ChangeReport, now: Timestamp) -> Option<MayClose> {
    let named = |names: &[&str]| -> Vec<String> {
        (change.checks.iter())
            .map(Check::name)
            .filter(|name| names.contains(name))
            .map(String::from)
            .collect()
    };
    let done = named(&["already-merged", "bump-landed", "fixes-closed"]);
    if !done.is_empty() {
        return Some(MayClose::Superseded { checks: done });
    }
    let earlier = change.checks.iter().find_map(|check| match check {
        Check::Duplicates { earlier } => Some(earlier.clone()),
        _ => None,
    });
    if let Some(earlier) = earlier {
        return Some(MayClose::Duplicate { earlier });
    }
    // A fix is never closed for being quiet: the bug is still there.
    if change.fix.is_some() {
        return None;
    }
    let quiet_days = (now - change.updated_at).as_hours().max(0) / 24;
    let votes = change.votes.total();
    if quiet_days >= ABANDONED_DAYS && change.conflicts_with_rev && votes == 0 {
        return Some(MayClose::Abandoned { quiet_days });
    }
    let unrequested = votes == 0 && change.votes.through.is_empty();
    (unrequested && quiet_days >= UNREQUESTED_DAYS).then_some(MayClose::Unrequested { quiet_days })
}

/// How long an issue must have been quiet, in days, before it may be
/// closed without a change (see [`UnclaimedIssue::may_close`]).
pub const STALE_DAYS: i64 = 365;

/// Whether `title` asks something rather than reports or requests it: it
/// ends in a question mark (the fullwidth one too), opens with a question
/// word or an auxiliary ("How to", "Is there", "Can I") that is not
/// negated ("Can't load", "Does not build" report something), or asks for
/// plans or a way. A tag in front, "[Question]" or "Rust:", is skipped.
pub fn is_question(title: &str) -> bool {
    use regex::Regex;
    use std::sync::LazyLock;
    // A bracketed tag or a single word ending in a colon, which labels
    // the title without being part of its sentence.
    static PREFIX: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^\W*(\[[^\]]*\]:?|[\w-]+:)\s*").unwrap());
    static ASKS: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r"(?i)[?\x{FF1F}]\s*$|^\W*(how|what|why|where|which|is|are|does|do|can|could|should|would|any|anyone|has|have|will)\b|\bany (plans?|ideas?|way|chance|interest)\b",
        )
        .unwrap()
    });
    // The apostrophe may be the typewriter one or the curly one, U+2019.
    static NEGATED: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r"(?i)^\W*(is|are|does|do|can|could|should|would|has|have|will)(n['\x{2019}]t|['\x{2019}]t|\s+not)\b",
        )
        .unwrap()
    });
    let end = title.trim_end();
    if end.ends_with('?') || end.ends_with('\u{FF1F}') {
        return true;
    }
    let sentence = PREFIX.replace(title, "");
    ASKS.is_match(&sentence) && !NEGATED.is_match(&sentence)
}

/// Why an issue may be closed without a change: see
/// [`UnclaimedIssue::may_close`].
fn may_close(issue: &Item, quiet_days: i64, question: bool) -> Vec<String> {
    if quiet_days < STALE_DAYS || issue.thumbs_up > 0 {
        return Vec::new();
    }
    let mut why = Vec::new();
    if question {
        why.push("a question".to_string());
    }
    if issue.comment_count == 0 {
        why.push("no thumbs-up or comments".to_string());
    }
    if issue.author.is_none() {
        why.push("its author's account is gone".to_string());
    }
    if why.is_empty() {
        return why;
    }
    let years = quiet_days / 365;
    why.insert(
        0,
        match years {
            1 => "quiet for a year".to_string(),
            n => format!("quiet for {n} years"),
        },
    );
    why
}

/// An open issue with a title like an unclaimed issue's.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Alike {
    pub number: u64,
    /// The rare words the two titles share.
    pub words: Vec<String>,
    /// Whether an open change fixes it: if so, that fix may close the
    /// unclaimed issue too.
    pub fixed: bool,
}

/// What a report is built from.
pub struct Inputs<'a> {
    pub repo: &'a str,
    pub rev: &'a str,
    pub commit: &'a str,
    pub synced_at: Option<Timestamp>,
    pub classifier: &'a Classifier,
    pub scorer: &'a Scorer,
    pub topics: &'a Topics,
    /// Types never reviewed in a batch (`[lanes] unbatched`).
    pub unbatched: &'a [String],
    /// What makes a change wait (`[lanes.waiting]`).
    pub waiting: &'a Waiting,
    /// How descriptions declare stacks (`[stacks]`).
    pub stacks: &'a Stacks,
    /// The exponents of the review order's factors (`[rank]`).
    pub rank: &'a Rank,
    /// What reads the claims in titles and descriptions (`[claims]`).
    pub claims: &'a claims::Reader,
    /// Every stored item of the repository, changes and issues.
    pub items: &'a [Item],
    /// The changes to report: these numbers, whatever their state, or
    /// every open change when this is empty.
    pub numbers: &'a [u64],
    /// Facts for every open change and every reported one (see
    /// [`related()`]).
    pub gathered: &'a LocalFacts,
    /// Code repeated at the revision.
    pub repeats: &'a Repeats,
    /// The code graph at the revision.
    pub graph: &'a CodeGraph,
    /// The written rungs of the items, by number (see `summaries`).
    pub ladders: &'a Ladders,
}

/// Whether `item` is one of the changes to report.
fn reported(item: &Item, numbers: &[u64]) -> bool {
    item.kind == ItemKind::Change
        && if numbers.is_empty() {
            item.state == ItemState::Open
        } else {
            numbers.contains(&item.number)
        }
}

/// The dependencies a change bumps according to its facts, one entry per
/// bump with the manifests it is in, and, if there are any, how many files
/// the change touches that aren't manifests or lock files, and how many
/// manifests it does more to than bump versions.
fn bumps_of(facts: Option<&Facts>) -> (Vec<BumpReport>, usize, usize) {
    let Some(facts) = facts else {
        return (Vec::new(), 0, 0);
    };
    let mut bumps: BTreeMap<&Bump, Vec<String>> = BTreeMap::new();
    for file in &facts.files {
        for bump in &file.bumps {
            bumps.entry(bump).or_default().push(file.path.clone());
        }
    }
    if bumps.is_empty() {
        return (Vec::new(), 0, 0);
    }
    let beyond = facts
        .files
        .iter()
        .filter(|f| !manifest::is_manifest(&f.path))
        .count();
    let beyond_bumps = facts.files.iter().filter(|f| f.beyond_bumps).count();
    let bumps = bumps
        .into_iter()
        .map(|(bump, manifests)| BumpReport {
            name: bump.name.clone(),
            from: bump.from.clone(),
            to: bump.to.clone(),
            now: bump.now.clone(),
            manifests,
        })
        .collect();
    (bumps, beyond, beyond_bumps)
}

/// The dependencies that `changes` bump, each with the changes that bump
/// it in review order. The dependency bumped by the most changes comes
/// first.
fn bumped(changes: &[ChangeReport]) -> Vec<BumpedDependency> {
    let mut by_name: BTreeMap<&str, Vec<&ChangeReport>> = BTreeMap::new();
    for change in changes {
        let names: BTreeSet<&str> = change.bumps.iter().map(|b| b.name.as_str()).collect();
        for name in names {
            by_name.entry(name).or_default().push(change);
        }
    }
    let mut bumped: Vec<BumpedDependency> = by_name
        .into_iter()
        .map(|(name, mut changes)| {
            changes.sort_by_key(|c| (c.lane, c.rank));
            let manifests = changes.iter().map(|c| {
                c.bumps
                    .iter()
                    .filter(|b| b.name == name)
                    .flat_map(|b| b.manifests.iter().map(String::as_str))
                    .collect::<BTreeSet<&str>>()
            });
            BumpedDependency {
                name: name.to_string(),
                changes: changes.iter().map(|c| c.number).collect(),
                conflicts: shared(manifests),
            }
        })
        .collect();
    bumped.sort_by_key(|b| std::cmp::Reverse(b.changes.len()));
    bumped
}

/// The manifests that appear in more than one of the sets in `each`.
fn shared<'a>(each: impl IntoIterator<Item = BTreeSet<&'a str>>) -> Vec<String> {
    let mut seen: BTreeMap<&str, usize> = BTreeMap::new();
    for manifests in each {
        for manifest in manifests {
            *seen.entry(manifest).or_default() += 1;
        }
    }
    seen.into_iter()
        .filter(|(_, n)| *n > 1)
        .map(|(manifest, _)| manifest.to_string())
        .collect()
}

/// The changes whose facts a report needs: every open change, since edges
/// are found among all of them, and the reported ones.
pub fn related<'a>(items: &'a [Item], numbers: &[u64]) -> Vec<&'a Item> {
    items
        .iter()
        .filter(|item| {
            item.kind == ItemKind::Change
                && (item.state == ItemState::Open || reported(item, numbers))
        })
        .collect()
}

impl Report {
    /// Files the open pull requests under the `plans` they bear on. A
    /// change in a shared plan's scope that is not a fix, touches exactly
    /// one model and changes no shared file, all its files listed, is in
    /// the plan's way, and may close for it unless it may close for a
    /// stronger reason (done already or a duplicate). A revamp lists the fixes in its scope, and
    /// alternatives list every change in theirs; neither closes anything.
    /// `items` are the snapshot's, which say which changes are open.
    pub fn apply_plans(&mut self, plans: &[Plan], items: &[Item]) {
        let open: BTreeSet<u64> = (items.iter())
            .filter(|i| i.kind == ItemKind::Change && i.state == ItemState::Open)
            .map(|i| i.number)
            .collect();
        let mut reports = Vec::new();
        for plan in plans {
            let title = plan.title.as_deref().and_then(|p| title_regex(p).ok());
            let title_not = plan.title_not.as_deref().and_then(|p| title_regex(p).ok());
            let in_scope = |change: &ChangeReport| {
                let topic = (change.topics.iter()).any(|t| plan.topics.contains(&t.name));
                let titled = title.as_ref().is_some_and(|re| re.is_match(&change.title));
                let excluded = title_not
                    .as_ref()
                    .is_some_and(|re| re.is_match(&change.title));
                (topic || titled) && !excluded
            };
            let mut changes: Vec<&mut ChangeReport> = (self.changes.iter_mut())
                .filter(|c| open.contains(&c.number) && in_scope(c))
                .filter(|c| match plan.kind {
                    PlanKind::Shared => {
                        // Only a complete file list shows that nothing
                        // shared and no other model changes.
                        c.fix.is_none()
                            && c.files_listed as u64 >= c.file_count
                            && c.shared_files.is_empty()
                            && {
                                let models = c.reach.get("models");
                                models.map_or(0, |m| m.added.len() + m.edited.len()) == 1
                            }
                    }
                    PlanKind::Revamp => c.fix.is_some(),
                    PlanKind::Alternatives => true,
                })
                .collect();
            changes.sort_by_key(|c| (c.lane, c.rank));
            for change in &mut changes {
                change.plans.push(plan.number);
                let stronger = matches!(
                    change.may_close,
                    Some(
                        MayClose::Superseded { .. }
                            | MayClose::Duplicate { .. }
                            | MayClose::Covered { .. }
                    )
                );
                if plan.kind == PlanKind::Shared && !stronger {
                    change.may_close = Some(MayClose::Covered { plan: plan.number });
                }
            }
            reports.push(PlanReport {
                number: plan.number,
                name: plan.name.clone(),
                kind: plan.kind,
                said: plan.said.clone(),
                changes: changes.iter().map(|c| c.number).collect(),
            });
        }
        self.plans = reports;
    }

    pub fn build(inputs: &Inputs) -> Report {
        let Inputs {
            repo,
            classifier,
            scorer,
            topics,
            gathered,
            ..
        } = *inputs;
        let current_rungs = current_records(inputs.ladders, inputs.items);
        // Every open change, and every reported one, is scored and placed
        // in its lane, so a reported change's place doesn't depend on which
        // other changes are reported.
        let mut related_changes = related(inputs.items, inputs.numbers);
        related_changes.sort_by_key(|item| std::cmp::Reverse(item.number));
        let issues: HashMap<u64, &Item> = inputs
            .items
            .iter()
            .filter(|item| item.kind == ItemKind::Issue)
            .map(|issue| (issue.number, issue))
            .collect();
        let changes: HashMap<u64, &Item> = related(inputs.items, inputs.numbers)
            .into_iter()
            .map(|item| (item.number, item))
            .collect();

        // Changes that merge into different branches are never merged with
        // each other, so a change is compared only with the changes that
        // merge into the same branch. A backport contains the same patches as the
        // change it backports and says it fixes the same issue, but it is
        // neither stacked on that change nor the same work.
        let branch = |n: u64| gathered.branch(n);
        // For each compared change, the compared changes its description
        // declares it is built on.
        let finder = Finder::new(repo);
        let declared: workgraph::DeclaredBases = changes
            .values()
            .filter_map(|item| {
                let bases: BTreeSet<u64> = finder
                    .declared(&item.body, &inputs.stacks.phrases)
                    .into_iter()
                    .filter(|base| *base != item.number && changes.contains_key(base))
                    .collect();
                (!bases.is_empty()).then(|| (item.number, bases.into_iter().collect()))
            })
            .collect();
        let mut by_branch: BTreeMap<Option<&str>, Vec<&Facts>> = BTreeMap::new();
        for facts in &gathered.facts {
            by_branch
                .entry(branch(facts.number))
                .or_default()
                .push(facts);
        }
        let mut stacks: Vec<Stack> = by_branch
            .values()
            .flat_map(|facts| workgraph::stacks_of(facts, &declared))
            .collect();
        let at: HashMap<u64, usize> = gathered
            .facts
            .iter()
            .enumerate()
            .map(|(i, f)| (f.number, i))
            .collect();
        stacks.sort_by_key(|stack| at[&stack.number]);
        let series = workgraph::series(&stacks);
        // A change and a change it is stacked on, whether declared or found
        // by commits, don't count as conflicting or overlapping: merging
        // the base first settles what they share. The conflict search
        // already skips stacks found by commits; this also drops declared
        // ones.
        let stacked = workgraph::stacked_pairs(&stacks);
        let conflicts = Conflicts {
            with_rev: gathered.conflicts.with_rev.clone(),
            pairs: (gathered.conflicts.pairs.iter())
                .filter(|conflict| !stacked.contains(&conflict.pair))
                .cloned()
                .collect(),
            adds_nothing: gathered.conflicts.adds_nothing.clone(),
        };
        let works: Vec<Work> = gathered
            .facts
            .iter()
            .filter_map(|facts| {
                let item = changes.get(&facts.number)?;
                Some(Work {
                    facts,
                    title: &item.title,
                    closes: item.change.as_ref().map_or(&[], |change| &change.closes),
                    declares: declared.get(&facts.number).map_or(&[], Vec::as_slice),
                })
            })
            .collect();
        // Overlaps are found pair by pair, so pairs on different branches
        // are dropped afterward; duplicates are found on each branch
        // separately.
        let mut overlaps = workgraph::overlaps(&gathered.facts);
        overlaps.retain(|overlap| {
            branch(overlap.pair.0) == branch(overlap.pair.1) && !stacked.contains(&overlap.pair)
        });
        let duplicates = workgraph::duplicates_by(&works, branch);
        let clusters = workgraph::clusters(&duplicates);

        let checker = Checker {
            repo,
            classifier,
            one_review: scorer.one_review(),
            duplicates: &duplicates,
            changes: &changes,
            issues: &issues,
            repeats: inputs.repeats,
            already_merged: &conflicts.adds_nothing,
            landings: &gathered.landings,
        };
        let mut issue_topics: HashMap<u64, Vec<String>> = HashMap::new();
        let mut topics_of_issue = |number: u64| -> Vec<String> {
            issue_topics
                .entry(number)
                .or_insert_with(|| topics.of(issues[&number], &[], &[]))
                .clone()
        };
        let mut reports = Vec::new();
        let at_rev = classifier.endpoints();
        for &item in &related_changes {
            let current = gathered.current(item.number);
            let classification = classifier.classify_with(item, current);
            let machines = gathered
                .facts(item.number)
                .map_or_else(Vec::new, |facts| classifier.machines(facts));
            // Scores must describe the same head as the classification.
            // For a head that moved since the snapshot, the stack and facts
            // describe the newer head, so they are left out and the
            // snapshot's file list is used.
            // A change declared to be built on others, but whose commits
            // contain none of theirs, is all its own work: its diff is its
            // size. Summing its commits instead would count a line twice
            // where two commits change it.
            let stack = stacks.iter().find(|stack| {
                stack.number == item.number
                    && current.is_some_and(|facts| stack.new_commits < facts.commits.len())
            });
            let own = OwnLines::of(item, stack);
            let risk = scorer.risk(classifier, &own, &classification, current);
            let fixes = finder.fixes(item, |number| issues.contains_key(&number));
            let votes = scores::votes(item, &fixes, |issue| {
                (issue.repo == repo)
                    .then(|| issues.get(&issue.number).copied())
                    .flatten()
            });
            let mut reach: BTreeMap<String, TouchedEndPoints> = BTreeMap::new();
            for (kind, endpoints) in &classification.reach.endpoints {
                let touched = reach.entry(kind.clone()).or_default();
                let listed = at_rev.get(kind.as_str()).copied().unwrap_or_default();
                for (endpoint, touch) in endpoints {
                    match touch {
                        Touch::Adds => touched.added.push(endpoint.clone()),
                        Touch::Edits => {
                            touched.gone += usize::from(!listed.contains(endpoint));
                            touched.edited.push(endpoint.clone());
                        }
                    }
                }
            }
            // A moved head's radius describes code that the snapshot's file
            // list, which the rest of the report is built from, doesn't
            // show, so it is left out.
            let radius = inputs.graph.of(item.number).filter(|_| current.is_some());
            for (kind, points) in radius.map_or(&BTreeMap::new(), |r| &r.reached) {
                let touched = reach.entry(kind.clone()).or_default();
                for point in points.keys() {
                    if !touched.added.contains(point) && !touched.edited.contains(point) {
                        touched.reached.push(point.clone());
                    }
                }
            }
            let types = classification
                .types
                .iter()
                .map(|t| TypeReport {
                    name: t.name.clone(),
                    adds: t.adds.clone(),
                    also_changes: groups(classifier, &t.also_changes),
                })
                .collect();
            let type_names: Vec<&str> = classification
                .types
                .iter()
                .map(|t| t.name.as_str())
                .collect();
            let own_topics = topics.of(item, &type_names, &machines);
            let mut from: BTreeMap<String, Vec<u64>> = BTreeMap::new();
            for inherited in &votes.through {
                let issue = &inherited.issue;
                if issue.repo == repo && inherited.votes.is_some() {
                    for name in topics_of_issue(issue.number) {
                        if !own_topics.contains(&name) {
                            from.entry(name).or_default().push(issue.number);
                        }
                    }
                }
            }
            let mut change_topics: Vec<TopicTag> = own_topics
                .into_iter()
                .map(|name| TopicTag {
                    name,
                    from: Vec::new(),
                })
                .chain(from.into_iter().map(|(name, mut from)| {
                    from.sort_unstable();
                    from.dedup();
                    TopicTag { name, from }
                }))
                .collect();
            change_topics.sort_by(|a, b| a.name.cmp(&b.name));
            let change = item.change.as_ref();
            let draft = change.is_some_and(|c| c.draft);
            let waiting = inputs.waiting.reasons(draft, &item.labels);
            let lane = order::lane(
                !waiting.is_empty(),
                risk.tier,
                classification.types.iter().map(|t| t.name.as_str()),
                inputs.unbatched,
            );
            let (bumps, beyond_manifests, beyond_bumps) = bumps_of(current);
            let landed_bumps: Vec<LandedBump> = bumps
                .iter()
                .map(|bump| LandedBump {
                    name: bump.name.clone(),
                    from: bump.from.clone(),
                    to: bump.to.clone(),
                    now: bump.now.clone(),
                    manifests: bump.manifests.clone(),
                })
                .collect();
            let size = scorer.size(&own);
            let claims = finder.claims(item, |number| issues.contains_key(&number));
            let checks = checker.check(&Subject {
                item,
                classification: &classification,
                claims: &claims,
                size: &size,
                bumps: &landed_bumps,
                beyond_manifests,
                beyond_bumps,
            });
            reports.push(ChangeReport {
                number: item.number,
                title: item.title.clone(),
                rungs: rungs_of(&current_rungs, item.number),
                unwritten: unwritten_of(inputs.ladders, &current_rungs, item.number),
                url: item.url.clone(),
                author: item.author.clone(),
                draft,
                created_at: item.created_at,
                updated_at: item.updated_at,
                additions: change.map_or(0, |c| c.additions),
                deletions: change.map_or(0, |c| c.deletions),
                files_listed: change.map_or(0, |c| c.files.len()),
                file_count: change.map_or(0, |c| c.file_count),
                types,
                machines,
                topics: change_topics,
                reach,
                shared_files: classification.reach.shared.clone(),
                size,
                own_commits: own.own_commits,
                partial: own.partial,
                risk,
                votes,
                waiting,
                lane,
                rank: 0,
                ahead_of_ready: false,
                score: 0.0,
                fix: classification.fix,
                claims: inputs.claims.read(item),
                branch: gathered.branch(item.number).map(String::from),
                conflicts: {
                    let mut others: Vec<u64> = conflicts.of(item.number).map(|(o, _)| o).collect();
                    others.sort_unstable();
                    others
                },
                conflicts_with_rev: conflicts.with_rev.contains(&item.number),
                replaced: inputs
                    .repeats
                    .of(item.number)
                    .map_or(0, |copies| copies.replaced()),
                cluster: clusters.iter().position(|c| c.contains(&item.number)),
                base_of: {
                    let mut tops: Vec<u64> = stacks
                        .iter()
                        .filter(|stack| stack.bases.contains(&item.number))
                        .map(|stack| stack.number)
                        .collect();
                    tops.sort_unstable();
                    tops
                },
                bumps,
                beyond_manifests,
                checks,
                may_close: None,
                plans: Vec::new(),
            });
        }

        let as_of = inputs.synced_at.unwrap_or_else(Timestamp::now);
        let candidates: Vec<Candidate> = reports
            .iter()
            .map(|change| Candidate {
                number: change.number,
                lane: change.lane,
                draft: change.draft,
                votes: change.votes.total(),
                hours: change.size.hours,
                conflicts: change.conflicts.len(),
                replaced: change.replaced,
                bases: stacks
                    .iter()
                    .find(|stack| stack.number == change.number)
                    .map_or_else(Vec::new, |stack| stack.bases.clone()),
                cluster: change.cluster,
                fix: change.fix.map(|fix| fix.severity),
                radius: change.radius(),
                idle_days: order::idle_days(change.updated_at, as_of),
            })
            .collect();
        for (change, candidate) in reports.iter_mut().zip(&candidates) {
            change.score = candidate.score(inputs.rank);
        }
        let lanes = order::review_order(&candidates, inputs.rank);
        // No change in the waiting lane counts as ready, so a draft there
        // is never ahead of a ready change.
        let ready: HashSet<u64> = candidates
            .iter()
            .filter(|c| !c.draft && c.lane != Lane::Waiting)
            .map(|c| c.number)
            .collect();
        for numbers in lanes.values() {
            for (i, number) in numbers.iter().enumerate() {
                if let Some(change) = reports.iter_mut().find(|c| c.number == *number) {
                    change.rank = i + 1;
                    change.ahead_of_ready =
                        change.draft && numbers[i + 1..].iter().any(|n| ready.contains(n));
                }
            }
        }

        // Every open issue that any open change fixes, taken before
        // `numbers` narrows what the report shows: the unclaimed list is
        // about the whole backlog, whatever the report is of. A merged or
        // closed change in the report (one `analyze` was given) fixes
        // nothing now, for either tab, so an open issue is on exactly one
        // of the two.
        let is_open = |number: u64| {
            changes
                .get(&number)
                .is_some_and(|c| c.state == ItemState::Open)
        };
        let fixed_by_any_open: BTreeSet<u64> = reports
            .iter()
            .filter(|change| is_open(change.number))
            .flat_map(|change| change.votes.through.iter())
            .filter(|inherited| inherited.issue.repo == repo && inherited.votes.is_some())
            .map(|inherited| inherited.issue.number)
            .collect();

        let shown: Vec<u64> = related_changes
            .iter()
            .filter(|item| reported(item, inputs.numbers))
            .map(|item| item.number)
            .collect();
        reports.retain(|change| shown.contains(&change.number));

        let mut fixed: BTreeMap<u64, Vec<(u64, How)>> = BTreeMap::new();
        for change in reports.iter().filter(|c| is_open(c.number)) {
            for inherited in &change.votes.through {
                if inherited.issue.repo == repo && inherited.votes.is_some() {
                    let by = fixed.entry(inherited.issue.number).or_default();
                    by.push((change.number, inherited.how));
                }
            }
        }
        let mut fixed_issues: Vec<IssueReport> = fixed
            .into_iter()
            .map(|(number, mut fixed_by)| {
                let issue = issues[&number];
                fixed_by.sort();
                IssueReport {
                    number,
                    title: issue.title.clone(),
                    rungs: rungs_of(&current_rungs, issue.number),
                    unwritten: unwritten_of(inputs.ladders, &current_rungs, issue.number),
                    url: issue.url.clone(),
                    votes: issue.thumbs_up,
                    topics: topics_of_issue(number),
                    fixed_by,
                    problem: 0,
                }
            })
            .collect();
        let grouped: Vec<(u64, &str, Vec<u64>)> = fixed_issues
            .iter()
            .map(|issue| {
                let fixes = issue.fixed_by.iter().map(|(n, _)| *n).collect();
                (issue.number, issue.title.as_str(), fixes)
            })
            .collect();
        let open_titles = issues
            .values()
            .filter(|issue| issue.state == ItemState::Open)
            .map(|issue| issue.title.as_str());
        let problems = problems::group(&grouped, open_titles);
        for (i, problem) in problems.iter().enumerate() {
            for issue in fixed_issues
                .iter_mut()
                .filter(|issue| problem.issues.contains(&issue.number))
            {
                issue.problem = i;
            }
        }
        // The open issues no open change fixes, with the open changes that
        // mention them and the open issues their titles are like.
        let fixed_numbers = fixed_by_any_open;
        let open_issues: Vec<&Item> = {
            let mut open: Vec<&Item> = issues
                .values()
                .filter(|issue| issue.state == ItemState::Open)
                .copied()
                .collect();
            open.sort_by_key(|issue| issue.number);
            open
        };
        let mut mentioned: BTreeMap<u64, Vec<u64>> = BTreeMap::new();
        for change in changes.values().filter(|c| c.state == ItemState::Open) {
            for number in finder.mentions(change, |n| issues.contains_key(&n)) {
                mentioned.entry(number).or_default().push(change.number);
            }
        }
        let titled: Vec<(u64, &str)> = open_issues
            .iter()
            .map(|issue| (issue.number, issue.title.as_str()))
            .collect();
        let mut alike: BTreeMap<u64, Vec<Alike>> = BTreeMap::new();
        for (a, b, words) in problems::alike(&titled, titled.iter().map(|(_, t)| *t)) {
            for (this, other) in [(a, b), (b, a)] {
                alike.entry(this).or_default().push(Alike {
                    number: other,
                    words: words.clone(),
                    fixed: fixed_numbers.contains(&other),
                });
            }
        }
        let now = inputs.synced_at.unwrap_or_else(Timestamp::now);
        let mut unclaimed: Vec<UnclaimedIssue> = open_issues
            .iter()
            .filter(|issue| !fixed_numbers.contains(&issue.number))
            .map(|issue| {
                let mut mentioned_by = mentioned.remove(&issue.number).unwrap_or_default();
                mentioned_by.sort_unstable();
                let age_days = (now - issue.created_at).as_hours().max(0) / 24;
                let quiet_days = (now - issue.updated_at).as_hours().max(0) / 24;
                let question = is_question(&issue.title);
                UnclaimedIssue {
                    number: issue.number,
                    title: issue.title.clone(),
                    rungs: rungs_of(&current_rungs, issue.number),
                    unwritten: unwritten_of(inputs.ladders, &current_rungs, issue.number),
                    url: issue.url.clone(),
                    author: issue.author.clone(),
                    votes: issue.thumbs_up,
                    comments: issue.comment_count,
                    created_at: issue.created_at,
                    updated_at: issue.updated_at,
                    labels: issue.labels.clone(),
                    topics: topics_of_issue(issue.number),
                    mentioned_by,
                    alike: alike.remove(&issue.number).unwrap_or_default(),
                    age_days,
                    quiet_days,
                    question,
                    may_close: may_close(issue, quiet_days, question),
                }
            })
            .collect();
        unclaimed.sort_by(|a, b| {
            b.votes
                .cmp(&a.votes)
                .then(b.comments.cmp(&a.comments))
                .then(a.created_at.cmp(&b.created_at))
                .then(a.number.cmp(&b.number))
        });
        let bumped = bumped(&reports);
        let mut graph = inputs.graph.clone();
        graph.keep(|number| {
            reports.iter().any(|c| c.number == number) && gathered.current(number).is_some()
        });

        // A pull request picked by number may be closed already, and then
        // there is nothing to close.
        for change in reports.iter_mut().filter(|c| is_open(c.number)) {
            change.may_close = change_may_close(change, now);
        }
        let mut report = Report {
            repository: repo.to_string(),
            rev: inputs.rev.to_string(),
            commit: inputs.commit.to_string(),
            synced_at: inputs.synced_at,
            written: written(inputs.ladders, &current_rungs, inputs.items),
            endpoints: classifier
                .counts()
                .into_iter()
                .map(|(kind, count)| (kind.to_string(), count))
                .collect(),
            topics: Vec::new(),
            no_topic: Tally::default(),
            changes: reports,
            issues: fixed_issues,
            open_issues: (inputs.items.iter())
                .filter(|item| item.kind == ItemKind::Issue && item.state == ItemState::Open)
                .count(),
            unclaimed,
            problems,
            bumped,
            compared: gathered.facts.len(),
            stacks,
            series,
            overlaps,
            conflicts,
            repeats: {
                let open: Vec<&Facts> = gathered
                    .facts
                    .iter()
                    .filter(|f| {
                        changes
                            .get(&f.number)
                            .is_some_and(|item| item.state == ItemState::Open)
                    })
                    .collect();
                let mut repeats = inputs.repeats.clone();
                repeats.edited_by(&open);
                repeats.copied_by(|number| {
                    changes
                        .get(&number)
                        .is_some_and(|item| item.state == ItemState::Open)
                });
                repeats.classify(|file| {
                    classifier
                        .endpoint_of(file)
                        .map(|(kind, _)| kind.to_string())
                });
                repeats
            },
            graph,
            duplicates,
            clusters,
            rank_weights: *inputs.rank,
            together: Vec::new(),
            built: Vec::new(),
            about: None,
            plans: Vec::new(),
            lanes,
            warnings: {
                let mut warnings = warnings(gathered, inputs.rev);
                if let Some(error) = &inputs.repeats.error {
                    warnings.push(format!("repeated code wasn't mapped: {error}"));
                }
                if let Some(error) = &inputs.graph.error {
                    warnings.push(format!(
                        "the code graph wasn't built, so reach is by file: {error}"
                    ));
                }
                warnings
            },
            one_review: scorer.one_review(),
            lines_per_hour: scorer.lines_per_hour(),
            rules: Rules {
                types: inputs.classifier.type_names().map(String::from).collect(),
                careful: scorer.careful().to_vec(),
                wide: scorer.wide_and_small().0,
                small: scorer.wide_and_small().1,
                low_types: scorer.low_types().map(String::from).collect(),
                depended_on: scorer.depended_on().map(String::from).collect(),
                unbatched: inputs.unbatched.to_vec(),
                waiting: inputs.waiting.clone(),
                declared: inputs.stacks.phrases.clone(),
                grades_fixes: classifier.grades_fixes(),
                reads_claims: inputs.claims.reads(),
            },
        };
        report.count_topics(topics);
        report
    }

    fn count_topics(&mut self, topics: &Topics) {
        let shown: Vec<BTreeSet<&str>> = self.issues.iter().map(|i| self.issue_topics(i)).collect();
        let unclaimed = |name: &str| {
            (self.unclaimed.iter())
                .filter(|i| i.topics.iter().any(|t| t == name))
                .count()
        };
        let counts = topics
            .names()
            .map(|name| TopicCount {
                name: name.to_string(),
                changes: self.changes.iter().filter(|c| c.has_topic(name)).count(),
                issues: shown.iter().filter(|s| s.contains(name)).count(),
                unclaimed: unclaimed(name),
            })
            .filter(|count| count.changes + count.issues + count.unclaimed > 0)
            .collect();
        let no_topic = Tally {
            changes: self.changes.iter().filter(|c| c.topics.is_empty()).count(),
            issues: shown.iter().filter(|s| s.is_empty()).count(),
            unclaimed: self
                .unclaimed
                .iter()
                .filter(|i| i.topics.is_empty())
                .count(),
        };
        self.topics = counts;
        self.no_topic = no_topic;
    }

    /// The topics an issue is shown under: its own, and those that the
    /// reported changes fixing it have by their own rules. A topic a change
    /// gets from another issue it fixes doesn't count.
    pub fn issue_topics<'a>(&'a self, issue: &'a IssueReport) -> BTreeSet<&'a str> {
        let mut all: BTreeSet<&str> = issue.topics.iter().map(String::as_str).collect();
        for (number, _) in &issue.fixed_by {
            if let Some(change) = self.change(*number) {
                let own = change.topics.iter().filter(|t| t.from.is_empty());
                all.extend(own.map(|t| t.name.as_str()));
            }
        }
        all
    }

    /// The problems that change `number` solves, as indices into
    /// [`Report::problems`]: the problems of the issues it fixes.
    pub fn solves(&self, number: u64) -> BTreeSet<usize> {
        self.issues
            .iter()
            .filter(|issue| issue.fixed_by.iter().any(|(n, _)| *n == number))
            .map(|issue| issue.problem)
            .collect()
    }

    /// The first 12 characters of the commit, or all of a shorter one.
    pub fn short_commit(&self) -> &str {
        &self.commit[..12.min(self.commit.len())]
    }

    /// The lanes the report shows. The waiting lane is shown only when the
    /// target says what makes a change wait, or when a change is in it.
    pub fn lanes_shown(&self) -> Vec<Lane> {
        let waiting = self.rules.waiting.any() || self.lanes.contains_key(&Lane::Waiting);
        Lane::ALL
            .into_iter()
            .filter(|&lane| lane != Lane::Waiting || waiting)
            .collect()
    }

    pub fn change(&self, number: u64) -> Option<&ChangeReport> {
        self.changes.iter().find(|change| change.number == number)
    }

    pub fn stack(&self, number: u64) -> Option<&Stack> {
        self.stacks.iter().find(|stack| stack.number == number)
    }

    /// The changes that look like the same work as change `number`, each
    /// with the evidence.
    pub fn duplicates_of(&self, number: u64) -> impl Iterator<Item = (u64, &Duplicate)> {
        self.duplicates
            .iter()
            .filter_map(move |duplicate| other(duplicate.pair, number).map(|o| (o, duplicate)))
    }

    /// The changes that overlap change `number`, each with the items both
    /// of them change.
    pub fn overlaps_of(&self, number: u64) -> impl Iterator<Item = (u64, &Overlap)> {
        self.overlaps
            .iter()
            .filter_map(move |overlap| other(overlap.pair, number).map(|o| (o, overlap)))
    }

    /// The report as ASCII-only JSON, with non-ASCII text from the source
    /// escaped.
    pub fn json(&self) -> Result<String> {
        to_ascii_json(self)
    }
}

/// The other member of `pair`, if `number` is one of its members.
fn other((a, b): (u64, u64), number: u64) -> Option<u64> {
    match number {
        _ if number == a => Some(b),
        _ if number == b => Some(a),
        _ => None,
    }
}

/// `paths` grouped by end point, and files outside every end point by
/// top-level directory, so that 40 files in one place read as one entry.
/// The largest group comes first.
fn groups(classifier: &Classifier, paths: &[String]) -> Vec<Group> {
    // An end point's label can't collide with a directory group's label: a
    // path whose top-level directory is itself an end point falls in that
    // end point.
    let mut groups: BTreeMap<String, Group> = BTreeMap::new();
    for path in paths {
        let (label, endpoint) = match classifier.endpoint_of(path) {
            Some((_, endpoint)) => (endpoint, true),
            None => (path.split('/').next().unwrap_or(path), false),
        };
        groups
            .entry(label.to_string())
            .or_insert_with(|| Group {
                label: label.to_string(),
                endpoint,
                paths: Vec::new(),
            })
            .paths
            .push(path.clone());
    }
    let mut groups: Vec<Group> = groups.into_values().collect();
    groups.sort_by_key(|group| std::cmp::Reverse(group.paths.len()));
    groups
}

/// What gathering the facts couldn't do, one line each.
pub fn warnings(gathered: &LocalFacts, rev: &str) -> Vec<String> {
    let mut warnings = Vec::new();
    if let Some(error) = &gathered.fetch_error {
        warnings.push(format!("fetching stopped: {error}"));
    }
    if !gathered.unfetched.is_empty() {
        warnings.push(format!(
            "{}: could not fetch the head, so stacks and machines are not known",
            numbered(&gathered.unfetched)
        ));
    }
    if !gathered.moved.is_empty() {
        warnings.push(format!(
            "{}: the head moved since the snapshot; stacks and machines are for the new head, \
             and `snapshot` updates the rest",
            numbered(&gathered.moved)
        ));
    }
    if !gathered.unrelated.is_empty() {
        warnings.push(format!(
            "{}: no history in common with {rev}, or with the branch merged into, so stacks \
             and machines are not known",
            numbered(&gathered.unrelated)
        ));
    }
    if let Some(branch) = &gathered.stray_default {
        warnings.push(format!(
            "no open pull request merges into {branch}, the revision's branch; if the \
             repository's default branch is a different one, set it as `branch` under the \
             target's [repository]"
        ));
    }
    for (branch, tip) in &gathered.branches {
        let on: Vec<u64> = (gathered.merges_into.iter())
            .filter(|(_, b)| *b == branch)
            .map(|(n, _)| *n)
            .collect();
        if tip.is_none() {
            warnings.push(format!(
                "{}: could not fetch {branch}, the branch merged into, so stacks and machines are \
                 not known",
                numbered(&on)
            ));
        }
    }
    for (branch, error) in &gathered.branch_conflicts_errors {
        warnings.push(format!(
            "could not look for conflicts among the pull requests that merge into {branch}, so \
             none are counted for them: {error}"
        ));
    }
    if let Some(error) = &gathered.conflicts_error {
        warnings.push(format!(
            "could not look for conflicts, so none are counted: {error}"
        ));
    }
    let unparsed = gathered.unparsed();
    if !unparsed.is_empty() {
        warnings.push(format!(
            "{}: a changed Rust file could not be parsed, so its items are not compared",
            numbered(&unparsed)
        ));
    }
    warnings
}

/// `text` in ASCII: common punctuation gets its usual ASCII spelling,
/// invisible characters are dropped, and anything else becomes `?`.
fn ascii(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            ' '..='~' | '\n' | '\r' | '\t' => out.push(c),
            '\u{2018}' | '\u{2019}' | '\u{2032}' => out.push('\''),
            '\u{201c}' | '\u{201d}' | '\u{2033}' => out.push('"'),
            '\u{2010}'..='\u{2015}' | '\u{2212}' => out.push('-'),
            '\u{2026}' => out.push_str("..."),
            '\u{00a0}' | '\u{2002}'..='\u{200a}' | '\u{202f}' => out.push(' '),
            '\u{00d7}' => out.push('x'),
            '\u{2192}' => out.push_str("->"),
            '\u{200b}'..='\u{200d}' | '\u{2060}' | '\u{feff}' => {}
            _ => out.push('?'),
        }
    }
    out
}

/// `#1, #2, #3`.
pub fn numbered(numbers: &[u64]) -> String {
    let all: Vec<String> = numbers.iter().map(|n| format!("#{n}")).collect();
    all.join(", ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_quiet_change_may_close_unless_it_fixes_something() {
        use crate::severity::{Found, Severity};
        let now: Timestamp = "2026-12-16T00:00:00Z".parse().unwrap();
        let quiet = |days: i64| now - jiff::SignedDuration::from_hours(24 * days);
        let reason = |change: &ChangeReport| change_may_close(change, now).map(|m| m.name());
        let mut change = crate::views::tests::change(1, 1, 0, crate::scores::Tier::Medium);
        change.updated_at = quiet(400);
        change.conflicts_with_rev = true;
        assert_eq!(reason(&change), Some("abandoned"));
        // One that still merges is only unrequested.
        change.conflicts_with_rev = false;
        assert_eq!(reason(&change), Some("unrequested"));
        // A vote keeps it.
        change.votes.own = 1;
        assert_eq!(reason(&change), None);
        change.votes.own = 0;
        // Quiet for less than six months, it is left alone.
        change.updated_at = quiet(100);
        assert_eq!(reason(&change), None);
        // A fix is never closed for being quiet, however long.
        change.updated_at = quiet(900);
        change.conflicts_with_rev = true;
        change.fix = Some(Fixing {
            severity: Severity::Breaks,
            from: Found::Title,
        });
        assert_eq!(reason(&change), None);
        // But a fix that duplicates an earlier one may close.
        change.checks.push(Check::Duplicates { earlier: vec![7] });
        assert_eq!(reason(&change), Some("duplicate"));
    }

    #[test]
    fn conflicts_not_found_are_a_warning() {
        let gathered = LocalFacts {
            conflicts_error: Some("git merge-tree failed".into()),
            ..Default::default()
        };
        assert_eq!(
            warnings(&gathered, "main"),
            ["could not look for conflicts, so none are counted: git merge-tree failed"]
        );
    }

    #[test]
    fn conflicts_missing_for_a_branch_are_a_warning() {
        let gathered = LocalFacts {
            branch_conflicts_errors: [("release".to_string(), "git merge-tree failed".to_string())]
                .into(),
            ..Default::default()
        };
        assert_eq!(
            warnings(&gathered, "main"),
            [
                "could not look for conflicts among the pull requests that merge into release, so \
                 none are counted for them: git merge-tree failed"
            ]
        );
    }

    #[test]
    fn a_revision_branch_nothing_merges_into_is_a_warning() {
        let gathered = LocalFacts {
            stray_default: Some("main".into()),
            ..Default::default()
        };
        assert_eq!(
            warnings(&gathered, "origin/master"),
            [
                "no open pull request merges into main, the revision's branch; if the repository's \
                 default branch is a different one, set it as `branch` under the target's \
                 [repository]"
            ]
        );
    }

    #[test]
    fn bumps_conflict_only_in_a_manifest_they_share() {
        let set =
            |manifests: &[&'static str]| manifests.iter().copied().collect::<BTreeSet<&str>>();
        // Two bumps of a dependency in different manifests can both merge.
        assert!(shared([set(&["Cargo.toml"]), set(&["candle-nn/Cargo.toml"])]).is_empty());
        assert_eq!(
            shared([
                set(&["a/Cargo.toml", "b/Cargo.toml"]),
                set(&["b/Cargo.toml"]),
                set(&["c/Cargo.toml"]),
            ]),
            ["b/Cargo.toml"]
        );
    }

    fn record(number: u64, line: &str) -> Record {
        Record {
            repo: "o/r".into(),
            number,
            kind: ItemKind::Issue,
            text_sha: String::new(),
            prompt: summaries::PROMPT_VERSION.into(),
            model: "m".into(),
            generated_at: String::new(),
            tag: String::new(),
            line: line.into(),
            gist: String::new(),
            summary: String::new(),
            coverage: summaries::Coverage {
                title: 1.0,
                tag: 1.0,
                line: 1.0,
                summary: 1.0,
            },
            note: None,
        }
    }

    #[test]
    fn gaps_in_the_ladders_file_are_named() {
        let mut ladders = Ladders::default();
        for (number, line) in [(1, "A line"), (2, "An old line"), (3, "")] {
            ladders.records.insert(number, record(number, line));
        }
        // 1 is current; 2 was written from other text; 3 has no line; 4
        // has no record.
        let current: HashMap<u64, &Record> = [(1, &ladders.records[&1]), (3, &ladders.records[&3])]
            .into_iter()
            .collect();
        let gaps: Vec<_> = (1..=4)
            .map(|n| unwritten_of(&ladders, &current, n))
            .collect();
        assert_eq!(
            gaps,
            [
                None,
                Some(Unwritten::Stale),
                Some(Unwritten::Missing),
                Some(Unwritten::Missing)
            ]
        );
        // With no ladders file, no title is marked.
        assert_eq!(unwritten_of(&Ladders::default(), &HashMap::new(), 4), None);
    }
}
