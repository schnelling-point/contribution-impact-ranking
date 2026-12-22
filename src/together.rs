//! Merge plans: from a lane's first few changes, a topic's, or chosen ones,
//! the most valuable set that merges together, the order to merge it in,
//! why each of the others is left out, and the open changes that would then
//! need a rebase.
//!
//! The set is chosen from what the report knows of each pair. Two changes
//! that conflict, or that look like the same work, are never both in it,
//! and a change stacked on others is in it only together with them. Of the
//! sets that follow those rules, it is the one with the highest total
//! score, the same score that orders each lane by value per hour of
//! review. Then the set is merged onto the revision with `git merge-tree`,
//! change by change in order, because changes that merge cleanly in pairs
//! can still conflict once they are all merged. A change that conflicts is
//! left out, along with the changes stacked on it, and the set is chosen
//! again without them. The changes that then need a rebase are the open
//! changes outside the plan's scope that conflict with one in the set; each
//! change considered and left out already has its reason.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use anyhow::Result;
use serde::Serialize;

use crate::local::parallel;
use crate::order::Lane;
use crate::relations::{Relation, Relations};
use crate::repo::{Merges, WorkClone};
use crate::report::Report;

/// How many of a lane's or topic's first changes a plan considers by
/// default: about one sitting's worth.
pub const FIRST: usize = 12;

/// The search stops after this many steps and keeps the best set found by
/// then. The first set it finds is the greedy one (highest score first).
const STEPS: usize = 200_000;

/// Changes to merge together, and the rest of those considered.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Plan {
    /// The name of what it considers, such as `fast lane`,
    /// `topic quantization` or `chosen`.
    pub scope: String,
    /// The changes considered, in review order (chosen ones as given).
    pub considered: Vec<u64>,
    /// The changes to merge, in the order to merge them: each after the
    /// changes it is stacked on, and otherwise in review order.
    pub merge: Vec<u64>,
    /// The changes considered but left out, each with the reason, in the
    /// order considered.
    pub left_out: Vec<LeftOut>,
    /// The open changes outside the scope that conflict with a change in
    /// `merge`, and so will need a rebase once it merges, in review order.
    pub rebase: Vec<Rebase>,
    /// How the changes considered relate, pair by pair.
    pub edges: Vec<Edge>,
    /// Whether the set was merged with git, change by change. If not, the
    /// set rests only on what the report knows of each pair.
    pub merged: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct LeftOut {
    pub number: u64,
    pub why: LeftOutReason,
}

/// Why a change that was considered is left out.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum LeftOutReason {
    /// A draft isn't ready to merge.
    Draft,
    /// It isn't ready for review, for these reasons (from the target's
    /// `[lanes.waiting]`), so it isn't ready to merge.
    Waiting { reasons: Vec<String> },
    /// It merges into this branch, not the revision's branch.
    OtherBranch { branch: String },
    /// It doesn't merge cleanly onto the revision.
    ConflictsWithRev,
    /// It looks like the same work as a change in the set.
    SameWork { with: u64 },
    /// It conflicts with a change in the set, in these files.
    Conflicts { with: u64, files: Vec<String> },
    /// It is stacked, directly or indirectly, on `base`, which isn't in the
    /// set: it was left out, or wasn't considered.
    StackedOn { base: u64 },
    /// It merges cleanly with each change in the set on its own, but not
    /// onto all the changes before it merged in order; the conflicts are in
    /// these files.
    Together { files: Vec<String> },
    /// Its head isn't in the work clone, so it couldn't be merged.
    Unread,
}

impl LeftOutReason {
    /// The reason in words, with each change formatted by `link` and each
    /// file or branch by `name`, naming at most three files.
    pub fn describe(&self, link: &dyn Fn(u64) -> String, name: &dyn Fn(&str) -> String) -> String {
        match self {
            LeftOutReason::Draft => "a draft".to_string(),
            LeftOutReason::Waiting { reasons } => format!("waiting ({})", reasons.join(", ")),
            LeftOutReason::OtherBranch { branch } => {
                format!("merges into {}, not the revision's branch", name(branch))
            }
            LeftOutReason::ConflictsWithRev => {
                "conflicts with the revision, so needs a rebase first".to_string()
            }
            LeftOutReason::SameWork { with } => format!("the same work as {}", link(*with)),
            LeftOutReason::Conflicts { with, files } => {
                format!("conflicts with {} in {}", link(*with), some(files, name))
            }
            LeftOutReason::StackedOn { base } => {
                format!("stacked on {}, which isn't merged", link(*base))
            }
            LeftOutReason::Together { files } => format!(
                "merges cleanly with each one before it, but not with all of them merged \
                 together, in {}",
                some(files, name)
            ),
            LeftOutReason::Unread => "its head hasn't been fetched".to_string(),
        }
    }
}

/// Up to three of `files`, each formatted by `file`, and how many more
/// there are.
pub fn some(files: &[String], file: &dyn Fn(&str) -> String) -> String {
    let named: Vec<String> = files.iter().take(3).map(|f| file(f)).collect();
    match files.len() {
        0 => "files git didn't name".to_string(),
        n if n > 3 => format!("{} and {} more", named.join(", "), n - 3),
        _ => named.join(", "),
    }
}

/// An open change that needs a rebase once the set is merged.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Rebase {
    pub number: u64,
    /// The changes in the set that it conflicts with, each with the files
    /// they conflict in.
    pub with: Vec<ConflictingChange>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ConflictingChange {
    pub number: u64,
    pub files: Vec<String>,
}

/// A relation between two considered changes: `conflicts`, `duplicates`,
/// `change-same-items`, or `stacked-on` (from `from` to its base `to`).
/// Other kinds of relation aren't included. For the kinds that go both
/// ways, `from` is the lower number.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub struct Edge {
    pub from: u64,
    pub to: u64,
    pub kind: &'static str,
}

/// What a plan considers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Scope {
    /// A lane's first `n` changes, in its order.
    Lane(Lane, usize),
    /// A topic's first `n` changes in review order, drafts last, and none
    /// from the waiting lane, as in a review lane's plan. A change with a
    /// subtopic also has its parent topic.
    Topic(String, usize),
    /// These changes, with repeats removed.
    Chosen(Vec<u64>),
}

impl Scope {
    /// Its name, as a plan's `scope` gives it.
    pub fn name(&self) -> String {
        match self {
            Scope::Lane(lane, _) => format!("{} lane", lane.name()),
            Scope::Topic(topic, _) => format!("topic {topic}"),
            Scope::Chosen(_) => "chosen".to_string(),
        }
    }

    /// The changes it considers, in order.
    pub fn changes(&self, report: &Report) -> Vec<u64> {
        match self {
            Scope::Lane(lane, n) => report.lanes.get(lane).map_or_else(Vec::new, |numbers| {
                numbers.iter().take(*n).copied().collect()
            }),
            Scope::Topic(topic, n) => {
                let mut of: Vec<_> = report
                    .changes
                    .iter()
                    .filter(|c| c.has_topic(topic) && c.lane != Lane::Waiting)
                    .collect();
                of.sort_by_key(|c| (c.draft, c.lane, c.rank, c.number));
                of.iter().take(*n).map(|c| c.number).collect()
            }
            Scope::Chosen(numbers) => {
                let mut seen = BTreeSet::new();
                numbers
                    .iter()
                    .copied()
                    .filter(|n| seen.insert(*n))
                    .collect()
            }
        }
    }
}

/// The plans shown on the report's page: one for each lane's first
/// [`FIRST`] changes, and one for each topic with at least two changes to
/// consider. Each is merged with git onto `rev`, from the changes' `heads`.
pub fn plans(
    report: &Report,
    merges: &Merges,
    rev: &str,
    heads: &HashMap<u64, String>,
) -> Result<Vec<Plan>> {
    let relations = Relations::new(report);
    let lanes = lanes(report, FIRST);
    let topics = report
        .topics
        .iter()
        .map(|t| Scope::Topic(t.name.clone(), FIRST))
        .filter(|scope| scope.changes(report).len() >= 2);
    // Each plan's merges spend most of their time waiting on git, so plans
    // are made several at a time.
    let scopes: Vec<Scope> = lanes.into_iter().chain(topics).collect();
    parallel(&scopes, |scope| {
        let mut plan = plan(report, &relations, scope);
        plan.merge_with(report, &relations, merges, rev, heads)?;
        Ok(plan)
    })
}

/// The order in which a branch made from a plan merges `merge`, the plan's
/// set: each change after the ones it is stacked on, and otherwise by
/// number rather than by place in review order, so that the same set makes
/// the same branch even as places change.
pub fn branch_order(report: &Report, merge: &[u64]) -> Vec<u64> {
    let direct: HashMap<u64, &[u64]> = report
        .stacks
        .iter()
        .map(|s| (s.number, s.bases.as_slice()))
        .collect();
    order(merge.to_vec(), |n| n, &direct)
}

/// The topics a scope may name: those with an open pull request. The
/// report's topics also count the ones with only issues, whose plan would
/// be empty.
pub fn topics_with_changes(report: &Report) -> Vec<&str> {
    report
        .topics
        .iter()
        .filter(|t| t.changes > 0)
        .map(|t| t.name.as_str())
        .collect()
}

/// A scope of the first `first` changes for each review lane that has
/// any.
pub fn lanes(report: &Report, first: usize) -> Vec<Scope> {
    Lane::REVIEW
        .into_iter()
        .filter(|lane| report.lanes.get(lane).is_some_and(|l| !l.is_empty()))
        .map(|lane| Scope::Lane(lane, first))
        .collect()
}

/// Adds [`plans`] to the report, using the work clone's merges. If the
/// plans can't be made, for example because git is older than 2.38, the
/// report gets a warning and is otherwise complete without them.
pub fn put_in(report: &mut Report, work: &WorkClone, heads: &HashMap<u64, String>) {
    let made = work
        .merges()
        .and_then(|merges| plans(report, &merges, &report.commit, heads));
    match made {
        Ok(plans) => report.together = plans,
        Err(error) => report.warnings.push(format!(
            "could not plan which pull requests to merge together: {error:#}"
        )),
    }
}

/// Adds the built sets from `report --built` to the report, each to be
/// shown with its plan. A set whose plan isn't in the report gets a
/// warning.
pub fn put_built(report: &mut Report, built: Vec<crate::fork::BuiltPlan>) {
    for picked in &built {
        if !report
            .together
            .iter()
            .any(|plan| plan.scope == picked.scope)
        {
            report.warnings.push(format!(
                "the branch {} was built from the plan \"{}\", which is not in this report, so \
                 its build results are not shown",
                picked.branch, picked.scope
            ));
        }
    }
    report.built = built;
}

/// The plan for `scope`, chosen from what the report knows of each pair
/// and not yet merged with git (see [`Plan::merge_with`]).
pub fn plan(report: &Report, relations: &Relations, scope: &Scope) -> Plan {
    choose(
        report,
        relations,
        scope.name(),
        scope.changes(report),
        &BTreeMap::new(),
    )
}

/// The plan for `scope` from the changes `considered`, leaving out those
/// in `out` for the reasons given there.
fn choose(
    report: &Report,
    relations: &Relations,
    scope: String,
    considered: Vec<u64>,
    out: &BTreeMap<u64, LeftOutReason>,
) -> Plan {
    let mut left_out: BTreeMap<u64, LeftOutReason> = BTreeMap::new();
    // The changes that can be merged at all.
    let mut candidates: Vec<u64> = Vec::new();
    for &n in &considered {
        let Some(change) = report.change(n) else {
            continue;
        };
        if let Some(why) = out.get(&n) {
            left_out.insert(n, why.clone());
        } else if change.draft {
            left_out.insert(n, LeftOutReason::Draft);
        } else if !change.waiting.is_empty() {
            left_out.insert(
                n,
                LeftOutReason::Waiting {
                    reasons: change.waiting.clone(),
                },
            );
        } else if let Some(branch) = &change.branch {
            left_out.insert(
                n,
                LeftOutReason::OtherBranch {
                    branch: branch.clone(),
                },
            );
        } else if change.conflicts_with_rev {
            left_out.insert(n, LeftOutReason::ConflictsWithRev);
        } else {
            candidates.push(n);
        }
    }
    // For each candidate, every base it can't be merged without, direct or
    // indirect. A candidate with a base that isn't a candidate itself can't
    // be merged.
    let direct: HashMap<u64, &[u64]> = report
        .stacks
        .iter()
        .map(|s| (s.number, s.bases.as_slice()))
        .collect();
    let mut needs: HashMap<u64, BTreeSet<u64>> = HashMap::new();
    for &n in &candidates {
        let mut all = BTreeSet::new();
        let mut todo: Vec<u64> = direct.get(&n).map_or_else(Vec::new, |b| b.to_vec());
        while let Some(base) = todo.pop() {
            if all.insert(base) {
                todo.extend(direct.get(&base).map_or(&[][..], |b| *b));
            }
        }
        match all.iter().find(|base| !candidates.contains(base)) {
            Some(&base) => {
                left_out.insert(n, LeftOutReason::StackedOn { base });
            }
            None => {
                needs.insert(n, all);
            }
        }
    }
    candidates.retain(|n| needs.contains_key(n));
    let score = |n: u64| report.change(n).map_or(0.0, |c| c.score);
    let at: HashMap<u64, usize> = candidates
        .iter()
        .enumerate()
        .map(|(i, &n)| (n, i))
        .collect();
    let exclusive = |a: u64, b: u64| {
        relations
            .between(a, b)
            .iter()
            .any(|r| matches!(r, Relation::Conflicts { .. } | Relation::Duplicates { .. }))
    };
    let mut apart = BTreeSet::new();
    for (i, &a) in candidates.iter().enumerate() {
        for (j, &b) in candidates.iter().enumerate().skip(i + 1) {
            if exclusive(a, b) {
                apart.insert((i, j));
            }
        }
    }
    let with: Vec<Vec<usize>> = candidates
        .iter()
        .map(|n| {
            let mut all: Vec<usize> = needs[n].iter().map(|b| at[b]).collect();
            all.push(at[n]);
            all
        })
        .collect();
    let scores: Vec<f64> = candidates.iter().map(|&n| score(n)).collect();
    let chosen = best(&scores, &apart, &with);
    let place = |n: u64| {
        report
            .change(n)
            .map_or((Lane::Waiting, usize::MAX, n), |c| (c.lane, c.rank, n))
    };
    let merge = order(
        chosen.iter().map(|&i| candidates[i]).collect(),
        place,
        &direct,
    );
    // Why each other candidate is left out: it is the same work as a change
    // in the set, it conflicts with one, or it needs a base that is left
    // out. The set has no room for another candidate, so one of these holds.
    for &n in &candidates {
        if merge.contains(&n) {
            continue;
        }
        let why = merge
            .iter()
            .find(|&&m| {
                relations
                    .between(n, m)
                    .iter()
                    .any(|r| matches!(r, Relation::Duplicates { .. }))
            })
            .map(|&m| LeftOutReason::SameWork { with: m })
            .or_else(|| {
                merge.iter().find_map(|&m| {
                    relations.between(n, m).iter().find_map(|r| match r {
                        Relation::Conflicts { files } => Some(LeftOutReason::Conflicts {
                            with: m,
                            files: files.clone(),
                        }),
                        _ => None,
                    })
                })
            })
            .or_else(|| {
                needs[&n]
                    .iter()
                    .find(|base| !merge.contains(base))
                    .map(|&base| LeftOutReason::StackedOn { base })
            })
            .expect("the set chosen is maximal");
        left_out.insert(n, why);
    }
    let mut plan = Plan {
        scope,
        left_out: considered
            .iter()
            .filter_map(|n| left_out.remove(n).map(|why| LeftOut { number: *n, why }))
            .collect(),
        edges: edges(relations, &considered),
        considered,
        merge,
        rebase: Vec::new(),
        merged: false,
    };
    plan.rebase = rebase(report, relations, &plan);
    plan
}

/// The set of candidates, by index, with the highest total of `scores` and
/// no pair in `apart`, where taking a candidate means taking all of its
/// `with` (itself and the bases it needs). Of equally valuable sets, it is
/// the one found first.
fn best(scores: &[f64], apart: &BTreeSet<(usize, usize)>, with: &[Vec<usize>]) -> Vec<usize> {
    // Search the highest scores first, and of equal scores the earlier
    // candidate first, so the first set found is the greedy one, and a
    // search cut short keeps at least that.
    let mut by: Vec<usize> = (0..scores.len()).collect();
    by.sort_by(|&a, &b| scores[b].total_cmp(&scores[a]).then(a.cmp(&b)));
    let mut at = vec![0; by.len()];
    for (k, &i) in by.iter().enumerate() {
        at[i] = k;
    }
    let sorted: Vec<f64> = by.iter().map(|&i| scores[i]).collect();
    let apart: BTreeSet<(usize, usize)> = apart
        .iter()
        .map(|&(a, b)| (at[a].min(at[b]), at[a].max(at[b])))
        .collect();
    let with: Vec<Vec<usize>> = by
        .iter()
        .map(|&i| with[i].iter().map(|&j| at[j]).collect())
        .collect();
    let mut chosen: Vec<usize> = search(&sorted, &apart, &with)
        .into_iter()
        .map(|k| by[k])
        .collect();
    chosen.sort_unstable();
    chosen
}

/// [`best`] for candidates already sorted into the order to search them.
/// It is a branch and bound search that tries taking each candidate before
/// leaving it out. After [`STEPS`] steps it stops with the best set found so
/// far. Either way, the set is then filled out with any candidates that
/// still fit.
fn search(scores: &[f64], apart: &BTreeSet<(usize, usize)>, with: &[Vec<usize>]) -> Vec<usize> {
    struct Search<'a> {
        scores: &'a [f64],
        with: &'a [Vec<usize>],
        /// For each candidate, the candidates it can't be taken with.
        apart: Vec<Vec<usize>>,
        /// For each candidate, whether the candidates it requires (itself
        /// and its bases) include a pair that can't both be taken.
        self_conflicting: Vec<bool>,
        chosen: Vec<bool>,
        out: Vec<bool>,
        /// For each candidate, how many chosen candidates it can't be taken
        /// with.
        blocked: Vec<usize>,
        best: (f64, Vec<bool>),
        steps: usize,
    }
    impl Search<'_> {
        /// Whether `i` can be taken: none of the candidates it requires has
        /// been ruled out or can't be taken with one already chosen, and no
        /// two of them exclude each other.
        fn fits(&self, i: usize) -> bool {
            !self.self_conflicting[i]
                && self.with[i]
                    .iter()
                    .all(|&j| !self.out[j] && self.blocked[j] == 0)
        }
        fn set(&mut self, j: usize, chosen: bool) {
            self.chosen[j] = chosen;
            for k in 0..self.apart[j].len() {
                let k = self.apart[j][k];
                match chosen {
                    true => self.blocked[k] += 1,
                    false => self.blocked[k] -= 1,
                }
            }
        }
        fn take(&mut self, i: usize) -> Vec<usize> {
            let added: Vec<usize> = self.with[i]
                .iter()
                .copied()
                .filter(|&j| !self.chosen[j])
                .collect();
            for &j in &added {
                self.set(j, true);
            }
            added
        }
        fn explore(&mut self, i: usize, value: f64) {
            self.steps += 1;
            if self.steps > STEPS {
                return;
            }
            // The candidates left can add at most the scores of those that
            // still fit.
            let bound: f64 = value
                + (i..self.scores.len())
                    .filter(|&j| !self.chosen[j] && !self.out[j] && self.fits(j))
                    .map(|j| self.scores[j])
                    .sum::<f64>();
            if bound <= self.best.0 {
                return;
            }
            // A set that gets past the bound is worth more than the best so
            // far, so a set worth only as much as an earlier one isn't kept.
            if i == self.scores.len() {
                self.best = (value, self.chosen.clone());
                return;
            }
            if self.chosen[i] || self.out[i] {
                return self.explore(i + 1, value);
            }
            if self.fits(i) {
                let added = self.take(i);
                let gain: f64 = added.iter().map(|&j| self.scores[j]).sum();
                self.explore(i + 1, value + gain);
                for &j in &added {
                    self.set(j, false);
                }
            }
            self.out[i] = true;
            self.explore(i + 1, value);
            self.out[i] = false;
        }
    }
    let n = scores.len();
    let mut neighbors = vec![Vec::new(); n];
    for &(a, b) in apart {
        neighbors[a].push(b);
        neighbors[b].push(a);
    }
    let self_conflicting = with
        .iter()
        .map(|all| {
            all.iter()
                .any(|&a| all.iter().any(|&b| apart.contains(&(a.min(b), a.max(b)))))
        })
        .collect();
    let mut search = Search {
        scores,
        with,
        apart: neighbors,
        self_conflicting,
        chosen: vec![false; n],
        out: vec![false; n],
        blocked: vec![0; n],
        best: (0.0, vec![false; n]),
        steps: 0,
    };
    search.explore(0, 0.0);
    // The best set may still have room for more candidates: the search
    // keeps a set only if it is worth more than the best so far, so it never
    // adds candidates worth nothing, and a search cut short may have stopped
    // early. Add every candidate that still fits.
    let best = search.best.1.clone();
    for (i, chosen) in best.into_iter().enumerate() {
        if chosen && !search.chosen[i] {
            search.set(i, true);
        }
    }
    for i in 0..n {
        if !search.chosen[i] && search.fits(i) {
            search.take(i);
        }
    }
    (0..n).filter(|&i| search.chosen[i]).collect()
}

/// `chosen` in the order to merge them: each change after the ones it is
/// stacked on (`direct` gives each change's direct bases), and otherwise
/// by `place`, such as its place in review order.
fn order<P: Ord>(
    mut chosen: Vec<u64>,
    place: impl Fn(u64) -> P,
    direct: &HashMap<u64, &[u64]>,
) -> Vec<u64> {
    chosen.sort_by_key(|&n| place(n));
    let mut merge: Vec<u64> = Vec::new();
    while !chosen.is_empty() {
        // Take the first change with no base still waiting to be merged.
        let next = chosen
            .iter()
            .position(|n| {
                direct
                    .get(n)
                    .is_none_or(|bases| bases.iter().all(|b| !chosen.contains(b)))
            })
            .unwrap_or(0);
        merge.push(chosen.remove(next));
    }
    merge
}

/// The open changes outside the plan's scope that conflict with a change in
/// the set.
fn rebase(report: &Report, relations: &Relations, plan: &Plan) -> Vec<Rebase> {
    report
        .lanes
        .values()
        .flatten()
        .filter(|n| !plan.considered.contains(n))
        .filter_map(|&number| {
            let with: Vec<ConflictingChange> = plan
                .merge
                .iter()
                .filter_map(|&m| {
                    relations.between(number, m).iter().find_map(|r| match r {
                        Relation::Conflicts { files } => Some(ConflictingChange {
                            number: m,
                            files: files.clone(),
                        }),
                        _ => None,
                    })
                })
                .collect();
            (!with.is_empty()).then_some(Rebase { number, with })
        })
        .collect()
}

/// How the changes `considered` relate, pair by pair.
fn edges(relations: &Relations, considered: &[u64]) -> Vec<Edge> {
    let mut edges = BTreeSet::new();
    for &a in considered {
        for &b in considered {
            for relation in relations.between(a, b) {
                let edge = |kind| Edge {
                    from: a.min(b),
                    to: a.max(b),
                    kind,
                };
                match relation {
                    Relation::StackedOn => {
                        edges.insert(Edge {
                            from: a,
                            to: b,
                            kind: "stacked-on",
                        });
                    }
                    Relation::Conflicts { .. } => {
                        edges.insert(edge("conflicts"));
                    }
                    Relation::Duplicates { .. } => {
                        edges.insert(edge("duplicates"));
                    }
                    Relation::ChangeSameItems { .. } => {
                        edges.insert(edge("change-same-items"));
                    }
                    _ => {}
                }
            }
        }
    }
    edges.into_iter().collect()
}

impl Plan {
    /// Merges the set onto the commit `rev`, change by change in order,
    /// from each change's head in `heads`. A change that conflicts with
    /// those merged before it, or whose head isn't known, is left out, along
    /// with the changes in the set stacked on it. Then the set is chosen
    /// again without them, since a change they kept out may now fit, and
    /// merged again, until it merges cleanly.
    pub fn merge_with(
        &mut self,
        report: &Report,
        relations: &Relations,
        merges: &Merges,
        rev: &str,
        heads: &HashMap<u64, String>,
    ) -> Result<()> {
        let bases: HashMap<u64, &[u64]> = report
            .stacks
            .iter()
            .map(|s| (s.number, s.bases.as_slice()))
            .collect();
        // Each round leaves out at least one more change, so the loop ends.
        let mut out: BTreeMap<u64, LeftOutReason> = BTreeMap::new();
        loop {
            let (_, dropped) = merge_in_order(&self.merge, &bases, merges, rev, heads)?;
            if dropped.is_empty() {
                break;
            }
            out.extend(dropped.into_iter().map(|l| (l.number, l.why)));
            *self = choose(
                report,
                relations,
                std::mem::take(&mut self.scope),
                std::mem::take(&mut self.considered),
                &out,
            );
        }
        self.merged = true;
        Ok(())
    }
}

/// Merges the changes in `order` onto `rev` one at a time, from their
/// `heads`, and returns those that merged, in order, and those left out,
/// each with the reason. A change stacked on one that was left out
/// (`bases` gives each change's direct bases) is left out too.
fn merge_in_order(
    order: &[u64],
    bases: &HashMap<u64, &[u64]>,
    merges: &Merges,
    rev: &str,
    heads: &HashMap<u64, String>,
) -> Result<(Vec<u64>, Vec<LeftOut>)> {
    let mut at = rev.to_string();
    let mut kept: Vec<u64> = Vec::new();
    let mut dropped: Vec<LeftOut> = Vec::new();
    for &n in order {
        let left = |base: &&u64| dropped.iter().any(|d| d.number == **base);
        if let Some(&base) = bases.get(&n).and_then(|b| b.iter().find(left)) {
            dropped.push(LeftOut {
                number: n,
                why: LeftOutReason::StackedOn { base },
            });
            continue;
        }
        let Some(head) = heads.get(&n) else {
            dropped.push(LeftOut {
                number: n,
                why: LeftOutReason::Unread,
            });
            continue;
        };
        match merges.into(&at, head)? {
            Some(merged) => {
                at = merged;
                kept.push(n);
            }
            None => {
                let files = merges.conflicts(&at, head)?.unwrap_or_default();
                dropped.push(LeftOut {
                    number: n,
                    why: LeftOutReason::Together { files },
                });
            }
        }
    }
    Ok((kept, dropped))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::repo::WorkClone;
    use crate::repo::testing::{commit, git, write};

    #[test]
    fn a_set_is_merged_change_by_change_and_what_conflicts_is_left_out() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("source");
        std::fs::create_dir_all(&root).unwrap();
        let lines = |edit: &[(usize, &str)]| -> String {
            (1..=12)
                .map(|n| {
                    let line = edit.iter().find(|(at, _)| *at == n).map_or("", |e| e.1);
                    format!("line {n}{line}\n")
                })
                .collect()
        };
        git(&root, &["init", "-q", "-b", "main"]);
        write(&root, "a.txt", &lines(&[]));
        let main = commit(&root, "base");
        let change = |name: &str, from: &str, edit: &[(usize, &str)]| {
            git(&root, &["checkout", "-q", "-B", name, from]);
            write(&root, "a.txt", &lines(edit));
            commit(&root, name)
        };
        // #1 and #2 each edit line 2 differently; #3 is stacked on #2; #4
        // edits line 10; #5's head isn't known.
        let one = change("one", &main, &[(2, " one")]);
        let two = change("two", &main, &[(2, " two")]);
        let three = change("three", &two, &[(2, " two"), (6, " three")]);
        let four = change("four", &main, &[(10, " four")]);
        // #6 is stacked on #7 (the branch `five`), and edits the line after
        // #7's.
        let five = change("five", &main, &[(7, " five")]);
        let six = change("six", &five, &[(7, " five"), (8, " six")]);
        git(&root, &["checkout", "-q", "main"]);
        let work = WorkClone::open(&dir.path().join("work.git"), &root).unwrap();
        let merges = work.merges().unwrap();
        let heads: HashMap<u64, String> = [
            (1, one),
            (2, two),
            (3, three),
            (4, four),
            (6, six),
            (7, five),
        ]
        .into();
        let stacked: &[u64] = &[2];
        let on_seven: &[u64] = &[7];
        let bases: HashMap<u64, &[u64]> = [(3, stacked), (6, on_seven)].into();
        let (kept, dropped) =
            merge_in_order(&[1, 2, 3, 4, 5], &bases, &merges, &main, &heads).unwrap();
        assert_eq!(kept, [1, 4]);
        let dropped: Vec<(u64, LeftOutReason)> =
            dropped.into_iter().map(|l| (l.number, l.why)).collect();
        assert_eq!(
            dropped,
            [
                (
                    2,
                    LeftOutReason::Together {
                        files: vec!["a.txt".into()]
                    }
                ),
                (3, LeftOutReason::StackedOn { base: 2 }),
                (5, LeftOutReason::Unread),
            ]
        );
        // In another order, #2 and the change stacked on it merge, and #1
        // is left out.
        let (kept, dropped) =
            merge_in_order(&[2, 3, 4, 1], &bases, &merges, &main, &heads).unwrap();
        assert_eq!(kept, [2, 3, 4]);
        assert_eq!(dropped.len(), 1);
        assert_eq!(dropped[0].number, 1);
        // A change stacked on one merged before it merges cleanly onto it,
        // even though it edits the next line.
        let (kept, dropped) = merge_in_order(&[7, 6, 1], &bases, &merges, &main, &heads).unwrap();
        assert!(dropped.is_empty(), "{dropped:?}");
        assert_eq!(kept, [7, 6, 1]);
    }

    fn apart(pairs: &[(usize, usize)]) -> BTreeSet<(usize, usize)> {
        pairs.iter().copied().collect()
    }

    fn alone(n: usize) -> Vec<Vec<usize>> {
        (0..n).map(|i| vec![i]).collect()
    }

    #[test]
    fn a_change_is_merged_after_the_changes_it_is_stacked_on() {
        // #1 is first in review order, but is stacked on #3, which is
        // stacked on #2; #5 is stacked on #6, which isn't chosen.
        let on_three: &[u64] = &[3];
        let on_two: &[u64] = &[2];
        let on_six: &[u64] = &[6];
        let direct: HashMap<u64, &[u64]> = [(1, on_three), (3, on_two), (5, on_six)].into();
        assert_eq!(order(vec![4, 3, 2, 1, 5], |n| n, &direct), [2, 3, 1, 4, 5]);
    }

    #[test]
    fn the_most_valuable_set_beats_the_greedy_one() {
        // #0 conflicts with each of three others, each worth less than #0
        // but worth more together.
        let scores = [10.0, 4.0, 4.0, 4.0];
        let chosen = best(&scores, &apart(&[(0, 1), (0, 2), (0, 3)]), &alone(4));
        assert_eq!(chosen, [1, 2, 3]);
        // When #0 alone is worth more than the three, it is the set.
        let scores = [13.0, 4.0, 4.0, 4.0];
        let chosen = best(&scores, &apart(&[(0, 1), (0, 2), (0, 3)]), &alone(4));
        assert_eq!(chosen, [0]);
    }

    #[test]
    fn a_stacked_change_comes_with_its_bases_or_not_at_all() {
        // #1 is stacked on #2, which conflicts with #0.
        let with = vec![vec![0], vec![2, 1], vec![2]];
        let chosen = best(&[5.0, 4.0, 2.0], &apart(&[(0, 2)]), &with);
        assert_eq!(chosen, [1, 2]);
        let chosen = best(&[7.0, 4.0, 2.0], &apart(&[(0, 2)]), &with);
        assert_eq!(chosen, [0]);
        // A change that conflicts with its own base can't be taken.
        let chosen = best(&[1.0, 4.0, 2.0], &apart(&[(1, 2)]), &with);
        assert_eq!(chosen, [0, 2]);
    }

    #[test]
    fn why_a_change_is_left_out_is_said_with_its_links() {
        let link = |n: u64| format!("[{n}]");
        let file = |f: &str| format!("`{f}`");
        let files = |n: usize| (1..=n).map(|i| format!("f{i}")).collect::<Vec<_>>();
        let described: Vec<String> = [
            LeftOutReason::Draft,
            LeftOutReason::Waiting {
                reasons: vec!["awaiting-author".into(), "WIP".into()],
            },
            LeftOutReason::ConflictsWithRev,
            LeftOutReason::SameWork { with: 2 },
            LeftOutReason::Conflicts {
                with: 3,
                files: files(3),
            },
            LeftOutReason::StackedOn { base: 4 },
            LeftOutReason::Together { files: files(5) },
            LeftOutReason::Together { files: Vec::new() },
            LeftOutReason::Unread,
        ]
        .iter()
        .map(|why| why.describe(&link, &file))
        .collect();
        assert_eq!(
            described,
            [
                "a draft",
                "waiting (awaiting-author, WIP)",
                "conflicts with the revision, so needs a rebase first",
                "the same work as [2]",
                "conflicts with [3] in `f1`, `f2`, `f3`",
                "stacked on [4], which isn't merged",
                "merges cleanly with each one before it, but not with all of them merged \
                 together, in `f1`, `f2`, `f3` and 2 more",
                "merges cleanly with each one before it, but not with all of them merged \
                 together, in files git didn't name",
                "its head hasn't been fetched",
            ]
        );
    }

    #[test]
    fn of_equally_valuable_sets_the_first_found_is_kept() {
        // #0 alone is worth as much as #1 and #2 together. It is kept: it is
        // found first, since the search tries the highest score first, and
        // it is fewer to merge.
        let chosen = best(&[2.0, 1.0, 1.0], &apart(&[(0, 1), (0, 2)]), &alone(3));
        assert_eq!(chosen, [0]);
        // Of two equally valuable changes that conflict, the earlier one is
        // kept.
        assert_eq!(best(&[1.0, 1.0], &apart(&[(0, 1)]), &alone(2)), [0]);
        assert_eq!(best(&[1.0, 2.0, 1.0], &apart(&[(0, 2)]), &alone(3)), [0, 1]);
    }

    #[test]
    fn changes_worth_nothing_are_still_merged_when_they_fit() {
        let chosen = best(&[0.0, 0.0, 2.0], &apart(&[(0, 2)]), &alone(3));
        assert_eq!(chosen, [1, 2]);
        let chosen = best(&[0.0, 0.0], &apart(&[]), &alone(2));
        assert_eq!(chosen, [0, 1]);
    }

    #[test]
    fn a_set_with_no_pair_held_apart_takes_every_change() {
        let chosen = best(&[3.0, 2.0, 1.0], &apart(&[]), &alone(3));
        assert_eq!(chosen, [0, 1, 2]);
        assert!(best(&[], &apart(&[]), &[]).is_empty());
    }

    #[test]
    fn cut_short_the_search_keeps_a_full_set() {
        // A ring of 60 candidates, each conflicting with the next. The
        // search passes the step limit, but its set still has no
        // conflicting pair and no room for another candidate.
        let n = 60;
        let ring: Vec<(usize, usize)> = (0..n)
            .map(|i| (i.min((i + 1) % n), i.max((i + 1) % n)))
            .collect();
        let apart = apart(&ring);
        let scores: Vec<f64> = (0..n).map(|i| 1.0 + (i % 7) as f64).collect();
        let chosen = best(&scores, &apart, &alone(n));
        // It is worth at least as much as the greedy set (highest score
        // first).
        let mut greedy: Vec<usize> = Vec::new();
        let mut by_score: Vec<usize> = (0..n).collect();
        by_score.sort_by(|&a, &b| scores[b].total_cmp(&scores[a]).then(a.cmp(&b)));
        for i in by_score {
            if greedy
                .iter()
                .all(|&g| !apart.contains(&(i.min(g), i.max(g))))
            {
                greedy.push(i);
            }
        }
        let worth = |set: &[usize]| set.iter().map(|&i| scores[i]).sum::<f64>();
        assert!(
            worth(&chosen) >= worth(&greedy),
            "{} < {}",
            worth(&chosen),
            worth(&greedy)
        );
        for (i, &a) in chosen.iter().enumerate() {
            for &b in &chosen[i + 1..] {
                assert!(!apart.contains(&(a, b)), "{a} and {b}");
            }
        }
        for i in 0..n {
            if !chosen.contains(&i) {
                assert!(
                    chosen
                        .iter()
                        .any(|&c| apart.contains(&(i.min(c), i.max(c)))),
                    "room for {i}"
                );
            }
        }
    }
}
