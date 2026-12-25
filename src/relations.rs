//! How open changes relate to one another, each relation with its evidence:
//! one is stacked on the other, they look like the same work, they
//! conflict, they fix the same issue, one consolidates repeated code the
//! other copies, they change the same items, or they bump the same
//! dependency. The report already has all of this; this
//! module arranges it by pair, so that `related` can answer "what open work
//! touches this?" for a branch or a pull request, and a view such as a
//! merge plan can show how several changes relate at once.

use std::collections::{BTreeMap, BTreeSet};

use serde::Serialize;

use crate::order::Lane;
use crate::repeats::Counted;
use crate::report::{ChangeReport, Report};
use crate::severity::Severity;
use crate::workgraph::{Evidence, FileItem};

/// One way a change relates to another, from the first change's side.
/// The variants are in order of strength: the earlier ones say more about
/// what to do.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum Relation {
    /// It contains the other's commits, so the other merges first.
    StackedOn,
    /// The other contains its commits: the other is stacked on it.
    BaseOf,
    /// They look like the same work.
    Duplicates { evidence: Vec<Evidence> },
    /// Each merges cleanly onto the revision, but they conflict with each
    /// other in these files.
    Conflicts { files: Vec<String> },
    /// Both fix these issues.
    FixSameIssues { issues: Vec<u64> },
    /// It replaces copies of these families of repeated code, or adds a
    /// shared version of them, and the other edits or adds copies of them:
    /// once it merges, the other's copies are ones it set out to remove.
    Consolidates { families: Vec<Consolidated> },
    /// The other consolidates these families, whose copies it edits or
    /// adds: [`Relation::Consolidates`] from the other side.
    ConsolidatedBy { families: Vec<Consolidated> },
    /// Both change these items, so merging one may make the other conflict.
    ChangeSameItems { items: Vec<FileItem> },
    /// Both bump this dependency. `manifests` lists the manifests where
    /// both bump it, so both change the same line there. When it is empty,
    /// they bump it in different manifests, and the versions may still need
    /// to agree.
    BumpSameDependency {
        name: String,
        manifests: Vec<String>,
    },
}

impl Relation {
    /// The relation's name, as it appears in JSON.
    pub fn kind(&self) -> &'static str {
        match self {
            Relation::StackedOn => "stacked-on",
            Relation::BaseOf => "base-of",
            Relation::Duplicates { .. } => "duplicates",
            Relation::Conflicts { .. } => "conflicts",
            Relation::FixSameIssues { .. } => "fix-same-issues",
            Relation::Consolidates { .. } => "consolidates",
            Relation::ConsolidatedBy { .. } => "consolidated-by",
            Relation::ChangeSameItems { .. } => "change-same-items",
            Relation::BumpSameDependency { .. } => "bump-same-dependency",
        }
    }

    /// The relation's place in the order of strength: 0 is the strongest.
    fn weight(&self) -> usize {
        match self {
            Relation::StackedOn => 0,
            Relation::BaseOf => 1,
            Relation::Duplicates { .. } => 2,
            Relation::Conflicts { .. } => 3,
            Relation::FixSameIssues { .. } => 4,
            Relation::Consolidates { .. } | Relation::ConsolidatedBy { .. } => 5,
            Relation::ChangeSameItems { .. } => 6,
            Relation::BumpSameDependency { .. } => 7,
        }
    }
}

/// A family of repeated code that one change consolidates and the other
/// copies, with what each does to it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Consolidated {
    /// The family's piece and name, and its number of copies at the
    /// revision.
    pub piece: String,
    pub family: String,
    pub copies: usize,
    /// How many of its copies the consolidating change replaces, and how
    /// many shared versions of it it adds.
    pub replaced: usize,
    pub shared: usize,
    /// Whether the other change edits one of its copies, and how many
    /// copies of it it adds.
    pub edits: bool,
    pub adds: usize,
}

/// The relations among the open changes of a report, by ordered pair.
#[derive(Debug, Default)]
pub struct Relations {
    pairs: BTreeMap<(u64, u64), Vec<Relation>>,
}

impl Relations {
    pub fn new(report: &Report) -> Relations {
        let mut relations = Relations::default();
        for stack in &report.stacks {
            for &base in &stack.bases {
                relations.add(stack.number, base, Relation::StackedOn);
                relations.add(base, stack.number, Relation::BaseOf);
            }
        }
        for duplicate in &report.duplicates {
            relations.both(
                duplicate.pair,
                Relation::Duplicates {
                    evidence: duplicate.evidence.clone(),
                },
            );
        }
        for conflict in &report.conflicts.pairs {
            relations.both(
                conflict.pair,
                Relation::Conflicts {
                    files: conflict.files.clone(),
                },
            );
        }
        // For each issue of the repository, the changes that fix it,
        // whether the issue is open or not.
        let mut fixed: BTreeMap<u64, BTreeSet<u64>> = BTreeMap::new();
        for change in &report.changes {
            for fix in &change.votes.through {
                if fix.issue.repo == report.repository {
                    fixed
                        .entry(fix.issue.number)
                        .or_default()
                        .insert(change.number);
                }
            }
        }
        let mut issues: BTreeMap<(u64, u64), Vec<u64>> = BTreeMap::new();
        for (issue, fixes) in fixed {
            for &a in &fixes {
                for &b in fixes.range(a + 1..) {
                    issues.entry((a, b)).or_default().push(issue);
                }
            }
        }
        for (pair, mut issues) in issues {
            issues.sort_unstable();
            relations.both(pair, Relation::FixSameIssues { issues });
        }
        // Each family's consolidating changes, which replace its copies or
        // add a shared version, with each change that edits or adds copies.
        // A consolidating change edits the copies it cuts, which doesn't
        // make it a copier of the family.
        let mut consolidated: BTreeMap<(u64, u64), Vec<Consolidated>> = BTreeMap::new();
        for piece in &report.repeats.pieces {
            for family in &piece.families {
                let count = |list: &[Counted], number: u64| {
                    list.iter()
                        .find(|c| c.number == number)
                        .map_or(0, |c| c.count)
                };
                let consolidating: BTreeSet<u64> = (family.replacing.iter())
                    .chain(&family.sharing)
                    .map(|c| c.number)
                    .collect();
                let copying: BTreeSet<u64> = (family.changes.iter().copied())
                    .chain(family.adding.iter().map(|c| c.number))
                    .filter(|n| !consolidating.contains(n))
                    .collect();
                for &a in &consolidating {
                    for &b in &copying {
                        consolidated.entry((a, b)).or_default().push(Consolidated {
                            piece: piece.name.clone(),
                            family: family.name().to_string(),
                            copies: family.copies.len(),
                            replaced: count(&family.replacing, a),
                            shared: count(&family.sharing, a),
                            edits: family.changes.contains(&b),
                            adds: count(&family.adding, b),
                        });
                    }
                }
            }
        }
        for ((a, b), families) in consolidated {
            relations.add(
                a,
                b,
                Relation::Consolidates {
                    families: families.clone(),
                },
            );
            relations.add(b, a, Relation::ConsolidatedBy { families });
        }
        for overlap in &report.overlaps {
            relations.both(
                overlap.pair,
                Relation::ChangeSameItems {
                    items: overlap.items.clone(),
                },
            );
        }
        // For each dependency, the changes that bump it, each with every
        // manifest where it does. A change may take the dependency to one
        // version in one manifest and to another elsewhere; all its
        // manifests are combined.
        let mut bumps: BTreeMap<&str, BTreeMap<u64, BTreeSet<&str>>> = BTreeMap::new();
        for change in &report.changes {
            for bump in &change.bumps {
                bumps
                    .entry(bump.name.as_str())
                    .or_default()
                    .entry(change.number)
                    .or_default()
                    .extend(bump.manifests.iter().map(String::as_str));
            }
        }
        for (name, changes) in bumps {
            let changes: Vec<(u64, BTreeSet<&str>)> = changes.into_iter().collect();
            for (i, (a, in_a)) in changes.iter().enumerate() {
                for (b, in_b) in &changes[i + 1..] {
                    let manifests = in_a.intersection(in_b).map(|m| m.to_string()).collect();
                    let relation = Relation::BumpSameDependency {
                        name: name.to_string(),
                        manifests,
                    };
                    relations.both((*a.min(b), *a.max(b)), relation);
                }
            }
        }
        for list in relations.pairs.values_mut() {
            list.sort_by_key(Relation::weight);
        }
        relations
    }

    fn add(&mut self, from: u64, to: u64, relation: Relation) {
        if from != to {
            self.pairs.entry((from, to)).or_default().push(relation);
        }
    }

    fn both(&mut self, (a, b): (u64, u64), relation: Relation) {
        self.add(b, a, relation.clone());
        self.add(a, b, relation);
    }

    /// How `a` relates to `b`, strongest relation first.
    pub fn between(&self, a: u64, b: u64) -> &[Relation] {
        self.pairs.get(&(a, b)).map_or(&[], Vec::as_slice)
    }

    /// The changes that `number` relates to, each with its relations,
    /// ordered by their strongest relation and then by review order.
    pub fn of<'a>(&'a self, number: u64, report: &Report) -> Vec<(u64, &'a [Relation])> {
        let mut related: Vec<(u64, &[Relation])> = self
            .pairs
            .range((number, 0)..=(number, u64::MAX))
            .map(|(&(_, other), relations)| (other, relations.as_slice()))
            .collect();
        let place = |n: u64| {
            report
                .change(n)
                .map_or((Lane::Waiting, usize::MAX), |c| (c.lane, c.rank))
        };
        related.sort_by_key(|&(other, relations)| {
            let weight = relations.first().map_or(usize::MAX, Relation::weight);
            (weight, place(other), other)
        });
        related
    }
}

/// The output of `related` as JSON: for each change asked about, where the
/// report places it and the open changes it relates to.
#[derive(Debug, Serialize)]
pub struct Related<'a> {
    pub repository: &'a str,
    pub rev: &'a str,
    pub commit: &'a str,
    /// The branch asked about, if any; it is reported as change #0.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub branch: Option<&'a Branch>,
    pub changes: Vec<AskedChange<'a>>,
}

/// A branch asked about, as the pull request it would open.
#[derive(Debug, Clone, Serialize)]
pub struct Branch {
    /// The branch or commit as given, or `#N's head` with `--instead-of N`.
    pub name: String,
    pub head: String,
    pub commits: usize,
    /// The open pull request it is checked in place of: one whose head or
    /// branch it is (see [`crate::proposed::propose`]), or the one given
    /// with `--instead-of`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub in_place_of: Option<u64>,
}

/// A change asked about.
#[derive(Debug, Serialize)]
pub struct AskedChange<'a> {
    /// Everything the report has on it: lane and place, risk, size, reach,
    /// and the checks it breaks.
    pub change: &'a ChangeReport,
    /// How many changes are in its lane.
    pub in_lane: usize,
    pub related: Vec<RelatedChange<'a>>,
}

/// An open change that a change asked about relates to.
#[derive(Debug, Serialize)]
pub struct RelatedChange<'a> {
    pub number: u64,
    pub title: &'a str,
    pub url: &'a str,
    pub draft: bool,
    pub lane: Lane,
    /// Its place in its lane's review order, from 1.
    pub rank: usize,
    /// The severity of what it fixes, if it is a fix.
    pub fix: Option<Severity>,
    /// Its own votes plus those of the open issues it fixes.
    pub votes: u64,
    /// Estimated review time, in hours.
    pub hours: f64,
    pub relations: &'a [Relation],
}

impl<'a> Related<'a> {
    /// The output of `related` for `numbers`, from the report and
    /// `relations`. Numbers the report doesn't have are skipped.
    pub fn new(
        report: &'a Report,
        relations: &'a Relations,
        numbers: &[u64],
        branch: Option<&'a Branch>,
    ) -> Related<'a> {
        let changes = numbers
            .iter()
            .filter_map(|&number| report.change(number))
            .map(|change| AskedChange {
                change,
                in_lane: report.lanes.get(&change.lane).map_or(0, Vec::len),
                related: relations
                    .of(change.number, report)
                    .into_iter()
                    .filter_map(|(other, relations)| {
                        let c = report.change(other)?;
                        Some(RelatedChange {
                            number: other,
                            title: &c.title,
                            url: &c.url,
                            draft: c.draft,
                            lane: c.lane,
                            rank: c.rank,
                            fix: c.fix.map(|fix| fix.severity),
                            votes: c.votes.own + c.votes.inherited(),
                            hours: c.size.hours,
                            relations,
                        })
                    })
                    .collect(),
            })
            .collect();
        Related {
            repository: &report.repository,
            rev: &report.rev,
            commit: &report.commit,
            branch,
            changes,
        }
    }
}
