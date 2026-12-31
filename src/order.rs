//! Review order: the lane each change goes to, and the order to review a
//! lane's changes in.
//!
//! The lane follows the risk tier, as bors rollups and nixpkgs `staging`
//! split work: high risk goes to the careful lane, low risk to the fast
//! lane, which is reviewed in batches, and the rest to the standard lane.
//! A change with a type the config marks unbatched (a performance change,
//! which needs measurements of its own) never goes to the fast lane. A
//! change that isn't ready for review by the target's `[lanes.waiting]`
//! rules (a draft, say, or one waiting on its author or on another change)
//! goes to the waiting lane whatever its risk, so the other three lanes
//! contain only what can be reviewed now.
//!
//! Within a lane, changes are ordered by a score, the product of weighted
//! factors (see [`score`]): the votes a change has and inherits, the other
//! open changes it conflicts with, and the copies of repeated code it
//! replaces, divided by its estimated review time. Each factor's exponent
//! is set in the target's `[rank]`. Ties go to the quicker review, then
//! to the older change, and drafts go last.
//!
//! A target can put fixes first (`[rank] fixes_first`). Then the fixes at
//! least that severe come before every other change in their lane, ordered
//! among themselves by their score multiplied by their severity's weight
//! and by a power of their blast radius, so a fix of wrong results that
//! reaches most of the code comes before a fix to one model. The other
//! changes follow in the usual order.
//!
//! Two rules then move changes, so that the order can be followed: the
//! bases a change is stacked on come before it, so a valued head pulls its
//! bases forward; and the other members of a duplicate cluster follow the
//! first of them, so copies of the same work are reviewed together. Both
//! rules stay within the lane.

use std::collections::{BTreeMap, HashMap, HashSet};

use jiff::Timestamp;
use serde::Serialize;

use crate::config::Rank;
use crate::scores::Tier;
use crate::severity::Severity;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Lane {
    Fast,
    Standard,
    Careful,
    Waiting,
}

impl Lane {
    pub const ALL: [Lane; 4] = [Lane::Fast, Lane::Standard, Lane::Careful, Lane::Waiting];

    /// The lanes changes ready for review go to.
    pub const REVIEW: [Lane; 3] = [Lane::Fast, Lane::Standard, Lane::Careful];

    pub fn name(self) -> &'static str {
        match self {
            Lane::Fast => "fast",
            Lane::Standard => "standard",
            Lane::Careful => "careful",
            Lane::Waiting => "waiting",
        }
    }
}

/// The lane for a change with this tier and these types. `waits` is
/// whether the change isn't ready for review (see `[lanes.waiting]`).
pub fn lane<'a>(
    waits: bool,
    tier: Tier,
    types: impl IntoIterator<Item = &'a str>,
    unbatched: &[String],
) -> Lane {
    let batched = || !types.into_iter().any(|t| unbatched.iter().any(|u| u == t));
    match tier {
        _ if waits => Lane::Waiting,
        Tier::High => Lane::Careful,
        Tier::Low if batched() => Lane::Fast,
        _ => Lane::Standard,
    }
}

/// The least a review takes, in hours, so that a change with no effective
/// lines (only generated files, say) doesn't score infinitely high.
pub const MIN_HOURS: f64 = 1.0 / 60.0;

/// The facts about a change that the review order uses.
#[derive(Debug, Clone, PartialEq)]
pub struct Candidate {
    pub number: u64,
    pub lane: Lane,
    pub draft: bool,
    /// Its votes, its own and those inherited from the issues it fixes.
    pub votes: u64,
    /// Its estimated review time.
    pub hours: f64,
    /// How many other open changes it conflicts with.
    pub conflicts: usize,
    /// How many copies of repeated code it replaces.
    pub replaced: usize,
    /// The changes it is stacked on.
    pub bases: Vec<u64>,
    /// Its duplicate cluster, as an id that is the same for every member
    /// of the cluster.
    pub cluster: Option<usize>,
    /// The severity of what it fixes, if it is a fix.
    pub fix: Option<Severity>,
    /// The size of its blast radius, over every kind of end point.
    pub radius: usize,
    /// The days since its last activity, as of the snapshot (see
    /// [`idle_days`]).
    pub idle_days: f64,
}

/// The days from `updated_at` to `as_of`, at least 0.
pub fn idle_days(updated_at: Timestamp, as_of: Timestamp) -> f64 {
    (as_of.as_second() - updated_at.as_second()).max(0) as f64 / 86_400.0
}

/// A change's score: `(1 + votes)^a x (1 + conflicts)^b x (1 +
/// replaced)^c / hours^d`, with `rank`'s exponents. One is added to each
/// count, so that a count of 0 doesn't make the product 0; review time
/// counts as at least [`MIN_HOURS`].
pub fn score(votes: u64, conflicts: usize, replaced: usize, hours: f64, rank: &Rank) -> f64 {
    (1.0 + votes as f64).powf(rank.votes)
        * (1.0 + conflicts as f64).powf(rank.conflicts)
        * (1.0 + replaced as f64).powf(rank.replaced)
        / hours.max(MIN_HOURS).powf(rank.hours)
}

impl Candidate {
    /// Whether it is a fix that comes first in its lane.
    pub fn first(&self, rank: &Rank) -> bool {
        self.fix.is_some_and(|severity| rank.first(severity))
    }

    /// Its score: [`score`] divided by `(1 + idle days)^idle`, and
    /// multiplied for a fix that comes first by its severity's weight and
    /// by `(1 + radius)^r` (see [`Rank::fix_factor`]).
    pub fn score(&self, rank: &Rank) -> f64 {
        let score = score(self.votes, self.conflicts, self.replaced, self.hours, rank)
            / (1.0 + self.idle_days.max(0.0)).powf(rank.idle);
        match self.fix {
            Some(severity) if rank.first(severity) => {
                score * rank.fix_factor(severity, self.radius)
            }
            _ => score,
        }
    }
}

/// Each lane's changes, in review order, with `rank`'s weights. Bases and
/// cluster members that aren't candidates are left out.
pub fn review_order(candidates: &[Candidate], rank: &Rank) -> BTreeMap<Lane, Vec<u64>> {
    let mut sorted: Vec<&Candidate> = candidates.iter().collect();
    sorted.sort_by(|a, b| {
        a.draft
            .cmp(&b.draft)
            .then(b.first(rank).cmp(&a.first(rank)))
            .then(b.score(rank).total_cmp(&a.score(rank)))
            .then(a.hours.total_cmp(&b.hours))
            .then(a.number.cmp(&b.number))
    });
    let mut members: HashMap<usize, Vec<u64>> = HashMap::new();
    for candidate in &sorted {
        if let Some(cluster) = candidate.cluster {
            members.entry(cluster).or_default().push(candidate.number);
        }
    }
    let mut order = Order {
        by_number: sorted.iter().map(|c| (c.number, *c)).collect(),
        members,
        placed: HashSet::new(),
        lanes: BTreeMap::new(),
    };
    for candidate in &sorted {
        order.place(candidate.number);
    }
    let mut lanes = std::mem::take(&mut order.lanes);
    for numbers in lanes.values_mut() {
        *numbers = bases_first(numbers, &order.by_number);
    }
    lanes
}

/// Reorders `numbers` so that each change comes after those of its bases
/// that are among them, and otherwise keeps the same order. Placing a
/// cluster after its first member can reach a change whose base is still
/// being placed, when the cluster spans two levels of a stack (#4
/// duplicates #1 and #3, which is stacked on #2, which is stacked on #1),
/// and that change would come out before its base. So a change waits until
/// its bases are out, and follows as soon as they are.
fn bases_first(numbers: &[u64], by_number: &HashMap<u64, &Candidate>) -> Vec<u64> {
    let listed: HashSet<u64> = numbers.iter().copied().collect();
    let ready = |number: u64, out: &HashSet<u64>| {
        by_number[&number]
            .bases
            .iter()
            .all(|base| !listed.contains(base) || out.contains(base))
    };
    let mut order = Vec::with_capacity(numbers.len());
    let mut out = HashSet::new();
    let mut waiting: Vec<u64> = Vec::new();
    for &number in numbers {
        waiting.push(number);
        while let Some(i) = waiting.iter().position(|&n| ready(n, &out)) {
            let next = waiting.remove(i);
            out.insert(next);
            order.push(next);
        }
    }
    // Only a cycle of bases, which stacks don't form, is left waiting.
    order.extend(waiting);
    order
}

struct Order<'a> {
    by_number: HashMap<u64, &'a Candidate>,
    /// Each cluster's members, in sorted order.
    members: HashMap<usize, Vec<u64>>,
    placed: HashSet<u64>,
    lanes: BTreeMap<Lane, Vec<u64>>,
}

impl Order<'_> {
    /// Places `number` after its bases in the lane, and then the rest of
    /// its cluster in the lane.
    fn place(&mut self, number: u64) {
        if !self.placed.insert(number) {
            return;
        }
        let candidate = self.by_number[&number];
        let in_lane = |order: &Self, other: &u64| {
            order
                .by_number
                .get(other)
                .is_some_and(|c| c.lane == candidate.lane)
        };
        for base in &candidate.bases {
            if in_lane(self, base) {
                self.place(*base);
            }
        }
        self.lanes.entry(candidate.lane).or_default().push(number);
        let mates = candidate
            .cluster
            .and_then(|cluster| self.members.get(&cluster))
            .cloned()
            .unwrap_or_default();
        for mate in mates {
            if in_lane(self, &mate) {
                self.place(mate);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn candidate(number: u64, votes: u64, hours: f64) -> Candidate {
        Candidate {
            number,
            lane: Lane::Standard,
            draft: false,
            votes,
            hours,
            conflicts: 0,
            replaced: 0,
            bases: Vec::new(),
            cluster: None,
            fix: None,
            radius: 0,
            idle_days: 0.0,
        }
    }

    fn review_order(candidates: &[Candidate]) -> BTreeMap<Lane, Vec<u64>> {
        super::review_order(candidates, &Rank::default())
    }

    fn standard(candidates: &[Candidate]) -> Vec<u64> {
        review_order(candidates)
            .remove(&Lane::Standard)
            .unwrap_or_default()
    }

    #[test]
    fn the_tier_sets_the_lane_and_unbatched_types_leave_the_fast_one() {
        let unbatched = vec!["cpu-perf".to_string()];
        assert_eq!(lane(false, Tier::High, ["docs"], &unbatched), Lane::Careful);
        assert_eq!(
            lane(false, Tier::Medium, ["docs"], &unbatched),
            Lane::Standard
        );
        assert_eq!(lane(false, Tier::Low, ["docs"], &unbatched), Lane::Fast);
        assert_eq!(lane(false, Tier::Low, [], &unbatched), Lane::Fast);
        assert_eq!(
            lane(false, Tier::Low, ["op-kernel", "cpu-perf"], &unbatched),
            Lane::Standard
        );
        // A waiting change of any tier goes to the waiting lane.
        for tier in [Tier::High, Tier::Medium, Tier::Low] {
            assert_eq!(lane(true, tier, ["docs"], &unbatched), Lane::Waiting);
        }
    }

    #[test]
    fn ties_go_to_the_quicker_then_the_older_change_with_drafts_last() {
        let mut draft = candidate(1, 50, 0.1);
        draft.draft = true;
        let conflicted = |number, conflicts, hours| Candidate {
            conflicts,
            ..candidate(number, 0, hours)
        };
        let order = standard(&[
            // (1 + 1) / 1 h.
            candidate(10, 1, 1.0),
            // (1 + 3) / 2 h is the same score, but takes longer.
            candidate(11, 3, 2.0),
            // 1 / 0.25 h, and (1 + 3 conflicts) / 1 h, the same score.
            candidate(12, 0, 0.25),
            conflicted(13, 3, 1.0),
            draft,
            // No effective lines: a minute, not nothing.
            candidate(14, 1, 0.0),
            candidate(15, 0, 0.0),
            // The same score and review time: the older first.
            candidate(16, 0, 2.0),
            candidate(9, 0, 2.0),
        ]);
        assert_eq!(order, [14, 15, 12, 13, 10, 11, 9, 16, 1]);
    }

    #[test]
    fn each_exponent_weighs_its_factor() {
        let candidates = [
            candidate(1, 4, 4.0),
            Candidate {
                conflicts: 1,
                ..candidate(2, 0, 0.5)
            },
            candidate(3, 0, 0.1),
            Candidate {
                replaced: 3,
                ..candidate(4, 0, 1.0)
            },
        ];
        let order = |votes, conflicts, replaced, hours| {
            let rank = Rank {
                votes,
                conflicts,
                replaced,
                hours,
                ..Rank::default()
            };
            super::review_order(&candidates, &rank).remove(&Lane::Standard)
        };
        // 5 / 4, 2 / 0.5, 1 / 0.1 and 4 / 1, the quicker of the 4s first.
        assert_eq!(order(1.0, 1.0, 1.0, 1.0).unwrap(), [3, 2, 4, 1]);
        // Without review time: 5, 2, 1 and 4.
        assert_eq!(order(1.0, 1.0, 1.0, 0.0).unwrap(), [1, 4, 2, 3]);
        // Conflicts alone: 1, 2, 1 and 1, the quicker first.
        assert_eq!(order(0.0, 1.0, 0.0, 0.0).unwrap(), [2, 3, 4, 1]);
        // Copies replaced alone: 4 for the one that replaces 3.
        assert_eq!(order(0.0, 0.0, 1.0, 0.0).unwrap(), [4, 3, 2, 1]);
        // Squared votes: 25 / 4 against 2 / 0.5.
        assert_eq!(order(2.0, 1.0, 1.0, 1.0).unwrap(), [3, 1, 2, 4]);
    }

    #[test]
    fn bases_come_first_and_pull_forward_within_the_lane() {
        let mut head = candidate(30, 9, 1.0);
        head.bases = vec![20, 21, 25, 99];
        let careful = |number, votes| Candidate {
            lane: Lane::Careful,
            ..candidate(number, votes, 1.0)
        };
        let mut base = candidate(21, 0, 2.0);
        base.bases = vec![20];
        let order = review_order(&[
            candidate(10, 1, 1.0),
            candidate(20, 0, 5.0),
            base,
            head,
            careful(25, 0),
            careful(26, 1),
        ]);
        // #30 is worth most, so its bases come first, #20 before #21, which
        // is stacked on it. #25 is in another lane, which #30 doesn't
        // reorder, and #99 isn't reported.
        assert_eq!(order[&Lane::Standard], [20, 21, 30, 10]);
        assert_eq!(order[&Lane::Careful], [26, 25]);
    }

    #[test]
    fn a_cluster_follows_its_first_member() {
        let member = |number, votes, hours| Candidate {
            cluster: Some(7),
            ..candidate(number, votes, hours)
        };
        let mut other_lane = member(43, 0, 0.1);
        other_lane.lane = Lane::Fast;
        let mut stacked = member(44, 0, 3.0);
        stacked.bases = vec![50];
        let order = review_order(&[
            candidate(40, 2, 1.0),
            member(41, 0, 2.0),
            member(42, 5, 1.0),
            other_lane,
            stacked,
            candidate(50, 0, 0.5),
            candidate(51, 0, 1.0),
        ]);
        // #42 leads, then the rest of its cluster in the lane, each after
        // its bases: #50 comes before #44.
        assert_eq!(order[&Lane::Standard], [42, 41, 50, 44, 40, 51]);
        assert_eq!(order[&Lane::Fast], [43]);
    }

    #[test]
    fn a_cluster_across_a_stack_keeps_bases_first() {
        // #3 is stacked on #2, which is stacked on #1, and #4 duplicates #1
        // and #3. #2 is worth most, so it pulls #1 forward, and #1's
        // cluster follows it; #3 has to wait for #2.
        let member = |number| Candidate {
            cluster: Some(1),
            ..candidate(number, 0, 1.0)
        };
        let mut middle = candidate(2, 5, 1.0);
        middle.bases = vec![1];
        let mut top = member(3);
        top.bases = vec![2];
        let order = standard(&[member(1), middle, top, member(4), candidate(5, 0, 0.5)]);
        assert_eq!(order, [1, 4, 2, 3, 5]);
    }

    #[test]
    fn idle_days_lower_the_score_only_with_their_exponent() {
        let quiet = Candidate {
            idle_days: 9.0,
            ..candidate(1, 0, 1.0)
        };
        let busy = candidate(2, 0, 1.0);
        assert_eq!(standard(&[quiet.clone(), busy.clone()]), [1, 2]);
        let rank = Rank {
            idle: 1.0,
            ..Rank::default()
        };
        assert_eq!(quiet.score(&rank), 0.1);
        assert_eq!(
            super::review_order(&[quiet, busy], &rank).remove(&Lane::Standard),
            Some(vec![2, 1])
        );
        let at = |text: &str| text.parse::<Timestamp>().unwrap();
        assert_eq!(
            idle_days(at("2026-12-29T00:00:00Z"), at("2026-12-30T12:00:00Z")),
            1.5
        );
        assert_eq!(
            idle_days(at("2026-12-31T00:00:00Z"), at("2026-12-30T00:00:00Z")),
            0.0
        );
    }

    /// Fixes first: wrong results and breaks count, error handling doesn't.
    fn fixes_first() -> Rank {
        Rank {
            fixes_first: Some(Severity::Breaks),
            radius: 0.5,
            severity: crate::config::Weights {
                wrong_results: 8.0,
                breaks: 4.0,
                error_handling: 2.0,
                minor: 1.0,
            },
            ..Rank::default()
        }
    }

    fn fix(number: u64, severity: Severity, radius: usize, hours: f64) -> Candidate {
        Candidate {
            fix: Some(severity),
            radius,
            ..candidate(number, 0, hours)
        }
    }

    #[test]
    fn without_fixes_first_a_fix_is_ordered_like_any_change() {
        let candidates = [
            candidate(1, 0, 0.1),
            fix(2, Severity::WrongResults, 200, 1.0),
            candidate(3, 2, 1.0),
        ];
        let plain: Vec<Candidate> = candidates
            .iter()
            .map(|c| Candidate {
                fix: None,
                radius: 0,
                ..c.clone()
            })
            .collect();
        assert_eq!(review_order(&candidates), review_order(&plain));
        assert_eq!(review_order(&candidates)[&Lane::Standard], [1, 3, 2]);
    }

    #[test]
    fn serious_fixes_come_first_by_severity_and_reach() {
        let mut draft = fix(9, Severity::WrongResults, 200, 0.1);
        draft.draft = true;
        let candidates = [
            // Quick, so first in the usual order.
            candidate(1, 0, 0.05),
            // Below the threshold, so in the usual order.
            fix(2, Severity::ErrorHandling, 200, 0.5),
            // 8 x (1 + 3)^0.5 / 1 h = 16.
            fix(3, Severity::WrongResults, 3, 1.0),
            // 4 x (1 + 99)^0.5 / 1 h = 40.
            fix(4, Severity::Breaks, 99, 1.0),
            // 8 x (1 + 0)^0.5 / 2 h = 4.
            fix(5, Severity::WrongResults, 0, 2.0),
            draft,
        ];
        let order = super::review_order(&candidates, &fixes_first());
        assert_eq!(order[&Lane::Standard], [4, 3, 5, 1, 2, 9]);
        assert_eq!(candidates[1].score(&fixes_first()), 2.0);
        assert_eq!(candidates[2].score(&fixes_first()), 16.0);
    }

    #[test]
    fn a_fix_that_comes_first_brings_its_bases_and_cluster() {
        let mut head = fix(3, Severity::Breaks, 10, 1.0);
        head.bases = vec![2];
        head.cluster = Some(1);
        let mate = Candidate {
            cluster: Some(1),
            ..candidate(4, 0, 5.0)
        };
        let candidates = [candidate(1, 3, 0.1), candidate(2, 0, 5.0), head, mate];
        let order = super::review_order(&candidates, &fixes_first());
        assert_eq!(order[&Lane::Standard], [2, 3, 4, 1]);
    }
}
