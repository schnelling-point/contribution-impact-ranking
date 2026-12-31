//! Target configuration: one TOML file per target repository, under
//! `targets/`. This is where repository-specific knowledge lives.
//!
//! Patterns are globs relative to the repository root, matched against both
//! files and directories. `*` stays inside one path component; `**` crosses
//! components. Every pattern must match something at the checked revision,
//! and every exclude must remove something its `paths` reach, so the config
//! can't silently go stale as the target's code moves.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::path::Path;
use std::sync::LazyLock;

use anyhow::{Context, Result, anyhow};
use globset::{GlobBuilder, GlobMatcher};
use regex::Regex;
use serde::{Deserialize, Serialize};

use crate::model::ItemKind;
use crate::project::BoardRef;
use crate::repo::Tree;
use crate::severity::Severity;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    pub repository: Repository,
    /// The GitHub project board that the daily workflow keeps in step with
    /// the open pull requests, if there is one.
    #[serde(default)]
    pub board: Option<Board>,
    /// End point kinds (e.g. `models`, `examples`, `backends`): the units
    /// that reach is counted in.
    pub endpoints: BTreeMap<String, EndpointKind>,
    /// Change types. Each has one or more rules, and applies when any of
    /// them matches.
    #[serde(default)]
    pub types: BTreeMap<String, Vec<TypeRule>>,
    /// Topics: tags that people follow and filter the report by. Each has
    /// one or more rules, and applies when any of them matches. With no
    /// topics, each type is a topic.
    #[serde(default)]
    pub topics: BTreeMap<String, Vec<TopicRule>>,
    /// Machines that code can be specific to: an architecture or an
    /// accelerator.
    #[serde(default)]
    pub machines: BTreeMap<String, Machine>,
    /// Which changes are fixes, and how serious what each fixes is. Without
    /// it, no change is a fix.
    #[serde(default)]
    pub fixes: Option<Fixes>,
    /// What descriptions say about speed, hardware, benchmarks and tests.
    /// Without it, descriptions aren't read for these.
    #[serde(default)]
    pub claims: Option<Claims>,
    /// How much each class of file weighs in effective size.
    #[serde(default)]
    pub size: Size,
    #[serde(default)]
    pub risk: Risk,
    #[serde(default)]
    pub lanes: Lanes,
    #[serde(default)]
    pub stacks: Stacks,
    #[serde(default)]
    pub rank: Rank,
    #[serde(default)]
    pub repeats: Repeats,
    /// How the target's fork is built and tested (see [`Fork`]).
    #[serde(default)]
    pub fork: Fork,
    /// Plans: open issues or pull requests that set out a larger change,
    /// and the open work they bear on (see [`Plan`]).
    #[serde(default)]
    pub plans: Vec<Plan>,
}

/// An open issue or pull request that sets out a larger change: one shared
/// piece in place of many copies, a redesign, or a new backend. A change
/// is in its scope when it has one of its topics or its title matches.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Plan {
    /// The issue or pull request that sets it out.
    pub number: u64,
    /// A short name for it, shown on the page.
    pub name: String,
    pub kind: PlanKind,
    /// A change with one of these topics is in its scope.
    #[serde(default)]
    pub topics: Vec<String>,
    /// A change whose title matches this is in its scope.
    pub title: Option<String>,
    /// A change whose title matches this is not.
    pub title_not: Option<String>,
    /// What a maintainer said about the work in its scope until it lands,
    /// with who said it, where and when; shown beside that work.
    pub said: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum PlanKind {
    /// One shared piece in place of what each model has its own copy of.
    /// A change in its scope that is not a fix and patches one model's
    /// copy, changing nothing shared, may close: it is in the plan's way.
    Shared,
    /// A redesign of what its scope covers. Fixes in its scope are still
    /// wanted until it lands; nothing in it may close for the plan.
    Revamp,
    /// A new piece several changes each implement: they are listed
    /// together, to pick one, and none may close for the plan.
    Alternatives,
}

/// The target's fork: a branch of its revision with the set of open pull
/// requests that the report chooses merged in (see `together --branch`).
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Fork {
    /// The repository the daily workflow publishes the branch to, as
    /// `owner/name`: a fork of the target. Its `branch` is remade each day
    /// as the revision with the built lanes' sets merged in, so a fork
    /// stays current with the target without a sync of its own. A target
    /// that builds no lane gets the revision alone. Without this, nothing
    /// is published.
    #[serde(default)]
    pub repository: Option<String>,
    /// The branch of `repository` that is published, `main` by default.
    #[serde(default = "Fork::default_branch")]
    pub branch: String,
    /// The commands the branch must pass, in order, each run in a checkout
    /// of the branch: its build and tests, as the target's own CI runs
    /// them. A pull request whose merge makes one of them fail is left
    /// out.
    #[serde(default)]
    pub steps: Vec<Step>,
    /// Patterns, as `git clean -e` takes them, for ignored files that one
    /// build makes and the next reuses, such as `/target`. These are kept
    /// from one run to the next. When this is set, everything else git
    /// ignores, such as a `Cargo.lock` that an earlier build resolved, is
    /// removed when a run starts, so each run resolves dependencies afresh,
    /// as the target's CI does, and keeps them for the rest of the run.
    /// When it isn't set, everything git ignores is kept.
    ///
    /// This applies only without `--sandbox`. A sandboxed run removes
    /// everything git doesn't track, and each commit's build starts instead
    /// from what the revision's build left in the image (see [`Sandbox`]).
    #[serde(default)]
    pub keep: Option<Vec<String>>,
    /// The container that the steps run in with `--sandbox`, for pull
    /// requests whose code isn't trusted. It shares only three things with
    /// the machine running the tool: the checkout, mounted read-write at
    /// `/work`; the directory the steps print to, mounted at `/out`; and
    /// docker's default network, while `fetch` runs and, if `network` is
    /// set, while the steps run too. Preparing the image, before any pull
    /// request's code runs, always has the network (see [`Sandbox`]).
    #[serde(default)]
    pub sandbox: Option<Sandbox>,
}

impl Fork {
    fn default_branch() -> String {
        "main".to_string()
    }
}

/// Without a `[fork]` table: nothing published, no steps, `main`.
impl Default for Fork {
    fn default() -> Self {
        Fork {
            repository: None,
            branch: Fork::default_branch(),
            steps: Vec::new(),
            keep: None,
            sandbox: None,
        }
    }
}

/// A container image to run the steps in. Each commit gets a fresh
/// container of it, with the checkout mounted at `/work`, where the steps
/// run.
///
/// The image is prepared once per run, before any pull request's code
/// runs: first by `setup`, then by running `fetch` and the steps on the
/// revision, with network access. So each commit's container starts with
/// what those built and fetched outside the checkout (mostly in `/cache`,
/// which is `HOME`), and with nothing that an earlier commit's steps did.
/// The image needs `sh`.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Sandbox {
    /// The image, as `docker run` takes it, such as `rust:1`.
    pub image: String,
    /// Commands run in order, once per run, in a container of the image as
    /// the image's default user: whatever the steps need that the image
    /// lacks, such as a compiler's components.
    #[serde(default)]
    pub setup: Vec<Vec<String>>,
    /// Environment variables the steps run with, such as one that puts the
    /// build output in `/cache`, so that each commit's build starts from
    /// the revision's.
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    /// Commands run for each commit before its steps, with network access,
    /// which the steps don't have unless `network` is set. They run on the
    /// pull request's files with the network on, so anything those files
    /// make them run, such as a build script, has the network too. Use only
    /// commands that fetch the commit's dependencies without running its
    /// code, such as `cargo fetch`.
    #[serde(default)]
    pub fetch: Vec<Vec<String>>,
    /// Whether the steps also have network access, for tests that download
    /// what they need.
    #[serde(default)]
    pub network: bool,
    /// Whether the image is pulled at the start of each run, so that a tag
    /// such as `rust:1` gets its latest version. Set it to false for an
    /// image built locally.
    #[serde(default = "pulled")]
    pub pull: bool,
}

fn pulled() -> bool {
    true
}

/// A command a fork's branch must pass.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Step {
    /// Its name, such as `build` or `test`.
    pub name: String,
    /// The program and its arguments, run as they are, without a shell.
    pub run: Vec<String>,
    /// How many minutes it may run before it is stopped and counted as
    /// failed.
    #[serde(default)]
    pub minutes: Option<u64>,
    /// A regular expression for where to start quoting the step's output
    /// when it fails: the first line that matches, such as a compiler's
    /// first error, which warnings may follow. If no line matches, or no
    /// pattern is given, the quote is the output's last lines.
    #[serde(default)]
    pub quote_from: Option<String>,
}

/// Repeated code: items in different files that are near-copies (see
/// [`crate::repeats`]).
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Repeats {
    /// File classes from `[size]` whose files aren't compared, such as
    /// examples written to stand alone.
    #[serde(default)]
    pub skip: Vec<String>,
    /// The share of their 8-token sequences that two items must have in
    /// common to count as copies: above 0 and at most 1.
    #[serde(default = "Repeats::default_similarity")]
    pub similarity: f64,
    /// The fewest tokens an item must have to be compared, where an 8-token
    /// sequence that repeats within the item counts only once. Short items,
    /// and lists such as settings, are similar by chance. At least 8.
    #[serde(default = "Repeats::default_min_tokens")]
    pub min_tokens: usize,
}

impl Repeats {
    fn default_similarity() -> f64 {
        0.6
    }

    fn default_min_tokens() -> usize {
        40
    }
}

impl Default for Repeats {
    fn default() -> Self {
        Self {
            skip: Vec::new(),
            similarity: Self::default_similarity(),
            min_tokens: Self::default_min_tokens(),
        }
    }
}

/// Review lanes. High risk goes to the careful lane, low risk to the fast
/// lane, which is reviewed in batches, and the rest to the standard lane.
/// A change that isn't ready for review goes to the waiting lane instead.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Lanes {
    /// Types that are never reviewed in a batch, so never go to the fast
    /// lane: a performance change needs measurements of its own.
    #[serde(default)]
    pub unbatched: Vec<String>,
    /// What marks a change as not ready for review.
    #[serde(default)]
    pub waiting: Waiting,
}

/// What marks a change as not ready for review: it waits on its author, on
/// another change, or on a decision. Such a change goes to the waiting lane
/// whatever its risk. A project may mark these with labels, such as
/// `awaiting-author` or `WIP`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Waiting {
    /// Whether drafts wait, since their author hasn't asked for review yet.
    /// If not, drafts go after the ready changes in their lane.
    #[serde(default)]
    pub drafts: bool,
    /// A change with any of these labels waits.
    #[serde(default)]
    pub labels: Vec<String>,
}

impl Waiting {
    /// Whether anything can make a change wait.
    pub fn any(&self) -> bool {
        self.drafts || !self.labels.is_empty()
    }

    /// The reasons a change waits, given whether it is a draft and its
    /// labels: `draft` first, then each of its labels listed here, in the
    /// config's order. Empty when it doesn't wait.
    pub fn reasons(&self, draft: bool, labels: &[String]) -> Vec<String> {
        let draft = (self.drafts && draft).then(|| "draft".to_string());
        draft
            .into_iter()
            .chain(
                self.labels
                    .iter()
                    .filter(|label| labels.contains(label))
                    .cloned(),
            )
            .collect()
    }
}

/// Stacks that a change's description declares, in addition to those its
/// commits show, such as `- [ ] depends on: #123`. A
/// change built on another may not contain the other's commits, or may
/// contain them through a merge of the other's branch, and then
/// [`crate::workgraph::stacks`] can't tell the pair from two changes built
/// on the same commits.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Stacks {
    /// Phrases, such as `depends on`, that start a line of the description
    /// (after a list mark and a task box, if any) and come before
    /// references to the changes this one is built on. Case is ignored. A
    /// ticked box (`- [x]`) means the change the line refers to has
    /// merged, so the line no longer counts.
    #[serde(default)]
    pub phrases: Vec<String>,
}

/// The order within a lane. Changes are ordered by the product of
/// `(1 + votes)^votes`, `(1 + conflicts)^conflicts`,
/// `(1 + replaced)^replaced` and `1 / hours^hours`, where the exponents are
/// these fields, each from 0 to 10. An exponent of 0 leaves its factor out,
/// and one above 10 could make the product overflow.
///
/// With `fixes_first`, the fixes at least that severe come first in their
/// lane, each with that product multiplied by its severity's weight and by
/// `(1 + blast radius)^radius`. The other changes follow, ordered by the
/// product alone.
#[derive(Debug, Clone, Copy, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Rank {
    /// The exponent for votes: the change's own, and those on the issues it
    /// fixes.
    #[serde(default = "Rank::one")]
    pub votes: f64,
    /// The exponent for the number of other open changes it conflicts with:
    /// merging it settles what they share.
    #[serde(default = "Rank::one")]
    pub conflicts: f64,
    /// The exponent for the copies of repeated code it replaces with a
    /// shared version (see [`crate::repeats::ChangeCopies`]): once it
    /// merges, there is less code to keep in step.
    #[serde(default = "Rank::one")]
    pub replaced: f64,
    /// The exponent for its estimated review time in hours.
    #[serde(default = "Rank::one")]
    pub hours: f64,
    /// The least severity that puts a fix first in its lane. Without it,
    /// fixes are ordered as other changes are.
    #[serde(default)]
    pub fixes_first: Option<Severity>,
    /// The exponent for the blast radius of a fix that comes first: the
    /// end points it edits that the revision still has, plus those it
    /// reaches, over every kind. 0 leaves the factor out.
    #[serde(default)]
    pub radius: f64,
    /// The exponent for the days since its last activity, as of the
    /// snapshot: the score is divided by `(1 + days)^idle`, so a pull
    /// request someone is working on comes before one that has gone
    /// quiet. 0 leaves the factor out.
    #[serde(default)]
    pub idle: f64,
    /// What each severity multiplies the score of a fix that comes first
    /// by.
    #[serde(default)]
    pub severity: Weights,
}

impl Rank {
    fn one() -> f64 {
        1.0
    }

    /// Whether a fix of this severity comes first in its lane.
    pub fn first(&self, severity: Severity) -> bool {
        self.fixes_first
            .is_some_and(|least| severity.at_least(least))
    }

    /// What the score of a fix that comes first is multiplied by: its
    /// severity's weight times `(1 + radius)^radius`.
    pub fn fix_factor(&self, severity: Severity, radius: usize) -> f64 {
        self.severity.of(severity) * (1.0 + radius as f64).powf(self.radius)
    }
}

impl Default for Rank {
    fn default() -> Self {
        Self {
            votes: 1.0,
            conflicts: 1.0,
            replaced: 1.0,
            hours: 1.0,
            fixes_first: None,
            radius: 0.0,
            idle: 0.0,
            severity: Weights::default(),
        }
    }
}

/// A weight for each severity, 1 unless set.
#[derive(Debug, Clone, Copy, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct Weights {
    #[serde(default = "Rank::one")]
    pub wrong_results: f64,
    #[serde(default = "Rank::one")]
    pub breaks: f64,
    #[serde(default = "Rank::one")]
    pub error_handling: f64,
    #[serde(default = "Rank::one")]
    pub minor: f64,
}

impl Weights {
    pub fn of(&self, severity: Severity) -> f64 {
        match severity {
            Severity::WrongResults => self.wrong_results,
            Severity::Breaks => self.breaks,
            Severity::ErrorHandling => self.error_handling,
            Severity::Minor => self.minor,
        }
    }
}

impl Default for Weights {
    fn default() -> Self {
        Self {
            wrong_results: 1.0,
            breaks: 1.0,
            error_handling: 1.0,
            minor: 1.0,
        }
    }
}

/// Which changes are fixes, and how serious what each fixes is (see
/// [`crate::severity`]). A change is a fix when its title matches `title`
/// and not `title_not`, and it changes something besides the files
/// `outside` matches.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Fixes {
    /// A regular expression the title of a fix matches.
    pub title: String,
    /// A regular expression the title of a fix doesn't match.
    pub title_not: Option<String>,
    /// Patterns for files outside the library, such as docs, tests and CI.
    /// A change to nothing but these is not a fix of the library, whatever
    /// its title says.
    #[serde(default)]
    pub outside: Vec<String>,
    /// The severity of a fix that no rule in `severity` places.
    #[serde(default = "Fixes::default_severity")]
    pub default: Severity,
    /// The rules that find each severity.
    #[serde(default)]
    pub severity: BTreeMap<Severity, SeverityRule>,
}

impl Fixes {
    fn default_severity() -> Severity {
        Severity::ErrorHandling
    }
}

/// What finds a severity: a regular expression for the title, one for the
/// description, or both. A fix has the most serious severity whose `title`
/// matches its title, or, if none does, the most serious whose `body`
/// matches its description.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SeverityRule {
    pub title: Option<String>,
    pub body: Option<String>,
}

/// What descriptions say about speed, hardware, benchmarks and tests (see
/// [`crate::claims`]). Speed figures, benchmarks and tests are found the
/// same way for every target; hardware is found by name.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Claims {
    /// Names of hardware, such as `A100` or `M2 Max`, found in the title
    /// and description ignoring case. A space or dash in a name matches a
    /// space, a dash or nothing.
    #[serde(default)]
    pub hardware: Vec<String>,
}

/// Effective size: lines changed, each weighted by the class of its file.
/// A file in no class is source and weighs 1; a file in several takes the
/// lowest weight.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Size {
    /// Effective lines a reviewer reads in an hour, for the estimated
    /// review time.
    #[serde(default = "Size::default_rate")]
    pub lines_per_hour: f64,
    /// Effective lines one review covers: a change with more is too large
    /// for a single review (see [`crate::checks`]).
    #[serde(default = "Size::default_one_review")]
    pub one_review: f64,
    /// Tests and benchmarks. For the risk tier, a change that touches a
    /// file in this class counts as having tests.
    pub tests: Option<SizeClass>,
    pub examples: Option<SizeClass>,
    pub docs: Option<SizeClass>,
    /// Generated or vendored code: files that only tools read, or that are
    /// maintained upstream.
    pub generated: Option<SizeClass>,
}

impl Size {
    fn default_rate() -> f64 {
        400.0
    }

    fn default_one_review() -> f64 {
        400.0
    }

    /// The classes that are set, by name.
    pub fn classes(&self) -> impl Iterator<Item = (&'static str, &SizeClass)> {
        [
            ("tests", &self.tests),
            ("examples", &self.examples),
            ("docs", &self.docs),
            ("generated", &self.generated),
        ]
        .into_iter()
        .filter_map(|(name, class)| Some((name, class.as_ref()?)))
    }
}

impl Default for Size {
    fn default() -> Self {
        Self {
            lines_per_hour: Self::default_rate(),
            one_review: Self::default_one_review(),
            tests: None,
            examples: None,
            docs: None,
            generated: None,
        }
    }
}

/// Files matching `paths`, or inside a directory they match.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SizeClass {
    /// From 0 to 1.
    pub weight: f64,
    pub paths: Vec<String>,
}

/// The rules for the risk tier. A change is high risk when it changes a
/// `careful` file or edits widely, but is lowered to medium when it has
/// tests and little shared source. It is low risk when it only adds end
/// points, when it has only `low_types` and little shared source, or when
/// it edits at most one end point and no shared source. Otherwise it is
/// medium risk.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Risk {
    /// Files whose changes need the most care, such as autograd core and
    /// device dispatch. Only files that exist in the base tree count:
    /// nothing depends on a new file yet.
    #[serde(default)]
    pub careful: Vec<String>,
    /// The share of a kind's end points that a change must edit, and at
    /// least three of them, to count as editing widely.
    #[serde(default = "Risk::default_wide")]
    pub wide: f64,
    /// The most effective lines of shared source that a high-risk change
    /// with tests can have and still be lowered to medium, and that a
    /// change of `low_types` can have and still be low risk.
    #[serde(default = "Risk::default_small")]
    pub small: u64,
    /// Types that make a change low risk when it has no other types and at
    /// most `small` effective lines of shared source.
    #[serde(default)]
    pub low_types: Vec<String>,
    /// End point kinds that other code runs on, such as device backends.
    /// Their lines count as shared source, and editing one is a reason for
    /// medium risk.
    #[serde(default)]
    pub depended_on: Vec<String>,
}

impl Risk {
    fn default_wide() -> f64 {
        0.1
    }

    fn default_small() -> u64 {
        50
    }
}

impl Default for Risk {
    fn default() -> Self {
        Self {
            careful: Vec::new(),
            wide: Self::default_wide(),
            small: Self::default_small(),
            low_types: Vec::new(),
            depended_on: Vec::new(),
        }
    }
}

/// A machine that code can be specific to. A change is specific to it when
/// the lines it adds or removes in a Rust file contain one of its `cfg`
/// predicates (outside `not(...)`) and none of another machine's, or when
/// it changes a file that `paths` match or one inside a directory they
/// match. Telling this needs the facts read from the work clone.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Machine {
    /// cfg predicates, e.g. `target_arch = "aarch64"`. The value may use
    /// `*`: `target_feature = "avx*"`.
    #[serde(default)]
    pub cfg: Vec<String>,
    #[serde(default)]
    pub paths: Vec<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Repository {
    pub owner: String,
    pub name: String,
    /// The branch that the revision is on and that pull requests merge
    /// into: `main` unless set. A pull request that targets another branch
    /// is compared with that branch.
    #[serde(default = "main_branch")]
    pub branch: String,
    /// What the project is, as a sentence, for the line under the report
    /// page's heading: "Candle, a machine learning framework for Rust."
    #[serde(default)]
    pub about: Option<String>,
}

fn main_branch() -> String {
    "main".to_string()
}

impl Repository {
    /// `owner-name`: the name of the target's snapshot, work clone, report,
    /// history file and page.
    pub fn slug(&self) -> String {
        format!("{}-{}", self.owner, self.name)
    }
}

/// A GitHub project board.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Board {
    /// Its URL, such as `https://github.com/users/<login>/projects/<number>`.
    pub url: String,
}

/// A kind of end point. Each path the `paths` patterns match (a file or a
/// directory), minus `exclude`, is one end point. Anything inside a matched
/// directory belongs to that end point rather than being one itself.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EndpointKind {
    pub paths: Vec<String>,
    #[serde(default)]
    pub exclude: Vec<String>,
    /// Its end points may exist only in open changes for now, as a
    /// directory the first such change creates, so `paths` may match
    /// nothing in the base tree. Without it, a pattern that matches nothing
    /// is a problem, since it is most often a typo.
    #[serde(default)]
    pub only_in_changes: bool,
}

/// One way for a type to apply. It matches when every condition it sets
/// holds, and it must set at least one: `paths`, `adds` or `title`.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TypeRule {
    /// How `paths` must match the changed files; required with `paths`.
    #[serde(rename = "match")]
    pub match_mode: Option<MatchMode>,
    #[serde(default)]
    pub paths: Vec<String>,
    /// The status the files matching `paths` must have.
    #[serde(default)]
    pub files: FileStatus,
    /// The change adds an end point of this kind: one the base tree lacks.
    pub adds: Option<String>,
    /// Files a change may also touch. With `match = "all"`, a file they
    /// match passes even if it doesn't match `paths` or lacks the status
    /// that `files` asks for. With `adds`, they aren't reported as also
    /// changed.
    #[serde(default)]
    pub allow_edits: Vec<String>,
    /// A regular expression the title must match.
    pub title: Option<String>,
}

/// One way for a topic to apply to a pull request or an issue. It matches
/// when every condition it sets holds, and it must set at least one
/// condition besides `kind`, `title_not` and `mentions_not`.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TopicRule {
    /// Only changes, or only issues.
    pub kind: Option<ItemKind>,
    /// A change has one of these types.
    #[serde(default)]
    pub types: Vec<String>,
    /// A change is specific to one of these machines.
    #[serde(default)]
    pub machines: Vec<String>,
    /// A change changes a file matching one of these.
    #[serde(default)]
    pub paths: Vec<String>,
    /// A regular expression the title must match.
    pub title: Option<String>,
    /// A regular expression the title must not match.
    pub title_not: Option<String>,
    /// A regular expression the item's description (its body) must match.
    pub body: Option<String>,
    /// The item has one of these labels.
    #[serde(default)]
    pub labels: Vec<String>,
    /// The item's author is one of these logins, compared ignoring case.
    #[serde(default)]
    pub authors: Vec<String>,
    /// The title names an end point of this kind by the last part of its
    /// path (`qwen3_vl` for `models/qwen3_vl`), written in any of the usual
    /// ways: `Qwen3 VL`, `qwen3-vl` or `qwen3_vl`.
    pub mentions: Option<String>,
    /// Names that `mentions` skips: end points named after an ordinary
    /// word, such as `based`, which titles mostly use as that word.
    #[serde(default)]
    pub mentions_not: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MatchMode {
    /// At least one changed file matches `paths`.
    Any,
    /// Every changed file matches `paths` or `allow_edits`.
    All,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FileStatus {
    #[default]
    Any,
    /// The files matching `paths` must be new: added by the change, or
    /// renamed or copied to a path the base doesn't have.
    New,
    /// The files matching `paths` must already exist.
    Existing,
}

/// One thing wrong with a config, located by its key path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Problem {
    pub location: String,
    pub message: String,
}

impl fmt::Display for Problem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.location, self.message)
    }
}

/// End point paths by kind, in sorted order.
pub type Endpoints = BTreeMap<String, Vec<String>>;

impl Config {
    pub fn parse(text: &str) -> Result<Self, toml::de::Error> {
        toml::from_str(text)
    }

    /// The project board in `[board]`, if any.
    pub fn board(&self) -> Result<Option<BoardRef>> {
        self.board
            .as_ref()
            .map(|board| board.url.parse())
            .transpose()
    }

    pub fn load(path: &Path) -> Result<Self> {
        let text =
            std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
        Self::parse(&text).with_context(|| format!("parsing {}", path.display()))
    }

    /// Validates the config against a repository tree and resolves its end
    /// points. On failure, returns every problem found rather than the first.
    pub fn check(&self, tree: &Tree) -> Result<Endpoints, Vec<Problem>> {
        let mut problems = Vec::new();
        let mut endpoints = Endpoints::new();

        let all: Vec<&str> = tree.entries().collect();
        let anywhere = Some(all.as_slice());

        if self.endpoints.is_empty() {
            problems.push(problem("endpoints", "no end point kinds are defined"));
        }
        for (kind, rule) in &self.endpoints {
            let at = format!("endpoints.{kind}");
            let candidates = if rule.only_in_changes { None } else { anywhere };
            let include = compile_all(
                &at,
                "paths",
                &rule.paths,
                candidates,
                NOTHING,
                &mut problems,
            );
            // An exclude is stale unless it removes something `paths`
            // reaches: a match, or a directory containing one. If `paths`
            // matched nothing, that is already reported, so skip the check.
            let included: Vec<&str> = all
                .iter()
                .copied()
                .filter(|entry| any_match(&include, entry))
                .collect();
            let reach: Vec<&str> = included
                .iter()
                .flat_map(|&entry| ancestors(entry).chain([entry]))
                .collect::<BTreeSet<_>>()
                .into_iter()
                .collect();
            let exclude = compile_all(
                &at,
                "exclude",
                &rule.exclude,
                (!reach.is_empty()).then_some(reach.as_slice()),
                "excludes nothing that `paths` matches",
                &mut problems,
            );
            if rule.paths.is_empty() {
                problems.push(problem(format!("{at}.paths"), "is empty"));
            }
            let found = resolve(&all, &EndpointMatcher { include, exclude });
            if found.is_empty() && !included.is_empty() {
                problems.push(problem(at, "every match is excluded"));
            }
            endpoints.insert(kind.clone(), found);
        }

        for (name, rules) in &self.types {
            if rules.is_empty() {
                problems.push(problem(format!("types.{name}"), "has no rules"));
            }
            if self.topics.is_empty() && !is_topic_name(name) {
                problems.push(problem(
                    format!("types.{name}"),
                    "is not a valid topic name, and without [topics] each type becomes a topic; \
                     use lowercase letters, digits and dashes, or add [topics]",
                ));
            }
            for (i, rule) in rules.iter().enumerate() {
                self.check_rule(&format!("types.{name}[{i}]"), rule, anywhere, &mut problems);
            }
        }

        for (name, rules) in &self.topics {
            let at = format!("topics.{name}");
            // A subtopic's name starts with its topic's: `<topic>/<name>`.
            match name.split('/').collect::<Vec<_>>()[..] {
                [name] if is_topic_name(name) => {}
                [parent, name] if is_topic_name(parent) && is_topic_name(name) => {
                    if !self.topics.contains_key(parent) {
                        problems.push(problem(
                            &at,
                            format!("is a subtopic of `{parent}`, which is not a topic"),
                        ));
                    }
                }
                _ => problems.push(problem(
                    &at,
                    "is not a valid topic name; use lowercase letters, digits and dashes, or for \
                     a subtopic, its topic's name, a slash and a name of that form",
                )),
            }
            if rules.is_empty() {
                problems.push(problem(&at, "has no rules"));
            }
            for (i, rule) in rules.iter().enumerate() {
                self.check_topic_rule(&format!("{at}[{i}]"), rule, anywhere, &mut problems);
            }
        }

        for (i, plan) in self.plans.iter().enumerate() {
            let at = format!("plans[{i}]");
            for topic in &plan.topics {
                if !self.topics.contains_key(topic) {
                    problems.push(problem(
                        format!("{at}.topics"),
                        format!("`{topic}` is not a topic"),
                    ));
                }
            }
            if plan.topics.is_empty() && plan.title.is_none() {
                problems.push(problem(&at, "has neither topics nor a title"));
            }
            for (key, pattern) in [("title", &plan.title), ("title_not", &plan.title_not)] {
                if let Some(pattern) = pattern
                    && let Err(err) = title_regex(pattern)
                {
                    problems.push(problem(format!("{at}.{key}"), err));
                }
            }
        }

        for (name, machine) in &self.machines {
            let at = format!("machines.{name}");
            compile_all(
                &at,
                "paths",
                &machine.paths,
                anywhere,
                NOTHING,
                &mut problems,
            );
            for (i, pattern) in machine.cfg.iter().enumerate() {
                if let Err(err) = cfg_pattern(pattern) {
                    problems.push(problem(
                        format!("{at}.cfg[{i}]"),
                        format!("`{pattern}` {err}"),
                    ));
                }
            }
            if machine.cfg.is_empty() && machine.paths.is_empty() {
                problems.push(problem(at, "sets neither `cfg` nor `paths`"));
            }
        }

        let rate = self.size.lines_per_hour;
        if !(rate.is_finite() && rate > 0.0) {
            problems.push(problem("size.lines_per_hour", "must be above 0"));
        }
        let one_review = self.size.one_review;
        if !(one_review.is_finite() && one_review > 0.0) {
            problems.push(problem("size.one_review", "must be above 0"));
        }
        for (name, class) in self.size.classes() {
            let at = format!("size.{name}");
            compile_all(&at, "paths", &class.paths, anywhere, NOTHING, &mut problems);
            if class.paths.is_empty() {
                problems.push(problem(format!("{at}.paths"), "is empty"));
            }
            if !(0.0..=1.0).contains(&class.weight) {
                problems.push(problem(format!("{at}.weight"), "must be from 0 to 1"));
            }
        }
        compile_all(
            "risk",
            "careful",
            &self.risk.careful,
            anywhere,
            NOTHING,
            &mut problems,
        );
        if !(self.risk.wide > 0.0 && self.risk.wide <= 1.0) {
            problems.push(problem("risk.wide", "must be above 0 and at most 1"));
        }
        for (i, name) in self.risk.low_types.iter().enumerate() {
            if !self.types.contains_key(name) {
                problems.push(problem(
                    format!("risk.low_types[{i}]"),
                    format!("`{name}` is not a type"),
                ));
            }
        }
        for (i, kind) in self.risk.depended_on.iter().enumerate() {
            if !self.endpoints.contains_key(kind) {
                problems.push(problem(
                    format!("risk.depended_on[{i}]"),
                    format!("`{kind}` is not an end point kind"),
                ));
            }
        }
        for (i, name) in self.lanes.unbatched.iter().enumerate() {
            if !self.types.contains_key(name) {
                problems.push(problem(
                    format!("lanes.unbatched[{i}]"),
                    format!("`{name}` is not a type"),
                ));
            }
        }
        for (i, label) in self.lanes.waiting.labels.iter().enumerate() {
            if label.trim().is_empty() {
                problems.push(problem(format!("lanes.waiting.labels[{i}]"), "is empty"));
            }
        }
        for (i, phrase) in self.stacks.phrases.iter().enumerate() {
            if !phrase.chars().any(char::is_alphanumeric) {
                problems.push(problem(
                    format!("stacks.phrases[{i}]"),
                    "has no letters or digits",
                ));
            } else if phrase.trim() != phrase {
                // Spaces before the phrase on a line are skipped, so a
                // phrase that starts with a space would never match.
                problems.push(problem(
                    format!("stacks.phrases[{i}]"),
                    "starts or ends with a space",
                ));
            }
        }
        let Rank {
            votes,
            conflicts,
            replaced,
            hours,
            fixes_first,
            radius,
            idle,
            severity,
        } = self.rank;
        for (name, exponent) in [
            ("votes", votes),
            ("conflicts", conflicts),
            ("replaced", replaced),
            ("hours", hours),
            ("radius", radius),
            ("idle", idle),
        ] {
            if !(0.0..=10.0).contains(&exponent) {
                problems.push(problem(format!("rank.{name}"), "must be from 0 to 10"));
            }
        }
        for level in Severity::ALL {
            let weight = severity.of(level);
            if !(weight > 0.0 && weight <= 1000.0) {
                problems.push(problem(
                    format!("rank.severity.{}", level.key()),
                    "must be above 0 and at most 1000",
                ));
            }
        }
        if fixes_first.is_some() && self.fixes.is_none() {
            problems.push(problem(
                "rank.fixes_first",
                "is set, but there is no [fixes] to say which changes are fixes",
            ));
        }
        if let Some(fixes) = &self.fixes {
            Self::check_fixes(fixes, anywhere, &mut problems);
        }
        if let Some(claims) = &self.claims {
            for (i, name) in claims.hardware.iter().enumerate() {
                if !name.chars().any(char::is_alphanumeric) {
                    problems.push(problem(
                        format!("claims.hardware[{i}]"),
                        "has no letters or digits",
                    ));
                }
            }
        }
        for (i, name) in self.repeats.skip.iter().enumerate() {
            if !self.size.classes().any(|(class, _)| class == name) {
                problems.push(problem(
                    format!("repeats.skip[{i}]"),
                    format!("`{name}` is not a class in [size]"),
                ));
            }
        }
        let similarity = self.repeats.similarity;
        if !(similarity > 0.0 && similarity <= 1.0) {
            problems.push(problem(
                "repeats.similarity",
                "must be above 0 and at most 1",
            ));
        }
        if self.repeats.min_tokens < 8 {
            problems.push(problem("repeats.min_tokens", "must be at least 8"));
        }
        if let Err(err) = self.board() {
            problems.push(problem("board.url", format!("{err:#}")));
        }
        let mut names = BTreeSet::new();
        for (i, step) in self.fork.steps.iter().enumerate() {
            let at = format!("fork.steps[{i}]");
            if step.name.trim().is_empty() {
                problems.push(problem(format!("{at}.name"), "is empty"));
            } else if !names.insert(step.name.as_str()) {
                problems.push(problem(format!("{at}.name"), "names another step too"));
            }
            if step.run.first().is_none_or(|program| program.is_empty()) {
                problems.push(problem(format!("{at}.run"), "names no program"));
            }
            if step.minutes == Some(0) {
                problems.push(problem(format!("{at}.minutes"), "must be at least 1"));
            }
            if let Some(Err(message)) = step.quote_from.as_deref().map(title_regex) {
                problems.push(problem(format!("{at}.quote_from"), message));
            }
        }
        for (i, path) in self.fork.keep.iter().flatten().enumerate() {
            if path.trim().is_empty() {
                problems.push(problem(format!("fork.keep[{i}]"), "is empty"));
            }
        }
        if let Some(sandbox) = &self.fork.sandbox {
            if sandbox.image.trim().is_empty() {
                problems.push(problem("fork.sandbox.image", "is empty"));
            }
            for (field, commands) in [("setup", &sandbox.setup), ("fetch", &sandbox.fetch)] {
                for (i, command) in commands.iter().enumerate() {
                    if command.first().is_none_or(|program| program.is_empty()) {
                        problems.push(problem(
                            format!("fork.sandbox.{field}[{i}]"),
                            "names no program",
                        ));
                    }
                }
            }
            for name in sandbox.env.keys() {
                if name.is_empty() || name.contains('=') {
                    problems.push(problem(
                        format!("fork.sandbox.env.{name}"),
                        "is not a variable's name",
                    ));
                }
            }
        }
        if let Some(repository) = &self.fork.repository {
            let plain = |part: &str| {
                !part.is_empty()
                    && !part.starts_with('.')
                    && part
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c))
            };
            match repository.split_once('/') {
                Some((owner, name)) if plain(owner) && plain(name) => {
                    if owner == self.repository.owner && name == self.repository.name {
                        problems.push(problem(
                            "fork.repository",
                            "is the target itself; name a fork of it",
                        ));
                    }
                }
                _ => problems.push(problem("fork.repository", "is not owner/name")),
            }
        }
        if self.fork.branch.trim().is_empty()
            || self
                .fork
                .branch
                .contains(|c: char| c.is_whitespace() || c == ':')
            || self.fork.branch.starts_with('-')
        {
            problems.push(problem("fork.branch", "is not a branch name"));
        }

        if problems.is_empty() {
            Ok(endpoints)
        } else {
            Err(problems)
        }
    }

    fn check_fixes(fixes: &Fixes, anywhere: Option<&[&str]>, problems: &mut Vec<Problem>) {
        compile_all(
            "fixes",
            "outside",
            &fixes.outside,
            anywhere,
            NOTHING,
            problems,
        );
        for (key, pattern) in [
            ("title", Some(&fixes.title)),
            ("title_not", fixes.title_not.as_ref()),
        ] {
            if let Some(Err(err)) = pattern.map(|p| title_regex(p)) {
                problems.push(problem(format!("fixes.{key}"), err));
            }
        }
        for (severity, rule) in &fixes.severity {
            let at = format!("fixes.severity.{}", severity.key());
            if rule.title.is_none() && rule.body.is_none() {
                problems.push(problem(&at, "sets neither `title` nor `body`"));
            }
            for (key, pattern) in [("title", &rule.title), ("body", &rule.body)] {
                if let Some(Err(err)) = pattern.as_deref().map(title_regex) {
                    problems.push(problem(format!("{at}.{key}"), err));
                }
            }
        }
    }

    fn check_topic_rule(
        &self,
        at: &str,
        rule: &TopicRule,
        anywhere: Option<&[&str]>,
        problems: &mut Vec<Problem>,
    ) {
        compile_all(at, "paths", &rule.paths, anywhere, NOTHING, problems);
        for (i, name) in rule.types.iter().enumerate() {
            if !self.types.contains_key(name) {
                problems.push(problem(
                    format!("{at}.types[{i}]"),
                    format!("`{name}` is not a type"),
                ));
            }
        }
        for (i, name) in rule.machines.iter().enumerate() {
            if !self.machines.contains_key(name) {
                problems.push(problem(
                    format!("{at}.machines[{i}]"),
                    format!("`{name}` is not a machine"),
                ));
            }
        }
        for (key, pattern) in [
            ("title", &rule.title),
            ("title_not", &rule.title_not),
            ("body", &rule.body),
        ] {
            if let Some(pattern) = pattern
                && let Err(err) = title_regex(pattern)
            {
                problems.push(problem(format!("{at}.{key}"), err));
            }
        }
        if let Some(kind) = &rule.mentions
            && !self.endpoints.contains_key(kind)
        {
            problems.push(problem(
                format!("{at}.mentions"),
                format!("`{kind}` is not an end point kind"),
            ));
        }
        if !rule.mentions_not.is_empty() && rule.mentions.is_none() {
            problems.push(problem(
                format!("{at}.mentions_not"),
                "only holds with `mentions`",
            ));
        }
        let changes_only =
            !rule.types.is_empty() || !rule.machines.is_empty() || !rule.paths.is_empty();
        if changes_only && rule.kind == Some(ItemKind::Issue) {
            problems.push(problem(
                format!("{at}.kind"),
                "is \"issue\", but `types`, `machines` and `paths` only hold for changes",
            ));
        }
        if !changes_only
            && rule.title.is_none()
            && rule.body.is_none()
            && rule.labels.is_empty()
            && rule.authors.is_empty()
            && rule.mentions.is_none()
        {
            problems.push(problem(
                at,
                "sets no condition; give `types`, `machines`, `paths`, `title`, `body`, \
                 `labels`, `authors` or `mentions`",
            ));
        }
    }

    fn check_rule(
        &self,
        at: &str,
        rule: &TypeRule,
        anywhere: Option<&[&str]>,
        problems: &mut Vec<Problem>,
    ) {
        compile_all(at, "paths", &rule.paths, anywhere, NOTHING, problems);
        compile_all(
            at,
            "allow_edits",
            &rule.allow_edits,
            anywhere,
            NOTHING,
            problems,
        );
        match (rule.match_mode, rule.paths.is_empty()) {
            (Some(_), true) => problems.push(problem(format!("{at}.paths"), "is empty")),
            (None, false) => {
                problems.push(problem(format!("{at}.match"), "is required with `paths`"))
            }
            (None, true) if rule.files != FileStatus::Any => {
                problems.push(problem(format!("{at}.files"), "only applies with `paths`"));
            }
            _ => {}
        }
        if !rule.allow_edits.is_empty()
            && rule.match_mode != Some(MatchMode::All)
            && rule.adds.is_none()
        {
            problems.push(problem(
                format!("{at}.allow_edits"),
                "only applies with match = \"all\" or `adds`",
            ));
        }
        if let Some(kind) = &rule.adds
            && !self.endpoints.contains_key(kind)
        {
            problems.push(problem(
                format!("{at}.adds"),
                format!("`{kind}` is not an end point kind"),
            ));
        }
        if let Some(title) = &rule.title
            && let Err(err) = title_regex(title)
        {
            problems.push(problem(format!("{at}.title"), err));
        }
        if rule.match_mode.is_none()
            && rule.paths.is_empty()
            && rule.adds.is_none()
            && rule.title.is_none()
        {
            problems.push(problem(
                at,
                "sets no condition; give `paths`, `adds` or `title`",
            ));
        }
    }
}

/// Finds the end point a path belongs to, by the same rules that
/// [`Config::check`] uses to resolve end points.
#[derive(Debug, Clone)]
pub struct EndpointMatcher {
    include: Vec<GlobMatcher>,
    exclude: Vec<GlobMatcher>,
}

impl EndpointMatcher {
    pub fn new(kind: &EndpointKind) -> Result<Self> {
        Ok(Self {
            include: globs(&kind.paths)?,
            exclude: globs(&kind.exclude)?,
        })
    }

    /// The end point containing `path`: the outermost of `path` and its
    /// ancestors that `paths` matches. `None` if `paths` matches none of
    /// them, or if `exclude` matches one at or above the outermost match.
    pub fn endpoint_of<'a>(&self, path: &'a str) -> Option<&'a str> {
        for prefix in ancestors(path).chain([path]) {
            if any_match(&self.exclude, prefix) {
                return None;
            }
            if any_match(&self.include, prefix) {
                return Some(prefix);
            }
        }
        None
    }
}

/// Compiles patterns that [`Config::check`] has accepted.
pub fn globs(patterns: &[String]) -> Result<Vec<GlobMatcher>> {
    patterns
        .iter()
        .map(|pattern| compile(pattern).map_err(|err| anyhow!("`{pattern}` {err}")))
        .collect()
}

pub fn any_match(globs: &[GlobMatcher], path: &str) -> bool {
    globs.iter().any(|glob| glob.is_match(path))
}

/// Compiles a regular expression from the config, such as a `title`. The
/// error is a single line, since the regex crate's own message draws a
/// caret diagram over several.
pub fn title_regex(pattern: &str) -> Result<Regex, String> {
    Regex::new(pattern).map_err(|err| {
        let message = err.to_string();
        let last = message.lines().last().unwrap_or_default();
        format!(
            "is not a valid regular expression: {}",
            last.trim_start_matches("error: ")
        )
    })
}

/// A cfg predicate pattern from a [`Machine`]: its key and a matcher for
/// its value.
pub fn cfg_pattern(pattern: &str) -> Result<(String, GlobMatcher), String> {
    static FORM: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"^\s*(target_arch|target_feature|target_os|target_family|feature)\s*=\s*"([^"]+)"\s*$"#)
            .expect("valid regex")
    });
    let parts = FORM.captures(pattern).ok_or(
        "is not a cfg predicate; write e.g. `target_arch = \"aarch64\"` (keys: target_arch, \
         target_feature, target_os, target_family, feature)",
    )?;
    let value = GlobBuilder::new(&parts[2])
        .build()
        .map_err(|err| format!("has an invalid value pattern: {}", err.kind()))?;
    Ok((parts[1].to_string(), value.compile_matcher()))
}

/// Whether any of `globs` matches `path` or a directory containing it.
pub fn matches_within(globs: &[GlobMatcher], path: &str) -> bool {
    ancestors(path)
        .chain([path])
        .any(|entry| any_match(globs, entry))
}

const NOTHING: &str = "matches nothing";

/// Whether `name` can name a topic. Topic names go in URLs and HTML
/// attributes, so they are lowercase letters, digits and dashes, not
/// starting with a dash: `core-training`.
fn is_topic_name(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with('-')
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

fn problem(location: impl Into<String>, message: impl Into<String>) -> Problem {
    Problem {
        location: location.into(),
        message: message.into(),
    }
}

/// Compiles each pattern, reporting malformed ones. With `candidates`, also
/// reports each pattern that matches none of them, saying `unmatched`.
/// Returns the patterns that compiled, whether or not they matched.
fn compile_all(
    at: &str,
    key: &str,
    patterns: &[String],
    candidates: Option<&[&str]>,
    unmatched: &str,
    problems: &mut Vec<Problem>,
) -> Vec<GlobMatcher> {
    let mut matchers = Vec::new();
    for (i, pattern) in patterns.iter().enumerate() {
        let location = format!("{at}.{key}[{i}]");
        match compile(pattern) {
            Ok(matcher) => {
                if let Some(candidates) = candidates
                    && !candidates.iter().any(|entry| matcher.is_match(entry))
                {
                    problems.push(problem(location, format!("`{pattern}` {unmatched}")));
                }
                matchers.push(matcher);
            }
            Err(message) => problems.push(problem(location, format!("`{pattern}` {message}"))),
        }
    }
    matchers
}

fn compile(pattern: &str) -> Result<GlobMatcher, String> {
    if pattern.is_empty() {
        return Err("is empty".into());
    }
    if pattern.starts_with('/') {
        return Err("starts with `/`; patterns are relative to the repository root".into());
    }
    if pattern.starts_with("./") {
        return Err("starts with `./`; drop it".into());
    }
    if pattern.ends_with('/') {
        return Err("ends with `/`; drop it to match the directory".into());
    }
    GlobBuilder::new(pattern)
        .literal_separator(true)
        .build()
        .map(|glob| glob.compile_matcher())
        .map_err(|err| format!("is not a valid glob: {}", err.kind()))
}

/// The end points among `entries`: each entry that is an end point itself,
/// rather than inside another one or excluded.
fn resolve(entries: &[&str], matcher: &EndpointMatcher) -> Vec<String> {
    entries
        .iter()
        .filter(|&&entry| matcher.endpoint_of(entry) == Some(entry))
        .map(|&entry| entry.to_string())
        .collect()
}

fn ancestors(path: &str) -> impl Iterator<Item = &str> {
    path.match_indices('/').map(move |(i, _)| &path[..i])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tree() -> Tree {
        Tree::from_files([
            "Cargo.toml",
            "README.md",
            "core/Cargo.toml",
            "core/src/backprop.rs",
            "core/src/cpu_backend/mod.rs",
            "models/mod.rs",
            "models/llama.rs",
            "models/whisper/mod.rs",
            "models/whisper/audio.rs",
        ])
    }

    fn check(toml: &str) -> Result<Endpoints, Vec<Problem>> {
        Config::parse(toml)
            .expect("test config parses")
            .check(&tree())
    }

    fn locations(problems: &[Problem]) -> Vec<&str> {
        problems.iter().map(|p| p.location.as_str()).collect()
    }

    const HEADER: &str = "[repository]\nowner = \"o\"\nname = \"n\"\n";

    #[test]
    fn a_forks_sandbox_names_an_image_and_runs_programs() {
        let toml = |sandbox: &str| {
            format!("{HEADER}[fork.sandbox]\n{sandbox}[endpoints.models]\npaths = [\"models/*\"]\n")
        };
        let good = toml(
            "image = \"rust:1\"\nsetup = [[\"rustup\", \"component\", \"add\", \"clippy\"]]\n\
             env = { CARGO_HOME = \"/cache/cargo\" }\nfetch = [[\"cargo\", \"fetch\"]]\n",
        );
        let config = Config::parse(&good).unwrap();
        assert_eq!(
            config.fork.sandbox,
            Some(Sandbox {
                image: "rust:1".into(),
                setup: vec![vec![
                    "rustup".into(),
                    "component".into(),
                    "add".into(),
                    "clippy".into()
                ]],
                env: [("CARGO_HOME".to_string(), "/cache/cargo".to_string())].into(),
                fetch: vec![vec!["cargo".into(), "fetch".into()]],
                network: false,
                pull: true,
            })
        );
        assert!(check(&good).is_ok());
        let built_here = Config::parse(&toml("image = \"mine\"\npull = false\nnetwork = true\n"));
        let built_here = built_here.unwrap().fork.sandbox.unwrap();
        assert!(!built_here.pull && built_here.network);
        let bad = toml(
            "image = \" \"\nsetup = [[], [\"\"]]\nenv = { \"A=B\" = \"c\", \"\" = \"d\" }\nfetch = [[]]\n",
        );
        assert_eq!(
            locations(&check(&bad).unwrap_err()),
            [
                "fork.sandbox.image",
                "fork.sandbox.setup[0]",
                "fork.sandbox.setup[1]",
                "fork.sandbox.fetch[0]",
                "fork.sandbox.env.",
                "fork.sandbox.env.A=B",
            ]
        );
    }

    #[test]
    fn a_forks_repository_is_another_owners_and_its_branch_is_a_name() {
        let toml = |fork: &str| {
            format!("{HEADER}[fork]\n{fork}[endpoints.models]\npaths = [\"models/*\"]\n")
        };
        let config = Config::parse(&toml("")).unwrap();
        assert_eq!(config.fork.repository, None);
        assert_eq!(config.fork.branch, "main");
        assert!(check(&toml("")).is_ok());
        let named = toml("repository = \"someone/n\"\nbranch = \"next\"\n");
        let config = Config::parse(&named).unwrap();
        assert_eq!(config.fork.repository.as_deref(), Some("someone/n"));
        assert_eq!(config.fork.branch, "next");
        assert!(check(&named).is_ok());
        for bad in ["o/n", "someone", "some one/n", "/n", "a/b/c"] {
            let problems = check(&toml(&format!("repository = \"{bad}\"\n"))).unwrap_err();
            assert_eq!(locations(&problems), ["fork.repository"], "{bad}");
        }
        for bad in ["", " ", "a b", "a:b", "-x"] {
            let problems = check(&toml(&format!("branch = \"{bad}\"\n"))).unwrap_err();
            assert_eq!(locations(&problems), ["fork.branch"], "{bad:?}");
        }
    }

    #[test]
    fn a_forks_steps_are_named_once_and_run_a_program() {
        let toml =
            |steps: &str| format!("{HEADER}{steps}[endpoints.models]\npaths = [\"models/*\"]\n");
        let good = toml(
            "[fork]\nkeep = [\"/target\"]\n\
             [[fork.steps]]\nname = \"build\"\nrun = [\"cargo\", \"check\"]\n\
             [[fork.steps]]\nname = \"test\"\nrun = [\"cargo\", \"test\"]\nminutes = 30\n\
             quote_from = \"^error\"\n",
        );
        let config = Config::parse(&good).unwrap();
        assert_eq!(config.fork.keep, Some(vec!["/target".to_string()]));
        assert_eq!(
            config.fork.steps[1],
            Step {
                name: "test".into(),
                run: vec!["cargo".into(), "test".into()],
                minutes: Some(30),
                quote_from: Some("^error".into()),
            }
        );
        assert!(check(&good).is_ok());
        let none = Config::parse(&toml("")).unwrap();
        assert!(none.fork.steps.is_empty() && none.fork.keep.is_none());
        let bad = toml(
            "[fork]\nkeep = [\"/target\", \" \"]\n\
             [[fork.steps]]\nname = \"build\"\nrun = []\n\
             [[fork.steps]]\nname = \"build\"\nrun = [\"\"]\nminutes = 0\n\
             [[fork.steps]]\nname = \" \"\nrun = [\"make\"]\nquote_from = \"(\"\n",
        );
        let problems = check(&bad).unwrap_err();
        assert_eq!(
            locations(&problems),
            [
                "fork.steps[0].run",
                "fork.steps[1].name",
                "fork.steps[1].run",
                "fork.steps[1].minutes",
                "fork.steps[2].name",
                "fork.steps[2].quote_from",
                "fork.keep[1]",
            ]
        );
    }

    #[test]
    fn a_board_url_must_name_a_project() {
        let with = |url: &str| {
            format!("{HEADER}[board]\nurl = \"{url}\"\n[endpoints.models]\npaths = [\"models/*\"]")
        };
        let good = Config::parse(&with("https://github.com/orgs/o/projects/7")).unwrap();
        let board = good.board().unwrap().unwrap();
        assert!(board.organization && board.login == "o" && board.number == 7);
        assert!(good.check(&tree()).is_ok());
        let problems = check(&with("https://github.com/o/n")).unwrap_err();
        assert_eq!(locations(&problems), ["board.url"]);
        let none = Config::parse(&format!(
            "{HEADER}[endpoints.models]\npaths = [\"models/*\"]"
        ));
        assert!(none.unwrap().board().unwrap().is_none());
        assert_eq!(good.repository.slug(), "o-n");
    }

    #[test]
    fn resolves_files_and_directories_as_end_points() {
        let endpoints = check(&format!(
            "{HEADER}
            [endpoints.models]
            paths = [\"models/*\"]
            exclude = [\"models/mod.rs\"]
            [endpoints.backends]
            paths = [\"core/src/cpu_backend\"]"
        ))
        .unwrap();
        assert_eq!(endpoints["models"], ["models/llama.rs", "models/whisper"]);
        assert_eq!(endpoints["backends"], ["core/src/cpu_backend"]);
    }

    #[test]
    fn nested_matches_fold_into_the_outermost() {
        let endpoints = check(&format!(
            "{HEADER}
            [endpoints.models]
            paths = [\"models/**\"]
            exclude = [\"models/mod.rs\"]"
        ))
        .unwrap();
        assert_eq!(endpoints["models"], ["models/llama.rs", "models/whisper"]);
    }

    #[test]
    fn star_stays_in_one_directory_and_double_star_reaches_the_root() {
        let endpoints = check(&format!(
            "{HEADER}
            [endpoints.shallow]
            paths = [\"core/*.toml\"]
            [endpoints.manifests]
            paths = [\"**/Cargo.toml\"]"
        ))
        .unwrap();
        assert_eq!(endpoints["shallow"], ["core/Cargo.toml"]);
        assert_eq!(endpoints["manifests"], ["Cargo.toml", "core/Cargo.toml"]);
    }

    #[test]
    fn a_kind_only_in_changes_may_match_nothing_yet() {
        let endpoints = check(&format!(
            "{HEADER}
            [endpoints.models]
            paths = [\"models/*\"]
            [endpoints.experiments]
            paths = [\"experiments/*\"]
            only_in_changes = true"
        ))
        .unwrap();
        assert!(endpoints["experiments"].is_empty());
    }

    #[test]
    fn a_plan_names_topics_that_exist_and_valid_titles() {
        let problems = check(&format!(
            "{HEADER}
            [endpoints.models]
            paths = [\"models/*\"]
            [[topics.rope]]
            title = \"rope\"
            [[plans]]
            number = 1
            name = \"one rope\"
            kind = \"shared\"
            topics = [\"rope\", \"attention\"]
            title_not = \"(\"
            [[plans]]
            number = 2
            name = \"nothing\"
            kind = \"revamp\""
        ))
        .unwrap_err();
        assert_eq!(
            locations(&problems),
            ["plans[0].topics", "plans[0].title_not", "plans[1]"]
        );
    }

    #[test]
    fn reports_every_problem_not_just_the_first() {
        let problems = check(&format!(
            "{HEADER}
            [endpoints.models]
            paths = [\"model/*\", \"models/*\"]
            exclude = [\"models/gone.rs\"]
            [[types.autograd]]
            match = \"any\"
            paths = [\"core/src/backprop.rs\", \"core/src/backprops.rs\"]"
        ))
        .unwrap_err();
        assert_eq!(
            locations(&problems),
            [
                "endpoints.models.paths[0]",
                "endpoints.models.exclude[0]",
                "types.autograd[0].paths[1]",
            ]
        );
        assert_eq!(problems[0].message, "`model/*` matches nothing");
    }

    #[test]
    fn size_risk_and_lanes_are_checked() {
        let problems = check(&format!(
            "{HEADER}
            [endpoints.models]
            paths = [\"models/*\"]
            [[types.docs]]
            match = \"all\"
            paths = [\"**/*.md\"]
            [size]
            lines_per_hour = 0
            one_review = -1
            [size.tests]
            weight = 1.5
            paths = [\"**/tests\"]
            [size.docs]
            weight = 0.25
            paths = []
            [risk]
            careful = [\"core/src/backprop.rs\", \"core/src/device.rs\"]
            wide = 0
            low_types = [\"docs\", \"infra\"]
            depended_on = [\"backends\"]
            [lanes]
            unbatched = [\"perf\"]
            [lanes.waiting]
            labels = [\"WIP\", \" \"]
            [stacks]
            phrases = [\"depends on\", \": \", \" built on\"]
            [rank]
            votes = -1
            conflicts = nan
            replaced = 10.5
            hours = 400
            [repeats]
            skip = [\"tests\", \"examples\"]
            similarity = 0
            min_tokens = 7"
        ))
        .unwrap_err();
        assert_eq!(
            locations(&problems),
            [
                "size.lines_per_hour",
                "size.one_review",
                "size.tests.paths[0]",
                "size.tests.weight",
                "size.docs.paths",
                "risk.careful[1]",
                "risk.wide",
                "risk.low_types[1]",
                "risk.depended_on[0]",
                "lanes.unbatched[0]",
                "lanes.waiting.labels[1]",
                "stacks.phrases[1]",
                "stacks.phrases[2]",
                "rank.votes",
                "rank.conflicts",
                "rank.replaced",
                "rank.hours",
                "repeats.skip[1]",
                "repeats.similarity",
                "repeats.min_tokens",
            ]
        );
        // Left out, these sections take their defaults: no file class
        // weighs less than source, and no type, label or phrase is set.
        let config = Config::parse(&format!(
            "{HEADER}
            [endpoints.models]
            paths = [\"models/*\"]"
        ))
        .unwrap();
        assert_eq!(config.size.classes().count(), 0);
        assert_eq!((config.risk.wide, config.risk.small), (0.1, 50));
        assert!(config.lanes.unbatched.is_empty());
        assert!(!config.lanes.waiting.any());
        assert!(config.stacks.phrases.is_empty());
    }

    #[test]
    fn fixes_claims_and_their_ranking_are_checked() {
        let problems = check(&format!(
            "{HEADER}
            [endpoints.models]
            paths = [\"models/*\"]
            [fixes]
            title = '(?i)\\bfix'
            title_not = '('
            outside = [\"docs\"]
            [fixes.severity.breaks]
            body = '[a-'
            [fixes.severity.minor]
            [claims]
            hardware = [\"M2 Max\", \" - \"]
            [rank]
            radius = 11
            idle = -1
            [rank.severity]
            wrong-results = 0"
        ))
        .unwrap_err();
        assert_eq!(
            locations(&problems),
            [
                "rank.radius",
                "rank.idle",
                "rank.severity.wrong-results",
                "fixes.outside[0]",
                "fixes.title_not",
                "fixes.severity.breaks.body",
                "fixes.severity.minor",
                "claims.hardware[1]",
            ]
        );
        // Fixes can't come first without rules for which changes are fixes.
        let problems = check(&format!(
            "{HEADER}
            [endpoints.models]
            paths = [\"models/*\"]
            [rank]
            fixes_first = \"breaks\""
        ))
        .unwrap_err();
        assert_eq!(locations(&problems), ["rank.fixes_first"]);
        // A severity that isn't one of the four doesn't parse.
        assert!(
            Config::parse(&format!(
                "{HEADER}[endpoints.models]\npaths = [\"models/*\"]\n\
                 [fixes]\ntitle = 'fix'\n[fixes.severity.severe]\ntitle = 'x'\n"
            ))
            .is_err()
        );
        // Left out, these sections take their defaults: nothing is a fix,
        // no fix comes first, and every severity weighs 1.
        let config = Config::parse(&format!(
            "{HEADER}[endpoints.models]\npaths = [\"models/*\"]"
        ))
        .unwrap();
        assert!(config.fixes.is_none() && config.claims.is_none());
        assert_eq!(config.rank, Rank::default());
        assert!(!config.rank.first(Severity::WrongResults));
    }

    #[test]
    fn a_draft_or_a_label_makes_a_change_wait() {
        let waiting = Waiting {
            drafts: true,
            labels: vec!["awaiting-author".into(), "WIP".into()],
        };
        let labels =
            |names: &[&str]| -> Vec<String> { names.iter().map(|n| n.to_string()).collect() };
        assert_eq!(
            waiting.reasons(true, &labels(&["t-algebra", "WIP", "awaiting-author"])),
            ["draft", "awaiting-author", "WIP"]
        );
        assert!(
            waiting
                .reasons(false, &labels(&["t-algebra", "wip"]))
                .is_empty()
        );
        let labels_only = Waiting {
            drafts: false,
            ..waiting
        };
        assert!(labels_only.reasons(true, &[]).is_empty());
        assert!(labels_only.any() && !Waiting::default().any());
    }

    #[test]
    fn rejects_malformed_patterns() {
        let problems = check(&format!(
            "{HEADER}
            [endpoints.models]
            paths = [\"/models/*\", \"./models/*\", \"models/\", \"\", \"models/[\"]"
        ))
        .unwrap_err();
        let messages: Vec<_> = problems.iter().map(|p| p.message.as_str()).collect();
        assert!(messages[0].contains("starts with `/`"), "{messages:?}");
        assert!(messages[1].contains("starts with `./`"), "{messages:?}");
        assert!(messages[2].contains("ends with `/`"), "{messages:?}");
        assert!(messages[3].contains("is empty"), "{messages:?}");
        assert!(messages[4].contains("not a valid glob"), "{messages:?}");
        assert_eq!(problems.len(), 5);
    }

    #[test]
    fn everything_excluded_is_a_problem() {
        let problems = check(&format!(
            "{HEADER}
            [endpoints.models]
            paths = [\"models/mod.rs\"]
            exclude = [\"models/*.rs\"]"
        ))
        .unwrap_err();
        assert_eq!(locations(&problems), ["endpoints.models"]);
    }

    #[test]
    fn allow_edits_requires_match_all_or_adds() {
        let problems = check(&format!(
            "{HEADER}
            [endpoints.models]
            paths = [\"models/*\"]
            [[types.model-add]]
            adds = \"models\"
            allow_edits = [\"models/mod.rs\"]
            [[types.model-add]]
            match = \"any\"
            files = \"new\"
            paths = [\"models/**\"]
            allow_edits = [\"models/mod.rs\"]"
        ))
        .unwrap_err();
        assert_eq!(locations(&problems), ["types.model-add[1].allow_edits"]);
    }

    #[test]
    fn rule_conditions_are_checked() {
        let problems = check(&format!(
            "{HEADER}
            [endpoints.models]
            paths = [\"models/*\"]
            [[types.a]]
            adds = \"modles\"
            [[types.a]]
            title = \"(unclosed\"
            [[types.b]]
            paths = [\"models/**\"]
            [[types.b]]
            files = \"new\"
            [types]
            c = []"
        ))
        .unwrap_err();
        assert_eq!(
            locations(&problems),
            [
                "types.a[0].adds",
                "types.a[1].title",
                "types.b[0].match",
                "types.b[1].files",
                "types.b[1]",
                "types.c",
            ]
        );
        assert_eq!(problems[0].message, "`modles` is not an end point kind");
        assert_eq!(
            problems[1].message,
            "is not a valid regular expression: unclosed group"
        );
    }

    #[test]
    fn topic_rules_are_checked() {
        let problems = check(&format!(
            "{HEADER}
            [endpoints.models]
            paths = [\"models/*\"]
            [machines.cuda]
            cfg = ['feature = \"cuda\"']
            [[types.docs]]
            title = \"docs\"
            [[topics.ok]]
            kind = \"issue\"
            mentions = \"models\"
            [[topics.ok]]
            types = [\"docs\"]
            machines = [\"cuda\"]
            paths = [\"models/**\"]
            title_not = \"wip\"
            [[topics.a]]
            types = [\"doc\"]
            machines = [\"cpu\"]
            paths = [\"model/*\"]
            [[topics.a]]
            title = \"(\"
            title_not = \"[\"
            mentions = \"model\"
            [[topics.b]]
            kind = \"issue\"
            paths = [\"models/**\"]
            [[topics.b]]
            kind = \"change\"
            title_not = \"wip\"
            [[topics.b]]
            title = \"x\"
            mentions_not = [\"based\"]
            [[topics.Bad_name]]
            title = \"x\"
            [[topics.\"ok/sub\"]]
            body = \"speculative\"
            [[topics.\"none/sub\"]]
            title = \"x\"
            [[topics.\"ok/sub/deeper\"]]
            title = \"x\"
            [[topics.\"ok/\"]]
            title = \"x\"
            [[topics.\"ok/bad\"]]
            body = \"(\"
            [topics]
            c = []"
        ))
        .unwrap_err();
        assert_eq!(
            locations(&problems),
            [
                "topics.Bad_name",
                "topics.a[0].paths[0]",
                "topics.a[0].types[0]",
                "topics.a[0].machines[0]",
                "topics.a[1].title",
                "topics.a[1].title_not",
                "topics.a[1].mentions",
                "topics.b[0].kind",
                "topics.b[1]",
                "topics.b[2].mentions_not",
                "topics.c",
                "topics.none/sub",
                "topics.ok/",
                "topics.ok/bad[0].body",
                "topics.ok/sub/deeper",
            ]
        );
        assert_eq!(problems[2].message, "`doc` is not a type");
        assert_eq!(problems[6].message, "`model` is not an end point kind");
        assert_eq!(
            problems[11].message,
            "is a subtopic of `none`, which is not a topic"
        );
    }

    #[test]
    fn without_topics_each_type_must_be_a_topic_name() {
        let types = "[endpoints.models]\npaths = [\"models/*\"]\n\
                     [[types.\"Model Add\"]]\ntitle = \"x\"\n[[types.docs]]\ntitle = \"y\"";
        let problems = check(&format!("{HEADER}\n{types}")).unwrap_err();
        assert_eq!(locations(&problems), ["types.Model Add"]);
        // When the config has topics, a type can have any name.
        check(&format!(
            "{HEADER}\n{types}\n[[topics.docs]]\ntypes = [\"docs\"]"
        ))
        .unwrap();
    }

    #[test]
    fn endpoint_of_agrees_with_check() {
        let kind = EndpointKind {
            paths: vec!["models/**".into()],
            exclude: vec!["models/mod.rs".into(), "models/whisper/audio.rs".into()],
            only_in_changes: false,
        };
        let matcher = EndpointMatcher::new(&kind).unwrap();
        assert_eq!(
            matcher.endpoint_of("models/llama.rs"),
            Some("models/llama.rs")
        );
        // Inside a matched directory, the outermost match wins, even over an
        // exclude below it.
        assert_eq!(
            matcher.endpoint_of("models/whisper/audio.rs"),
            Some("models/whisper")
        );
        assert_eq!(matcher.endpoint_of("models/new/mod.rs"), Some("models/new"));
        assert_eq!(matcher.endpoint_of("models/mod.rs"), None);
        assert_eq!(matcher.endpoint_of("core/src/backprop.rs"), None);
    }

    #[test]
    fn empty_lists_are_problems() {
        let problems = check(&format!(
            "{HEADER}
            [endpoints.models]
            paths = []
            [[types.docs]]
            match = \"all\"
            paths = []"
        ))
        .unwrap_err();
        assert_eq!(
            locations(&problems),
            ["endpoints.models.paths", "types.docs[0].paths"]
        );
    }

    #[test]
    fn unknown_keys_are_rejected() {
        let err = Config::parse(&format!(
            "{HEADER}
            [endpoints.models]
            path = [\"models/*\"]"
        ))
        .unwrap_err();
        assert!(err.to_string().contains("unknown field `path`"), "{err}");
    }

    #[test]
    fn a_type_is_a_list_of_rules() {
        let err = Config::parse(&format!(
            "{HEADER}
            [endpoints.models]
            paths = [\"models/*\"]
            [types.docs]
            match = \"all\"
            paths = [\"**/*.md\"]"
        ))
        .unwrap_err();
        assert!(err.to_string().contains("expected a sequence"), "{err}");
    }

    #[test]
    fn excluding_a_directory_excludes_its_contents() {
        let endpoints = check(&format!(
            "{HEADER}
            [endpoints.models]
            paths = [\"models/**\"]
            exclude = [\"models/whisper\", \"models/mod.rs\"]"
        ))
        .unwrap();
        assert_eq!(endpoints["models"], ["models/llama.rs"]);
    }

    #[test]
    fn excluding_an_ancestor_of_a_match_is_not_stale() {
        let endpoints = check(&format!(
            "{HEADER}
            [endpoints.modules]
            paths = [\"**/mod.rs\"]
            exclude = [\"models\"]"
        ))
        .unwrap();
        assert_eq!(endpoints["modules"], ["core/src/cpu_backend/mod.rs"]);
    }

    #[test]
    fn exclude_must_remove_something_paths_matches() {
        // `core/src/backprop.rs` exists, but `models/*` never reaches it.
        let problems = check(&format!(
            "{HEADER}
            [endpoints.models]
            paths = [\"models/*\"]
            exclude = [\"core/src/backprop.rs\"]"
        ))
        .unwrap_err();
        assert_eq!(locations(&problems), ["endpoints.models.exclude[0]"]);
        assert_eq!(
            problems[0].message,
            "`core/src/backprop.rs` excludes nothing that `paths` matches"
        );
    }

    #[test]
    fn unmatched_paths_are_reported_once() {
        let problems = check(&format!(
            "{HEADER}
            [endpoints.models]
            paths = [\"model/*\"]
            exclude = [\"models/mod.rs\"]"
        ))
        .unwrap_err();
        assert_eq!(locations(&problems), ["endpoints.models.paths[0]"]);
    }

    const MODELS: &str = "[endpoints.models]\npaths = [\"models/*\"]\n";

    #[test]
    fn machines_check_their_cfg_and_paths() {
        let ok = check(&format!(
            "{HEADER}{MODELS}
            [machines.x86_64]
            cfg = ['target_arch = \"x86_64\"', 'target_feature=\"avx*\"']
            paths = [\"core/src/cpu_backend\"]"
        ));
        assert!(ok.is_ok(), "{ok:?}");
        let problems = check(&format!(
            "{HEADER}{MODELS}
            [machines.arm]
            cfg = ['target_arch = aarch64', 'arch = \"arm\"', 'feature = \"[\"']
            paths = [\"core/src/neon.rs\"]
            [machines.empty]"
        ))
        .unwrap_err();
        assert_eq!(
            locations(&problems),
            [
                "machines.arm.paths[0]",
                "machines.arm.cfg[0]",
                "machines.arm.cfg[1]",
                "machines.arm.cfg[2]",
                "machines.empty",
            ]
        );
        assert!(problems[1].message.contains("is not a cfg predicate"));
        assert!(problems[3].message.contains("invalid value pattern"));
    }

    #[test]
    fn cfg_patterns_match_values_by_glob() {
        let (key, value) = cfg_pattern(" target_feature =\"avx*\" ").unwrap();
        assert_eq!(key, "target_feature");
        assert!(value.is_match("avx512f") && value.is_match("avx"));
        assert!(!value.is_match("sse4.1"));
        // `feature` is its own key, not a suffix of `target_feature`.
        assert_eq!(cfg_pattern("feature = \"cuda\"").unwrap().0, "feature");
    }

    #[test]
    fn matches_within_reaches_files_inside_a_matched_directory() {
        let globs = globs(&["core/src/cpu_backend".to_string()]).unwrap();
        assert!(matches_within(&globs, "core/src/cpu_backend/mod.rs"));
        assert!(matches_within(&globs, "core/src/cpu_backend"));
        assert!(!matches_within(&globs, "core/src/cpu_backend.rs"));
    }
}
