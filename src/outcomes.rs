//! Scoring the kept review orders against what the maintainers then did.
//!
//! Each day's order (`history/<slug>/<date>.csv`, see [`crate::history`])
//! lists every pull request that was open that day with its place and the
//! facts the place came from. Once the snapshot knows which of them were
//! merged or closed, the order can be scored: did the merged ones stand
//! near the top? The same rows reordered by a simple rule (oldest first,
//! most votes first) or by the score with other exponents show whether the
//! order beats them, so a weight can be tried on the kept days before it
//! goes live.

use std::collections::HashMap;
use std::fmt::Write as _;
use std::str::FromStr;

use anyhow::{Context, Result, bail};
use jiff::Timestamp;

use crate::config::Rank;
use crate::model::ItemState;
use crate::order::{self, Candidate, Lane};
use crate::severity::Severity;

/// A pull request's place in a day's order, and the facts it came from.
#[derive(Debug, Clone, PartialEq)]
pub struct Row {
    pub lane: Lane,
    /// Its place in its lane, from 1.
    pub place: usize,
    pub number: u64,
    pub updated_at: Timestamp,
    pub draft: bool,
    pub fix: Option<Severity>,
    pub votes: u64,
    pub hours: f64,
    pub conflicts: usize,
    pub replaced: usize,
    /// 0 in an order kept before the column was added.
    pub radius: usize,
    /// The days since its last activity, as of the snapshot. An order kept
    /// before the column was added counts them to the latest activity in
    /// the order, which the snapshot came after.
    pub idle_days: f64,
}

/// Reads a day's order as [`crate::history::order`] writes it. Columns
/// are found by name, so an order kept before a column was added reads
/// with that column empty.
pub fn rows(csv: &str) -> Result<Vec<Row>> {
    let mut lines = csv.lines().filter(|line| !line.trim().is_empty());
    let Some(header) = lines.next() else {
        bail!("the order is empty");
    };
    let columns: Vec<&str> = header.split(',').collect();
    let mut rows = Vec::new();
    for (i, line) in lines.enumerate() {
        let values: Vec<&str> = line.split(',').collect();
        if values.len() != columns.len() {
            bail!(
                "row {} of the order has {} values for {} columns",
                i + 2,
                values.len(),
                columns.len()
            );
        }
        let text = |name: &str| -> Result<&str> {
            columns
                .iter()
                .position(|column| *column == name)
                .map(|at| values[at])
                .with_context(|| format!("the order has no {name} column"))
        };
        fn value<T: FromStr>(name: &str, text: &str) -> Result<T>
        where
            T::Err: std::fmt::Display,
        {
            text.parse()
                .map_err(|e| anyhow::anyhow!("{name} {text:?}: {e}"))
        }
        let lane = text("lane")?;
        let Some(lane) = Lane::ALL.into_iter().find(|l| l.name() == lane) else {
            bail!("lane {lane:?} is not a lane");
        };
        let fix = match text("fix")? {
            "" => None,
            key => Some(
                Severity::ALL
                    .into_iter()
                    .find(|s| s.key() == key)
                    .with_context(|| format!("fix {key:?} is not a severity"))?,
            ),
        };
        let draft = match text("draft")? {
            "yes" => true,
            "no" => false,
            other => bail!("draft {other:?} is not yes or no"),
        };
        let radius = match text("radius") {
            Ok(radius) => value("radius", radius)?,
            Err(_) => 0,
        };
        let idle_days = match text("idle_days") {
            Ok(days) => value("idle_days", days)?,
            Err(_) => 0.0,
        };
        rows.push(Row {
            lane,
            place: value("place", text("place")?)?,
            number: value("number", text("number")?)?,
            updated_at: value("updated_at", text("updated_at")?)?,
            draft,
            fix,
            votes: value("votes", text("votes")?)?,
            hours: value("review_hours", text("review_hours")?)?,
            conflicts: value("conflicts", text("conflicts")?)?,
            replaced: value("replaced", text("replaced")?)?,
            radius,
            idle_days,
        });
    }
    if !columns.contains(&"idle_days")
        && let Some(latest) = rows.iter().map(|row| row.updated_at).max()
    {
        for row in &mut rows {
            row.idle_days = order::idle_days(row.updated_at, latest);
        }
    }
    Ok(rows)
}

/// What became of a pull request, as far as the snapshot knows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    Open,
    /// Merged, at this time.
    Merged(Timestamp),
    /// Closed without merging, at this time.
    Closed(Timestamp),
}

impl Outcome {
    /// The outcome an item's state and times record.
    pub fn of(
        state: ItemState,
        merged_at: Option<Timestamp>,
        closed_at: Option<Timestamp>,
    ) -> Result<Self> {
        Ok(match state {
            ItemState::Open => Outcome::Open,
            ItemState::Merged => Outcome::Merged(
                merged_at
                    .or(closed_at)
                    .context("merged, but without a time")?,
            ),
            ItemState::Closed => Outcome::Closed(closed_at.context("closed, but without a time")?),
        })
    }
}

/// One way to order a day's pull requests: a name, and the numbers best
/// first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ranking {
    pub name: String,
    pub numbers: Vec<u64>,
}

/// The name of the order as it was kept.
pub const KEPT: &str = "kept";

/// The rankings a day's rows are scored in: the order as kept, four
/// simple ones (oldest first, newest activity first, most votes first,
/// smallest first), and the rows reordered within their lanes by the
/// score with each of `ranks`' exponents. A row doesn't know its bases or
/// cluster, so those rules don't apply when reordering.
pub fn rankings(rows: &[Row], ranks: &[(String, Rank)]) -> Vec<Ranking> {
    let sorted = |name: &str, compare: &dyn Fn(&Row, &Row) -> std::cmp::Ordering| {
        let mut rows: Vec<&Row> = rows.iter().collect();
        rows.sort_by(|a, b| compare(a, b).then(a.number.cmp(&b.number)));
        Ranking {
            name: name.to_string(),
            numbers: rows.iter().map(|row| row.number).collect(),
        }
    };
    let mut rankings = vec![
        Ranking {
            name: KEPT.to_string(),
            numbers: rows.iter().map(|row| row.number).collect(),
        },
        sorted("oldest first", &|_, _| std::cmp::Ordering::Equal),
        sorted("newest activity first", &|a, b| {
            b.updated_at.cmp(&a.updated_at)
        }),
        sorted("most votes first", &|a, b| b.votes.cmp(&a.votes)),
        sorted("smallest first", &|a, b| a.hours.total_cmp(&b.hours)),
    ];
    for (name, rank) in ranks {
        rankings.push(Ranking {
            name: name.clone(),
            numbers: reordered(rows, rank),
        });
    }
    rankings
}

/// The rows reordered as [`order::review_order`] would with `rank`:
/// lane by lane, drafts last, then the fixes it puts first, then by
/// score, with ties to the quicker review and the older pull request.
/// Without bases or clusters, those rules don't apply.
fn reordered(rows: &[Row], rank: &Rank) -> Vec<u64> {
    let candidates: Vec<Candidate> = rows.iter().map(candidate).collect();
    let lanes = order::review_order(&candidates, rank);
    Lane::ALL
        .into_iter()
        .flat_map(|lane| lanes.get(&lane).into_iter().flatten().copied())
        .collect()
}

/// The row as a candidate for [`crate::order`], without bases or a
/// cluster, which the rows don't keep.
fn candidate(row: &Row) -> Candidate {
    Candidate {
        number: row.number,
        lane: row.lane,
        draft: row.draft,
        votes: row.votes,
        hours: row.hours,
        conflicts: row.conflicts,
        replaced: row.replaced,
        bases: Vec::new(),
        cluster: None,
        fix: row.fix,
        radius: row.radius,
        idle_days: row.idle_days,
    }
}

/// `base` with the exponents in `spec` changed, as `votes=2,hours=0.5`.
/// The keys are `votes`, `conflicts`, `replaced`, `hours`, `radius` and
/// `idle` (0 to 10), and `fixes_first` (a severity's key, or `none`).
pub fn rank_with(base: Rank, spec: &str) -> Result<Rank> {
    let mut rank = base;
    for part in spec.split(',') {
        let Some((key, value)) = part.split_once('=') else {
            bail!("{part:?} is not key=value");
        };
        let (key, value) = (key.trim(), value.trim());
        if key == "fixes_first" {
            rank.fixes_first = match value {
                "none" => None,
                key => Some(
                    Severity::ALL
                        .into_iter()
                        .find(|s| s.key() == key)
                        .with_context(|| format!("fixes_first {key:?} is not a severity"))?,
                ),
            };
            continue;
        }
        let exponent: f64 = value
            .parse()
            .map_err(|e| anyhow::anyhow!("{key} {value:?}: {e}"))?;
        if !(0.0..=10.0).contains(&exponent) {
            bail!("{key} {value:?} is not from 0 to 10");
        }
        match key {
            "votes" => rank.votes = exponent,
            "conflicts" => rank.conflicts = exponent,
            "replaced" => rank.replaced = exponent,
            "hours" => rank.hours = exponent,
            "radius" => rank.radius = exponent,
            "idle" => rank.idle = exponent,
            _ => bail!("{key:?} is not an exponent of the score"),
        }
    }
    Ok(rank)
}

/// The places a score counts the merged pull requests in.
pub const TOP: [usize; 2] = [10, 25];

/// How a ranking placed the pull requests a day's order listed that were
/// then merged. Pairs are counted so that days add up: a pair is a merged
/// pull request and another one, and counts as above when the ranking
/// put the merged one first.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Score {
    pub listed: usize,
    pub merged: usize,
    pub closed: usize,
    /// Pairs of a merged pull request and one not merged (still open or
    /// closed): those with the merged one above, and all of them.
    pub above_rest: (usize, usize),
    /// The same, against the pull requests closed without merging.
    pub above_closed: (usize, usize),
    /// The merged pull requests in the first [`TOP`] places.
    pub in_top: [usize; 2],
}

impl Score {
    /// The merged pull requests' share of the pairs above the rest: 1 puts
    /// every merged pull request before every other, 0.5 is chance.
    pub fn rest(&self) -> Option<f64> {
        share(self.above_rest)
    }

    /// The same share against the pull requests closed without merging.
    pub fn closed_share(&self) -> Option<f64> {
        share(self.above_closed)
    }

    /// Adds another day's score.
    pub fn add(&mut self, other: &Score) {
        self.listed += other.listed;
        self.merged += other.merged;
        self.closed += other.closed;
        self.above_rest.0 += other.above_rest.0;
        self.above_rest.1 += other.above_rest.1;
        self.above_closed.0 += other.above_closed.0;
        self.above_closed.1 += other.above_closed.1;
        for (total, n) in self.in_top.iter_mut().zip(other.in_top) {
            *total += n;
        }
    }
}

fn share((above, all): (usize, usize)) -> Option<f64> {
    (all > 0).then(|| above as f64 / all as f64)
}

/// Scores `numbers`, best first, against `outcomes`. A pull request the
/// snapshot doesn't know counts as open.
pub fn score(numbers: &[u64], outcomes: &HashMap<u64, Outcome>) -> Score {
    let outcome = |number: &u64| outcomes.get(number).copied().unwrap_or(Outcome::Open);
    let mut score = Score {
        listed: numbers.len(),
        ..Score::default()
    };
    // Walking down the ranking, each pull request that wasn't merged
    // makes a pair with every merged one above it.
    let mut merged_above = 0usize;
    for (at, number) in numbers.iter().enumerate() {
        match outcome(number) {
            Outcome::Merged(_) => {
                score.merged += 1;
                for (slot, top) in score.in_top.iter_mut().zip(TOP) {
                    if at < top {
                        *slot += 1;
                    }
                }
                merged_above += 1;
            }
            Outcome::Closed(_) => {
                score.closed += 1;
                score.above_closed.0 += merged_above;
                score.above_rest.0 += merged_above;
            }
            Outcome::Open => score.above_rest.0 += merged_above,
        }
    }
    let rest = score.listed - score.merged;
    score.above_rest.1 = score.merged * rest;
    score.above_closed.1 = score.merged * score.closed;
    score
}

/// A day's order, the outcomes known for it, and each ranking's score.
#[derive(Debug, Clone, PartialEq)]
pub struct Day {
    /// The order's date, `YYYY-MM-DD`.
    pub date: String,
    pub rows: Vec<Row>,
    pub scores: Vec<(Ranking, Score)>,
}

impl Day {
    /// Scores a day's order in every ranking (see [`rankings`]).
    pub fn new(
        date: &str,
        rows: Vec<Row>,
        outcomes: &HashMap<u64, Outcome>,
        ranks: &[(String, Rank)],
    ) -> Self {
        let scores = rankings(&rows, ranks)
            .into_iter()
            .map(|ranking| {
                let score = score(&ranking.numbers, outcomes);
                (ranking, score)
            })
            .collect();
        Day {
            date: date.to_string(),
            rows,
            scores,
        }
    }

    /// The kept order's score.
    pub fn kept(&self) -> &Score {
        &self.scores[0].1
    }
}

/// Each ranking's scores over `days`, in the rankings' order.
pub fn totals(days: &[Day]) -> Vec<(String, Score)> {
    let mut totals: Vec<(String, Score)> = Vec::new();
    for day in days {
        for (i, (ranking, score)) in day.scores.iter().enumerate() {
            if totals.len() <= i {
                totals.push((ranking.name.clone(), Score::default()));
            }
            totals[i].1.add(score);
        }
    }
    totals
}

/// The report: the days, each merged pull request with where it stood
/// each day it was listed, and each ranking's totals.
pub fn render(
    repo: &str,
    as_of: Timestamp,
    days: &[Day],
    outcomes: &HashMap<u64, Outcome>,
) -> String {
    let mut out = String::new();
    let _ = writeln!(
        out,
        "{repo}: {} kept, {} to {}; outcomes as of {}",
        counted(days.len(), "order"),
        days.first().map_or("", |d| d.date.as_str()),
        days.last().map_or("", |d| d.date.as_str()),
        as_of.strftime("%Y-%m-%d %H:%M UTC"),
    );
    for day in days {
        let kept = day.kept();
        let _ = writeln!(
            out,
            "  {}: {} listed; {} since merged, {} closed; kept order put the merged above the rest {}",
            day.date,
            kept.listed,
            kept.merged,
            kept.closed,
            kept.rest().map_or("-".to_string(), |s| format!("{s:.2}")),
        );
    }
    // A pull request the snapshot doesn't know counts as open, which is
    // wrong if it was merged or closed: a snapshot older than the orders
    // misses those opened and closed in between.
    let mut unknown: Vec<u64> = days
        .iter()
        .flat_map(|day| day.rows.iter().map(|row| row.number))
        .filter(|number| !outcomes.contains_key(number))
        .collect();
    unknown.sort_unstable();
    unknown.dedup();
    if !unknown.is_empty() {
        let _ = writeln!(
            out,
            "  {} the snapshot doesn't know, counted as open: {}",
            counted(unknown.len(), "listed pull request"),
            unknown
                .iter()
                .map(|n| format!("#{n}"))
                .collect::<Vec<_>>()
                .join(" "),
        );
    }

    // Where each merged pull request stood, by the day it merged.
    let mut merged: Vec<(Timestamp, u64)> = outcomes
        .iter()
        .filter_map(|(number, outcome)| match outcome {
            Outcome::Merged(at)
                if days
                    .iter()
                    .any(|d| d.rows.iter().any(|r| r.number == *number)) =>
            {
                Some((*at, *number))
            }
            _ => None,
        })
        .collect();
    merged.sort();
    let _ = writeln!(out);
    let _ = writeln!(
        out,
        "Merged since, and where each stood (lane and place, of the lane's listed):"
    );
    if merged.is_empty() {
        let _ = writeln!(out, "  none yet");
    }
    for (at, number) in merged {
        let mut stood = Vec::new();
        for day in days {
            if let Some(row) = day.rows.iter().find(|r| r.number == number) {
                let in_lane = day.rows.iter().filter(|r| r.lane == row.lane).count();
                stood.push(format!(
                    "{} {} {} of {}",
                    day.date,
                    row.lane.name(),
                    row.place,
                    in_lane
                ));
            }
        }
        let _ = writeln!(
            out,
            "  #{number} merged {}: {}",
            at.strftime("%Y-%m-%d"),
            stood.join(", ")
        );
    }

    let _ = writeln!(out);
    let _ = writeln!(out, "By ranking, over every kept day (pairs pooled):");
    let totals = totals(days);
    let width = totals
        .iter()
        .map(|(name, _)| name.len())
        .max()
        .unwrap_or(0)
        .max(KEPT.len());
    let _ = writeln!(
        out,
        "  {:width$}  merged above the rest  above the closed  in top {}  in top {}  merged",
        "ranking", TOP[0], TOP[1],
    );
    let share = |s: Option<f64>| s.map_or("-".to_string(), |s| format!("{s:.3}"));
    for (name, score) in &totals {
        let _ = writeln!(
            out,
            "  {name:width$}  {:>21}  {:>16}  {:>9}  {:>9}  {:>6}",
            share(score.rest()),
            share(score.closed_share()),
            score.in_top[0],
            score.in_top[1],
            score.merged,
        );
    }
    out
}

fn counted(n: usize, noun: &str) -> String {
    if n == 1 {
        format!("1 {noun}")
    } else {
        format!("{n} {noun}s")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ORDER: &str = "\
lane,place,number,updated_at,draft,waiting,tier,lowered,fix,votes,own_votes,review_hours,effective_lines,conflicts,replaced,checks,score
fast,1,10,2026-12-01T00:00:00Z,no,no,low,no,breaks,0,0,0.50,20,0,0,,8
fast,2,20,2026-12-20T00:00:00Z,no,no,low,no,,3,3,1.00,40,1,0,,8
fast,3,30,2026-12-10T00:00:00Z,no,no,low,no,,0,0,2.00,80,0,0,stale,0.5
fast,4,35,2026-12-25T00:00:00Z,yes,no,low,no,,9,9,0.25,10,0,0,,40
careful,1,40,2026-12-15T00:00:00Z,no,no,high,no,,1,1,4.00,160,0,2,,1.5
";

    fn at(text: &str) -> Timestamp {
        text.parse().unwrap()
    }

    #[test]
    fn rows_are_read_by_column_name_and_radius_may_be_missing() {
        let rows = super::rows(ORDER).unwrap();
        assert_eq!(rows.len(), 5);
        assert_eq!(rows[0].lane, Lane::Fast);
        assert!(!rows[0].draft);
        assert!(rows[3].draft);
        assert_eq!(rows[0].fix, Some(Severity::Breaks));
        assert_eq!(rows[0].radius, 0);
        assert_eq!(rows[1].votes, 3);
        assert_eq!(rows[1].conflicts, 1);
        assert_eq!(rows[4].lane, Lane::Careful);
        assert_eq!(rows[4].replaced, 2);
        assert_eq!(rows[4].hours, 4.0);
        // Without the column, idle days count to the latest activity in
        // the order, #35's.
        assert_eq!(rows[0].idle_days, 24.0);
        assert_eq!(rows[3].idle_days, 0.0);

        let with_radius: String = ORDER
            .lines()
            .enumerate()
            .map(|(i, line)| {
                if i == 0 {
                    format!("{line},radius\n")
                } else {
                    format!("{line},7\n")
                }
            })
            .collect();
        let rows = super::rows(&with_radius).unwrap();
        assert_eq!(rows[0].radius, 7);
        assert_eq!(rows[1].radius, 7);
        let with_idle = with_radius
            .replacen(",radius\n", ",radius,idle_days\n", 1)
            .replace(",7\n", ",7,1.5\n");
        let rows = super::rows(&with_idle).unwrap();
        assert_eq!(rows[0].idle_days, 1.5);
        assert_eq!(rows[3].idle_days, 1.5);

        assert!(super::rows("").is_err());
        assert!(super::rows("lane,place\nfast,1,2\n").is_err());
        assert!(super::rows(&ORDER.replace("fast,1,10", "slow,1,10")).is_err());
        assert!(super::rows(&ORDER.replace("breaks", "bad")).is_err());
        assert!(super::rows(&ORDER.replace(",yes,", ",maybe,")).is_err());
    }

    #[test]
    fn outcomes_need_their_times() {
        let t = at("2026-12-30T00:00:00Z");
        assert_eq!(
            Outcome::of(ItemState::Open, None, None).unwrap(),
            Outcome::Open
        );
        assert_eq!(
            Outcome::of(ItemState::Merged, Some(t), Some(t)).unwrap(),
            Outcome::Merged(t)
        );
        assert_eq!(
            Outcome::of(ItemState::Merged, None, Some(t)).unwrap(),
            Outcome::Merged(t)
        );
        assert!(Outcome::of(ItemState::Merged, None, None).is_err());
        assert_eq!(
            Outcome::of(ItemState::Closed, None, Some(t)).unwrap(),
            Outcome::Closed(t)
        );
        assert!(Outcome::of(ItemState::Closed, None, None).is_err());
    }

    #[test]
    fn the_simple_rankings_sort_the_rows() {
        let rows = super::rows(ORDER).unwrap();
        let rankings = super::rankings(&rows, &[]);
        let by = |name: &str| &rankings.iter().find(|r| r.name == name).unwrap().numbers;
        assert_eq!(by(KEPT), &[10, 20, 30, 35, 40]);
        assert_eq!(by("oldest first"), &[10, 20, 30, 35, 40]);
        assert_eq!(by("newest activity first"), &[35, 20, 40, 30, 10]);
        assert_eq!(by("most votes first"), &[35, 20, 40, 10, 30]);
        assert_eq!(by("smallest first"), &[35, 10, 20, 30, 40]);
    }

    #[test]
    fn other_exponents_reorder_within_the_lanes() {
        let rows = super::rows(ORDER).unwrap();
        // Without fixes first, #20's votes beat #10's fix; the draft #35
        // stays last in its lane whatever its score, and the careful
        // lane stays after the fast one.
        let plain = Rank::default();
        let rankings = super::rankings(&rows, &[("plain".into(), plain)]);
        assert_eq!(rankings[5].name, "plain");
        assert_eq!(rankings[5].numbers, [20, 10, 30, 35, 40]);
        // Fixes first puts #10 back on top.
        let fixes = rank_with(plain, "fixes_first=breaks").unwrap();
        let rankings = super::rankings(&rows, &[("fixes".into(), fixes)]);
        assert_eq!(rankings[5].numbers, [10, 20, 30, 35, 40]);
        // Leaving votes and hours out leaves the score to conflicts; the
        // tie between #10 and #30 goes to the quicker review, as in the
        // report.
        let flat = rank_with(plain, "votes=0, hours=0").unwrap();
        let rankings = super::rankings(&rows, &[("flat".into(), flat)]);
        assert_eq!(rankings[5].numbers, [20, 10, 30, 35, 40]);
        // With only idle days, #20 (5 days quiet) comes before #30 (15)
        // and #10 (24).
        let idle = rank_with(plain, "votes=0,conflicts=0,hours=0,idle=1").unwrap();
        let rankings = super::rankings(&rows, &[("idle".into(), idle)]);
        assert_eq!(rankings[5].numbers, [20, 30, 10, 35, 40]);
    }

    #[test]
    fn a_rank_spec_changes_only_what_it_names() {
        let base = Rank {
            votes: 2.0,
            fixes_first: Some(Severity::Breaks),
            ..Rank::default()
        };
        let rank = rank_with(base, "hours=0.5,radius=1,idle=2").unwrap();
        assert_eq!(rank.votes, 2.0);
        assert_eq!(rank.hours, 0.5);
        assert_eq!(rank.radius, 1.0);
        assert_eq!(rank.idle, 2.0);
        assert_eq!(rank.fixes_first, Some(Severity::Breaks));
        assert_eq!(
            rank_with(base, "fixes_first=none").unwrap().fixes_first,
            None
        );
        assert_eq!(
            rank_with(base, "fixes_first=wrong-results")
                .unwrap()
                .fixes_first,
            Some(Severity::WrongResults)
        );
        assert!(rank_with(base, "votes").is_err());
        assert!(rank_with(base, "votes=11").is_err());
        assert!(rank_with(base, "votes=-1").is_err());
        assert!(rank_with(base, "size=1").is_err());
        assert!(rank_with(base, "fixes_first=bad").is_err());
    }

    #[test]
    fn a_score_counts_pairs_and_places() {
        let t = at("2026-12-30T00:00:00Z");
        let outcomes: HashMap<u64, Outcome> = [
            (10, Outcome::Merged(t)),
            (20, Outcome::Open),
            (30, Outcome::Closed(t)),
            (40, Outcome::Merged(t)),
        ]
        .into_iter()
        .collect();
        // Merged first and third: above 2 of the 2 open-or-closed from
        // the first, 1 of 2 from the third.
        let score = score(&[10, 20, 40, 30], &outcomes);
        assert_eq!(score.listed, 4);
        assert_eq!(score.merged, 2);
        assert_eq!(score.closed, 1);
        assert_eq!(score.above_rest, (3, 4));
        assert_eq!(score.above_closed, (2, 2));
        assert_eq!(score.rest(), Some(0.75));
        assert_eq!(score.closed_share(), Some(1.0));
        assert_eq!(score.in_top, [2, 2]);
        // Merged last: no pair has the merged one above.
        let worst = super::score(&[20, 30, 10, 40], &outcomes);
        assert_eq!(worst.above_rest, (0, 4));
        assert_eq!(worst.rest(), Some(0.0));
        // Nothing merged: no pairs, so no share.
        let none: HashMap<u64, Outcome> = HashMap::new();
        let empty = super::score(&[10, 20], &none);
        assert_eq!(empty.rest(), None);
        assert_eq!(empty.in_top, [0, 0]);
        // An unknown number counts as open.
        let unknown = super::score(&[10, 99], &outcomes);
        assert_eq!(unknown.above_rest, (1, 1));

        let mut total = score.clone();
        total.add(&worst);
        assert_eq!(total.merged, 4);
        assert_eq!(total.above_rest, (3, 8));
        assert_eq!(total.in_top, [4, 4]);
    }

    #[test]
    fn the_report_names_each_merged_pull_request_and_totals_the_rankings() {
        let t = at("2026-12-30T12:00:00Z");
        let outcomes: HashMap<u64, Outcome> = [
            (10, Outcome::Merged(t)),
            (30, Outcome::Closed(t)),
            (40, Outcome::Merged(at("2026-12-31T00:00:00Z"))),
        ]
        .into_iter()
        .collect();
        let rows = super::rows(ORDER).unwrap();
        let day = Day::new("2026-12-29", rows.clone(), &outcomes, &[]);
        let second = Day::new("2026-12-30", rows, &outcomes, &[]);
        assert_eq!(day.kept().merged, 2);
        assert_eq!(day.kept().listed, 5);
        let totals = super::totals(&[day.clone(), second.clone()]);
        assert_eq!(totals.len(), 5);
        assert_eq!(totals[0].0, KEPT);
        assert_eq!(totals[0].1.merged, 4);
        let text = render("o/r", t, &[day, second], &outcomes);
        assert!(text.starts_with(
            "o/r: 2 orders kept, 2026-12-29 to 2026-12-30; outcomes as of 2026-12-30 12:00 UTC\n"
        ));
        assert!(text.contains("  2026-12-29: 5 listed; 2 since merged, 1 closed;"));
        assert!(text.contains(
            "  2 listed pull requests the snapshot doesn't know, counted as open: #20 #35\n"
        ));
        assert!(
            text.contains(
                "  #10 merged 2026-12-30: 2026-12-29 fast 1 of 4, 2026-12-30 fast 1 of 4\n"
            )
        );
        assert!(text.contains(
            "  #40 merged 2026-12-31: 2026-12-29 careful 1 of 1, 2026-12-30 careful 1 of 1\n"
        ));
        assert!(text.contains("  kept "));
        assert!(text.contains("  smallest first "));
    }
}
