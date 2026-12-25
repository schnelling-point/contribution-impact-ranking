//! The report as text, as `analyze` prints it: a few lines per change,
//! newest first, then totals. The `describe_*` functions here are shared
//! with the other formats.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

use super::{BumpReport, ChangeReport, Report, TopicTag, ascii, numbered};
use crate::checks::{self, Check, ClosedIssue, Edited, LandedBump};
use crate::claims::Claims;
use crate::config::{Rank, Waiting};
use crate::fixes::How;
use crate::manifest::Landing;
use crate::order::Lane;
use crate::repeats::{self, Added, Counted, Piece};
use crate::scores::{self, Reason, Risk, Size, Tier, Votes};
use crate::severity::{Fixing, Found};
use crate::workgraph::{Evidence, Stack};

pub fn text(report: &Report) -> String {
    let mut out = String::new();
    let line = |out: &mut String, text: &str| {
        out.push_str(text);
        out.push('\n');
    };
    line(
        &mut out,
        &format!(
            "{}: {} pull request{}, compared with {} ({})",
            report.repository,
            report.changes.len(),
            plural(report.changes.len()),
            report.rev,
            report.short_commit()
        ),
    );
    let counts: Vec<String> = report
        .endpoints
        .iter()
        .map(|(kind, count)| format!("{kind} {count}"))
        .collect();
    line(&mut out, &format!("end points: {}", counts.join(", ")));
    line(
        &mut out,
        "reach: end points added (+N) and edited (~N), then the blast radius: for each kind, \
         the end points edited plus those reached through code, out of the kind's total\n",
    );

    if let Some(rule) = describe_waiting(&report.rules.waiting) {
        line(
            &mut out,
            &format!("waiting: {rule} isn't ready for review, and goes to the waiting lane"),
        );
    }
    let mut tally: BTreeMap<&str, usize> = BTreeMap::new();
    let mut machine_tally: BTreeMap<&str, usize> = BTreeMap::new();
    let mut tiers: BTreeMap<Tier, usize> = BTreeMap::new();
    let mut lanes: BTreeMap<Lane, usize> = BTreeMap::new();
    let mut broken: BTreeMap<&str, usize> = BTreeMap::new();
    let (mut fix_edges, mut found_in_text, mut inheriting) = (0, 0, 0);
    for change in &report.changes {
        for text in describe(change) {
            line(&mut out, &text);
        }
        let said = describe_fix_and_claims(change);
        if !said.is_empty() {
            line(&mut out, &format!("       {said}"));
        }
        if let Some(radius) = describe_radius(change, &report.endpoints) {
            line(&mut out, &format!("       blast radius: {radius}"));
        }
        if !change.topics.is_empty() {
            line(
                &mut out,
                &format!("       topics: {}", describe_topics(&change.topics)),
            );
        }
        if !change.bumps.is_empty() {
            line(
                &mut out,
                &format!(
                    "       bumps: {}",
                    describe_bumps(&change.bumps, &report.rev)
                ),
            );
        }
        line(&mut out, &format!("       {}", describe_risk(&change.risk)));
        line(&mut out, &format!("       {}", describe_size(change)));
        line(
            &mut out,
            &format!(
                "       {}",
                describe_votes(&change.votes, &report.repository)
            ),
        );
        let in_lane = report.lanes.get(&change.lane).map_or(0, Vec::len);
        *lanes.entry(change.lane).or_default() += 1;
        line(
            &mut out,
            &format!(
                "       lane {}, place {} of {in_lane}, score {:.3}{}{}",
                change.lane.name(),
                change.rank,
                change.score,
                match describe_first(change, &report.rank_weights) {
                    Some(first) => format!("; {first}"),
                    None => String::new(),
                },
                match change.waiting.as_slice() {
                    [] => String::new(),
                    reasons => format!("; waiting: {}", reasons.join(", ")),
                }
            ),
        );
        if let Some(branch) = &change.branch {
            line(
                &mut out,
                &format!("       merges into {branch}, so it is compared with that branch"),
            );
        }
        if change.conflicts_with_rev {
            line(
                &mut out,
                &format!(
                    "       conflicts with {}",
                    change.compared_with(&report.rev)
                ),
            );
        }
        if !change.conflicts.is_empty() {
            line(
                &mut out,
                &format!("       conflicts with {}", numbered(&change.conflicts)),
            );
        }
        for check in &change.checks {
            line(
                &mut out,
                &format!(
                    "       check: {}",
                    describe_check(report, change.number, check)
                ),
            );
            *broken.entry(check.name()).or_default() += 1;
        }
        *tiers.entry(change.risk.tier).or_default() += 1;
        let open = change.votes.through.iter().filter(|i| i.votes.is_some());
        fix_edges += open.clone().count();
        found_in_text += open.filter(|i| i.how != How::Closes).count();
        inheriting += usize::from(change.votes.inherited() > 0);
        if let Some(stack) = report.stack(change.number) {
            line(&mut out, &format!("       {}", describe_stack(stack)));
        }
        if !change.base_of.is_empty() {
            line(
                &mut out,
                &format!("       base of {}", numbered(&change.base_of)),
            );
        }
        let mut others: BTreeSet<u64> = report.overlaps_of(change.number).map(|(o, _)| o).collect();
        for (other, duplicate) in report.duplicates_of(change.number) {
            others.remove(&other);
            line(
                &mut out,
                &format!(
                    "       duplicates #{other}: {}",
                    describe_duplicate(&duplicate.evidence, &report.repository)
                ),
            );
        }
        if !others.is_empty() {
            let others: Vec<u64> = others.into_iter().collect();
            let shown = &others[..others.len().min(12)];
            let more = match others.len() - shown.len() {
                0 => String::new(),
                n => format!(" and {n} more"),
            };
            line(
                &mut out,
                &format!("       overlaps {}{more}", numbered(shown)),
            );
        }
        let repeated: Vec<String> = report
            .repeats
            .families()
            .filter(|f| f.changes.contains(&change.number))
            .map(|f| format!("{} ({} copies)", f.name(), f.copies.len()))
            .collect();
        if !repeated.is_empty() {
            let more = match repeated.len().saturating_sub(8) {
                0 => String::new(),
                n => format!(" and {n} more"),
            };
            line(
                &mut out,
                &format!(
                    "       edits repeated code: {}{more}",
                    repeated[..repeated.len().min(8)].join(", ")
                ),
            );
        }
        if let Some(copies) = report
            .repeats
            .of(change.number)
            .filter(|c| !c.replaces.is_empty())
        {
            let families: Vec<String> = copies
                .replaces
                .iter()
                .map(|r| format!("{} ({} of {})", r.family.name, r.count, r.family.copies))
                .collect();
            line(
                &mut out,
                &format!(
                    "       replaces {} of repeated code: {}",
                    if copies.replaced() == 1 {
                        "1 copy".to_string()
                    } else {
                        format!("{} copies", copies.replaced())
                    },
                    families.join(", ")
                ),
            );
        }
        for machine in &change.machines {
            *machine_tally.entry(machine).or_default() += 1;
        }
        if change.types.is_empty() {
            *tally.entry("(none)").or_default() += 1;
        }
        for t in &change.types {
            *tally.entry(&t.name).or_default() += 1;
        }
    }
    let tally: Vec<String> = tally
        .iter()
        .map(|(name, count)| format!("{name} {count}"))
        .collect();
    line(&mut out, &format!("\ntypes: {}", tally.join(", ")));
    let mut topics: Vec<String> = report
        .topics
        .iter()
        .map(|t| format!("{} {}, {} and {}", t.name, t.changes, t.issues, t.unclaimed))
        .collect();
    topics.push(format!(
        "(none) {}, {} and {}",
        report.no_topic.changes, report.no_topic.issues, report.no_topic.unclaimed
    ));
    // Subtopic names contain a slash, so the three counts are joined with
    // "and" rather than written as 3/4/5.
    line(
        &mut out,
        &format!(
            "topics (pull requests, issues with a fix and unclaimed issues): {}",
            topics.join(", ")
        ),
    );
    let machine_tally: Vec<String> = machine_tally
        .iter()
        .map(|(name, count)| format!("{name} {count}"))
        .collect();
    if !machine_tally.is_empty() {
        line(&mut out, &format!("machines: {}", machine_tally.join(", ")));
    }
    let tiers: Vec<String> = tiers
        .iter()
        .rev()
        .map(|(tier, count)| format!("{} {count}", tier.name()))
        .collect();
    line(&mut out, &format!("risk: {}", tiers.join(", ")));
    let lanes: Vec<String> = report
        .lanes_shown()
        .iter()
        .map(|lane| format!("{} {}", lane.name(), lanes.get(lane).unwrap_or(&0)))
        .collect();
    line(&mut out, &format!("lanes: {}", lanes.join(", ")));
    line(
        &mut out,
        &format!("checks: {}", describe_broken(report, &broken)),
    );
    line(
        &mut out,
        &format!(
            "fixes: {fix_edges} edges to open issues, {found_in_text} of them found in titles, \
             bodies and commits; {inheriting} pull request{} {} votes",
            plural(inheriting),
            if inheriting == 1 {
                "inherits"
            } else {
                "inherit"
            }
        ),
    );
    let fixing: BTreeSet<u64> = report
        .issues
        .iter()
        .flat_map(|i| i.fixed_by.iter().map(|(n, _)| *n))
        .collect();
    let several = fixing
        .iter()
        .filter(|n| report.solves(**n).len() > 1)
        .count();
    line(
        &mut out,
        &format!(
            "problems: {} issue{} in {} problem{}; {several} pull request{} {} more than one",
            report.issues.len(),
            plural(report.issues.len()),
            report.problems.len(),
            plural(report.problems.len()),
            plural(several),
            if several == 1 { "solves" } else { "solve" }
        ),
    );
    let conflicting: Vec<String> = report
        .bumped
        .iter()
        .filter(|b| b.changes.len() > 1)
        .map(|b| {
            let conflict = match b.conflicts.len() {
                0 => "no conflict".to_string(),
                1 => "conflict in 1 manifest".to_string(),
                n => format!("conflict in {n} manifests"),
            };
            format!("{} ({}; {conflict})", b.name, numbered(&b.changes))
        })
        .collect();
    if !conflicting.is_empty() {
        line(
            &mut out,
            &format!("bumped by several: {}", conflicting.join("; ")),
        );
    }
    let reported = |numbers: &&Vec<u64>| numbers.iter().any(|n| report.change(*n).is_some());
    // Series are found among all open pull requests; list those that
    // contain a reported one.
    let series: Vec<String> = report
        .series
        .iter()
        .filter(reported)
        .map(|s| numbered(s))
        .collect();
    if !series.is_empty() {
        line(&mut out, &format!("series: {}", series.join("; ")));
    }
    line(
        &mut out,
        &format!(
            "among the {} pull requests compared: {} overlapping pairs, \
             {} duplicate pairs in {} clusters; {} {} with {}, and {} pairs of the rest \
             with each other; {} already merged",
            report.compared,
            report.overlaps.len(),
            report.duplicates.len(),
            report.clusters.len(),
            report.conflicts.with_rev.len(),
            if report.conflicts.with_rev.len() == 1 {
                "conflicts"
            } else {
                "conflict"
            },
            report.rev,
            report.conflicts.pairs.len(),
            report.conflicts.adds_nothing.len()
        ),
    );
    let clusters: Vec<String> = report
        .clusters
        .iter()
        .filter(reported)
        .map(|c| numbered(c))
        .collect();
    if !clusters.is_empty() {
        line(&mut out, &format!("clusters: {}", clusters.join("; ")));
    }
    let graph = &report.graph;
    // If the graph wasn't built, the warnings already say so.
    if graph.error.is_none() {
        let summary = format!(
            "code graph: {} items in {} files, {} references between them; {} of the {} \
             references in their code resolve to an item in the workspace",
            graph.items, graph.files, graph.edges, graph.resolved, graph.references
        );
        line(&mut out, &summary);
    }
    let repeats = &report.repeats;
    line(
        &mut out,
        &format!(
            "repeated code: {} families of {} copies in {} files, among the {} items compared \
             in {} files; one version of each would replace {} lines",
            repeats.families().count(),
            repeats.families().map(|f| f.copies.len()).sum::<usize>(),
            repeats.copied_files(),
            repeats.items,
            repeats.files,
            repeats.replaced()
        ),
    );
    if repeats.classes.len() > 1 {
        let classes: Vec<String> = (repeats.classes.iter())
            .map(|totals| {
                format!(
                    "{} {} pieces, {} families of {} copies in {} files, {} lines",
                    totals.class.as_deref().unwrap_or("outside every end point"),
                    totals.pieces,
                    totals.families,
                    totals.copies,
                    totals.files,
                    totals.replaced
                )
            })
            .collect();
        line(&mut out, &format!("  by end point: {}", classes.join("; ")));
    }
    for piece in repeats.pieces.iter().take(10) {
        let families: Vec<String> = piece
            .families
            .iter()
            .take(3)
            .map(|f| format!("{} {}", f.name(), f.copies.len()))
            .collect();
        let more = match piece.families.len().saturating_sub(3) {
            0 => String::new(),
            n => format!(" and {n} more"),
        };
        line(
            &mut out,
            &format!(
                "  {}: {} lines, {} copies in {} files; {}{more}{}",
                piece.name,
                piece.replaced(),
                piece.copies(),
                piece.files(),
                families.join(", "),
                match describe_piece_copying(piece) {
                    Some(copying) => format!("; {copying}"),
                    None => String::new(),
                }
            ),
        );
    }
    // Paths, items and names come from the source; spell them in ASCII, as
    // the CSV does.
    ascii(&out)
}

/// How many changes break each check, and how many break at least one:
/// `fixes a closed issue 3, ...; 30 pull requests break one or more`.
pub(super) fn describe_broken(report: &Report, broken: &BTreeMap<&str, usize>) -> String {
    let counts: Vec<String> = checks::NAMES
        .iter()
        .map(|name| {
            let n = broken.get(name).copied().unwrap_or(0);
            format!("{} {n}", checks::title(name))
        })
        .collect();
    let any = report
        .changes
        .iter()
        .filter(|c| !c.checks.is_empty())
        .count();
    format!(
        "{}; {any} pull request{} {} one or more",
        counts.join(", "),
        plural(any),
        if any == 1 { "breaks" } else { "break" }
    )
}

/// A change's first line, plus a line for each of its types that also
/// changes other files.
fn describe(change: &ChangeReport) -> Vec<String> {
    let types: Vec<&str> = change.types.iter().map(|t| t.name.as_str()).collect();
    let mut types = if types.is_empty() {
        "-".to_string()
    } else {
        types.join(", ")
    };
    if !change.machines.is_empty() {
        types = format!("{types} [{}]", change.machines.join(", "));
    }
    let mut lines = vec![format!(
        "#{:<5} {types:<32} {}",
        change.number,
        describe_reach(change)
    )];
    for t in change.types.iter().filter(|t| !t.also_changes.is_empty()) {
        let files: usize = t.also_changes.iter().map(|g| g.paths.len()).sum();
        lines.push(format!(
            "       {} also changes {files} file{}: {}",
            t.name,
            plural(files),
            describe_also(change, &t.name)
        ));
    }
    lines
}

/// What a fix repairs, as a sentence: `Fixes wrong results.`, or where
/// its severity came from when the title didn't give it.
pub(super) fn describe_fix(fix: &Fixing) -> String {
    let problem = fix.severity.problem();
    match fix.from {
        Found::Title => format!("Fixes {problem}."),
        Found::Body => format!("Fixes {problem}, according to its description."),
        Found::Default => format!("A fix of unknown severity, counted as {problem}."),
    }
}

/// Why a change comes first in its lane, or `None` when it doesn't: `it
/// fixes wrong results, and fixes of breakage or worse come first in their
/// lane`.
pub(super) fn describe_first(change: &ChangeReport, rank: &Rank) -> Option<String> {
    let fix = change.fix?;
    let least = rank.fixes_first?;
    fix.severity.at_least(least).then(|| {
        format!(
            "it fixes {}, and {} come first in their lane",
            fix.severity.problem(),
            least.and_worse()
        )
    })
}

/// What a description says about speed, hardware, benchmarks and tests,
/// as a sentence, or `None` when it says nothing about them: `The
/// description says "1.9x faster", mentions M2 Max and RTX 4090, and
/// mentions a benchmark.` A claim of speed or hardware without a benchmark
/// is marked `no benchmark`.
pub(super) fn describe_claims(claims: &Claims) -> Option<String> {
    let and = |items: &[String]| match items {
        [] => String::new(),
        [one] => one.clone(),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
    };
    let mut parts = Vec::new();
    if !claims.speed.is_empty() {
        let quoted: Vec<String> = claims.speed.iter().map(|f| format!("\"{f}\"")).collect();
        // A figure in words already reads as slower; one across an arrow
        // doesn't.
        let worded = claims.speed.iter().any(|figure| {
            let figure = figure.to_lowercase();
            ["slower", "regression", "slowdown"]
                .iter()
                .any(|word| figure.contains(word))
        });
        let slower = match (claims.slower && !worded, quoted.len()) {
            (false, _) => "",
            (true, 1) => " (slower)",
            (true, _) => " (at least one slower)",
        };
        parts.push(format!("says {}{slower}", and(&quoted)));
    } else if claims.unchanged {
        parts.push("says speed is unchanged".to_string());
    }
    if !claims.hardware.is_empty() {
        parts.push(format!("mentions {}", and(&claims.hardware)));
    }
    let measured = !parts.is_empty();
    if claims.benchmark {
        parts.push("mentions a benchmark".to_string());
    }
    if claims.tests {
        parts.push("says tests were run or added".to_string());
    }
    if parts.is_empty() {
        return None;
    }
    let missing = if measured && !claims.benchmark {
        "; no benchmark"
    } else {
        ""
    };
    Some(format!("The description {}{missing}.", and(&parts)))
}

/// A fix and the claims in its description, as one or more sentences:
/// `Fixes wrong results. Its blast radius is 233 end points. The
/// description mentions M2 Max; no benchmark.` Empty for a change that
/// isn't a fix and says nothing.
pub(super) fn describe_fix_and_claims(change: &ChangeReport) -> String {
    let mut sentences = Vec::new();
    if let Some(fix) = &change.fix {
        sentences.push(describe_fix(fix));
        let radius = change.radius();
        sentences.push(format!(
            "Its blast radius is {radius} end point{}.",
            plural(radius)
        ));
    }
    if let Some(claims) = change.claims.as_ref().and_then(describe_claims) {
        sentences.push(claims);
    }
    sentences.join(" ")
}

/// `minijinja 2 to 3 in 2 manifests (main has 2)`, for each bump, where
/// `main` is the revision `rev`.
pub(super) fn describe_bumps(bumps: &[BumpReport], rev: &str) -> String {
    let all: Vec<String> = bumps
        .iter()
        .map(|b| {
            let place = match b.manifests.as_slice() {
                [one] => one.clone(),
                all => format!("{} manifests", all.len()),
            };
            let now = b.now.as_deref().unwrap_or("none");
            format!(
                "{} {} to {} in {place} ({rev} has {now})",
                b.name, b.from, b.to
            )
        })
        .collect();
    all.join("; ")
}

/// `core-training, model-bug (from #3505)`: a topic that a change has only
/// through issues it fixes lists those issues.
pub(super) fn describe_topics(topics: &[TopicTag]) -> String {
    // A topic isn't listed when one of its subtopics has the same source
    // (the change's own rules, or the same fixed issues), since the
    // subtopic implies it.
    let implied = |t: &TopicTag| {
        topics.iter().any(|other| {
            crate::topics::parent(&other.name) == Some(t.name.as_str()) && other.from == t.from
        })
    };
    let all: Vec<String> = topics
        .iter()
        .filter(|t| !implied(t))
        .map(|t| match t.from.as_slice() {
            [] => t.name.clone(),
            from => format!("{} (from {})", t.name, numbered(from)),
        })
        .collect();
    all.join(", ")
}

/// `models +1 ~2, 3 shared files`.
pub(super) fn describe_reach(change: &ChangeReport) -> String {
    let mut reach: Vec<String> = change
        .reach
        .iter()
        // Kinds it only reaches are shown in its blast radius instead.
        .filter(|(_, touched)| !touched.added.is_empty() || !touched.edited.is_empty())
        .map(|(kind, touched)| {
            let mut parts = vec![kind.to_string()];
            if !touched.added.is_empty() {
                parts.push(format!("+{}", touched.added.len()));
            }
            if !touched.edited.is_empty() {
                parts.push(format!("~{}", touched.edited.len()));
            }
            parts.join(" ")
        })
        .collect();
    if !change.shared_files.is_empty() {
        let n = change.shared_files.len();
        reach.push(format!("{n} shared file{}", plural(n)));
    }
    if (change.files_listed as u64) < change.file_count {
        // Without the full file list, types that need every file can't
        // match, and reach is partial.
        reach.push(format!(
            "file list incomplete: {} of {}",
            change.files_listed, change.file_count
        ));
    }
    reach.join(", ")
}

/// `models 48/123, examples 41/120`: for each kind, how many of the
/// revision's end points a change edits or reaches through code, if it
/// reaches any.
pub(super) fn describe_radius(
    change: &ChangeReport,
    endpoints: &BTreeMap<String, usize>,
) -> Option<String> {
    if change.reach.values().all(|t| t.reached.is_empty()) {
        return None;
    }
    let kinds: Vec<String> = change
        .reach
        .iter()
        .filter(|(_, t)| t.radius() > 0)
        .map(|(kind, t)| {
            let of = endpoints.get(kind).copied().unwrap_or(0);
            format!("{kind} {}/{of}", t.radius())
        })
        .collect();
    Some(kinds.join(", "))
}

/// What a type also changes: at most six groups, then how many more.
pub(super) fn describe_also(change: &ChangeReport, name: &str) -> String {
    let Some(t) = change.types.iter().find(|t| t.name == name) else {
        return String::new();
    };
    let mut shown: Vec<String> = t
        .also_changes
        .iter()
        .take(6)
        .map(|group| match group.paths.as_slice() {
            [only] if !group.endpoint => only.to_string(),
            [_] => group.label.clone(),
            paths => format!("{} ({} files)", group.label, paths.len()),
        })
        .collect();
    if t.also_changes.len() > 6 {
        shown.push(format!("and {} more", t.also_changes.len() - 6));
    }
    shown.join(", ")
}

fn plural(n: usize) -> &'static str {
    if n == 1 { "" } else { "s" }
}

/// A short account of why two pull requests look like the same work.
pub(super) fn describe_duplicate(evidence: &[Evidence], repo: &str) -> String {
    // The first two names, and how many more.
    let some = |names: Vec<String>| match names.len() {
        0..=2 => names.join(", "),
        n => format!("{}, {} and {} more", names[0], names[1], n - 2),
    };
    let mut shared = None;
    let mut issues = Vec::new();
    let mut added = Vec::new();
    let mut files = Vec::new();
    let mut parts = Vec::new();
    for found in evidence {
        match found {
            Evidence::SharedCommits(n) => shared = Some(*n),
            Evidence::Closes(issue) if issue.repo == repo => {
                issues.push(format!("#{}", issue.number))
            }
            Evidence::Closes(issue) => issues.push(format!("{}#{}", issue.repo, issue.number)),
            Evidence::Adds(item) => added.push(item.item.clone()),
            Evidence::SameChange(path) => files.push(path.clone()),
            Evidence::Title { similarity, items } => parts.push(format!(
                "similar titles ({similarity:.2}), both changing {}",
                some(items.iter().map(|i| i.item.clone()).collect())
            )),
        }
    }
    if !files.is_empty() {
        parts.insert(0, format!("the same change to {}", some(files)));
    }
    if !added.is_empty() {
        parts.insert(0, format!("both add {}", some(added)));
    }
    if !issues.is_empty() {
        parts.insert(0, format!("both close {}", issues.join(", ")));
    }
    if let Some(n) = shared {
        let commits = if n == 1 { "commit" } else { "commits" };
        parts.insert(0, format!("they share {n} {commits}"));
    }
    parts.join("; ")
}

/// What makes a change wait, according to `[lanes.waiting]`: "a draft, or
/// one labeled WIP or awaiting-author". `None` when nothing does.
pub(super) fn describe_waiting(waiting: &Waiting) -> Option<String> {
    let labels = match waiting.labels.as_slice() {
        [] => None,
        [one] => Some(format!("one labeled {one}")),
        [rest @ .., last] => Some(format!("one labeled {} or {last}", rest.join(", "))),
    };
    let draft = waiting.drafts.then(|| "a draft".to_string());
    let parts: Vec<String> = draft.into_iter().chain(labels).collect();
    (!parts.is_empty()).then(|| parts.join(", or "))
}

/// The reasons for a risk tier, each in a few words.
pub(super) fn describe_reasons(risk: &Risk) -> Vec<String> {
    let some = |paths: &[String]| match paths {
        [one] => format!("careful file {one}"),
        [a, b] => format!("careful files {a}, {b}"),
        [a, b, rest @ ..] => format!("careful files {a}, {b} and {} more", rest.len()),
        [] => String::new(),
    };
    risk.reasons
        .iter()
        .map(|reason| match reason {
            Reason::Careful(paths) => format!("changes {}", some(paths)),
            Reason::Wide { kind, edited, of } => format!("edits {edited} of {of} {kind}"),
            Reason::OnlyAdds(kind) => format!("only adds {kind}"),
            Reason::OnlyTypes(names) => format!("only {}", names.join(" and ")),
            Reason::Contained => "edits at most one end point".into(),
            Reason::SharedSource => "edits shared source".into(),
            Reason::Several(edits) => format!("edits {edits} end points"),
            Reason::RunsOn(kind) => format!("edits one of the {kind}, which other code runs on"),
        })
        .collect()
}

/// `65 lines of shared source, no tests`.
pub(super) fn describe_shared(risk: &Risk) -> String {
    let lines = risk.shared_source.round();
    format!(
        "{lines} line{} of shared source, {}",
        if lines == 1.0 { "" } else { "s" },
        if risk.tests { "tests" } else { "no tests" }
    )
}

/// The risk tier and the reasons for it.
pub(super) fn describe_risk(risk: &Risk) -> String {
    let reasons = describe_reasons(risk);
    let tier = if risk.lowered {
        format!("{}, lowered from high", risk.tier.name())
    } else {
        risk.tier.name().to_string()
    };
    match reasons.is_empty() {
        true => format!("risk {tier}: {}", describe_shared(risk)),
        false => format!(
            "risk {tier}: {}; {}",
            reasons.join("; "),
            describe_shared(risk)
        ),
    }
}

/// `51 min`, `2.4 h`.
pub(super) fn review_time(size: &Size) -> String {
    describe_hours(size.hours)
}

/// `51 min`, `2.4 h`, `113 h`.
pub(super) fn describe_hours(hours: f64) -> String {
    let minutes = hours * 60.0;
    if minutes < 59.5 {
        format!("{} min", minutes.round().max(1.0))
    } else if hours < 9.95 {
        format!("{hours:.1} h")
    } else {
        format!("{hours:.0} h")
    }
}

/// A check a change breaks and its evidence: `too large for one review:
/// A bump the revision has: `minijinja from 2 to 3 (the revision requires
/// 3)`.
pub(super) fn describe_bump(bump: &LandedBump) -> String {
    format!(
        "{} from {} to {} (the revision requires {})",
        bump.name,
        bump.from,
        bump.to,
        bump.now.as_deref().unwrap_or("nothing")
    )
}

/// The landings with a distinct commit, in order: a commit that changed
/// several manifests is one landing.
pub(super) fn landings_once(landings: &[Landing]) -> impl Iterator<Item = &Landing> {
    let mut seen = std::collections::HashSet::new();
    landings
        .iter()
        .filter(move |landing| seen.insert(landing.commit.as_str()))
}

/// The first eight characters of a commit hash.
pub(super) fn short(commit: &str) -> &str {
    commit.get(..8).unwrap_or(commit)
}

/// The bumps a change makes that the revision has, and where it got them:
/// `minijinja from 2 to 3 (the revision requires 3); landed by #4137
/// (f8d46450, 2026-12-01)`. A landing whose commit isn't a squash merge is
/// given by its hash and subject.
pub(super) fn describe_landed(bumps: &[LandedBump], landings: &[Landing]) -> String {
    let bumps: Vec<String> = bumps.iter().map(describe_bump).collect();
    let mut text = bumps.join("; ");
    let landed: Vec<String> = landings_once(landings)
        .map(|landing| {
            let day = landing.at.strftime("%Y-%m-%d");
            match landing.by {
                Some(number) => format!("#{number} ({}, {day})", short(&landing.commit)),
                None => format!("{} ({}, {day})", short(&landing.commit), landing.subject),
            }
        })
        .collect();
    if !landed.is_empty() {
        let _ = write!(text, "; landed by {}", landed.join(", "));
    }
    text
}

/// What change `number` is compared with: the branch it merges into, or
/// the revision.
pub(super) fn compared_with(report: &Report, number: u64) -> &str {
    report.change(number).map_or(report.rev.as_str(), |change| {
        change.compared_with(&report.rev)
    })
}

/// 1491 effective lines, about 3.7 h; one review covers 400`.
pub(super) fn describe_check(report: &Report, number: u64, check: &Check) -> String {
    let evidence = match check {
        Check::AlreadyMerged {} => format!(
            "merges cleanly onto {} and changes no file there",
            compared_with(report, number)
        ),
        Check::BumpLanded { bumps, landings } => describe_landed(bumps, landings),
        Check::FixesClosed { issues } => {
            let all: Vec<String> = issues
                .iter()
                .map(|issue| {
                    format!(
                        "#{}, {}",
                        issue.number,
                        describe_closed(report, number, issue)
                    )
                })
                .collect();
            all.join("; ")
        }
        Check::Duplicates { earlier } => {
            let all: Vec<String> = earlier
                .iter()
                .map(|&other| format!("#{other} ({})", why_duplicate(report, number, other)))
                .collect();
            all.join("; ")
        }
        Check::EditsOthers { adds, edits } => describe_edits(adds, edits),
        Check::CopiesCode { copies } => describe_copies(copies),
        Check::TooLarge {
            effective,
            hours,
            one_review,
        } => describe_too_large(*effective, *hours, *one_review),
    };
    format!("{}: {evidence}", checks::title(check.name()))
}

/// What open pull requests do to a piece's copies besides editing them:
/// `11 open pull requests add 23 copies, 2 replace 16 copies, and 1 adds 1
/// shared version`. `None` when they do none of these.
pub(super) fn describe_piece_copying(piece: &Piece) -> Option<String> {
    let tally = |of: fn(&repeats::Family) -> &[Counted]| {
        let numbers: BTreeSet<u64> = (piece.families.iter())
            .flat_map(|f| of(f).iter().map(|c| c.number))
            .collect();
        let copies: usize = piece.families.iter().map(|f| repeats::total(of(f))).sum();
        (numbers.len(), copies)
    };
    let said: Vec<String> = [
        (tally(|f| &f.adding), ("adds", "add"), ("copy", "copies")),
        (
            tally(|f| &f.replacing),
            ("replaces", "replace"),
            ("copy", "copies"),
        ),
        (
            tally(|f| &f.sharing),
            ("adds", "add"),
            ("shared version", "shared versions"),
        ),
    ]
    .into_iter()
    .filter(|&((_, count), _, _)| count > 0)
    .enumerate()
    .map(|(i, ((changes, count), verb, noun))| {
        // Only the first names who: `2 replace 16 copies`.
        let who = match (i, changes) {
            (0, 1) => "1 open pull request".to_string(),
            (0, n) => format!("{n} open pull requests"),
            (_, n) => n.to_string(),
        };
        let verb = if changes == 1 { verb.0 } else { verb.1 };
        let noun = if count == 1 { noun.0 } else { noun.1 };
        format!("{who} {verb} {count} {noun}")
    })
    .collect();
    match said.as_slice() {
        [] => None,
        [one] => Some(one.clone()),
        [rest @ .., last] => Some(format!("{}, and {last}", rest.join(", "))),
    }
}

/// The first five items a change adds that copy existing code:
/// `RotaryEmbedding::new in models/x.rs, 100% like RotaryEmbedding::new in
/// models/gemma.rs, one of 30 copies`.
pub(super) fn describe_copies(copies: &[Added]) -> String {
    let shown: Vec<String> = copies
        .iter()
        .take(5)
        .map(|added| {
            let like = &added.like;
            let of = match &added.family {
                Some(family) => match family.shared.first() {
                    Some(shared) => format!(
                        ", one of {} copies; {} in {} is shared",
                        family.copies, shared.item, shared.file
                    ),
                    None => format!(", one of {} copies", family.copies),
                },
                None => String::new(),
            };
            format!(
                "{} in {}, {:.0}% like {} in {}{of}",
                added.item,
                added.file,
                like.similarity * 100.0,
                like.item,
                like.file
            )
        })
        .collect();
    let more = match copies.len().saturating_sub(shown.len()) {
        0 => String::new(),
        n => format!("; and {n} more"),
    };
    format!("{}{more}", shown.join("; "))
}

/// When and why an issue was closed, whether that was before change
/// `number` was opened, and where the change refers to the issue: `closed
/// 2026-07-30 as completed, after this was opened (body)`.
pub(super) fn describe_closed(report: &Report, number: u64, issue: &ClosedIssue) -> String {
    let mut text = "closed".to_string();
    if let Some(at) = issue.closed_at {
        let _ = write!(text, " {}", at.strftime("%Y-%m-%d"));
    }
    if let Some(reason) = &issue.reason {
        let _ = write!(text, " as {}", reason.replace('_', " "));
    }
    let opened = report.change(number).map(|change| change.created_at);
    if let (Some(closed), Some(opened)) = (issue.closed_at, opened) {
        text.push_str(if closed < opened {
            ", before this was opened"
        } else {
            ", after this was opened"
        });
    }
    text.push_str(how(issue.how));
    text
}

/// Why `number` and `other` look like the same work.
pub(super) fn why_duplicate(report: &Report, number: u64, other: u64) -> String {
    report
        .duplicates_of(number)
        .find(|(o, _)| *o == other)
        .map(|(_, duplicate)| describe_duplicate(&duplicate.evidence, &report.repository))
        .unwrap_or_default()
}

/// What an addition adds and the other end points it edits, a few of
/// each: `adds models/a.rs; edits models/b (5 files), models/c.rs
/// (moved out)`.
pub(super) fn describe_edits(adds: &[String], edits: &[Edited]) -> String {
    let some = |mut all: Vec<String>, at_most: usize| {
        if all.len() > at_most {
            let more = all.len() - at_most;
            all.truncate(at_most);
            all.push(format!("and {more} more"));
        }
        all.join(", ")
    };
    let edited = edits
        .iter()
        .map(|edit| match edit.files.len() {
            0 => format!("{} (moved out)", edit.endpoint),
            1 => format!("{} (1 file)", edit.endpoint),
            n => format!("{} ({n} files)", edit.endpoint),
        })
        .collect();
    format!("adds {}; edits {}", some(adds.to_vec(), 3), some(edited, 6))
}

/// `1491 effective lines, about 3.7 h; one review covers 400`.
pub(super) fn describe_too_large(effective: f64, hours: f64, one_review: f64) -> String {
    format!(
        "{effective:.0} effective lines, about {}; one review covers {one_review:.0}",
        describe_hours(hours)
    )
}

/// `source 245, examples 187 at 0.5`.
pub(super) fn describe_classes(size: &Size) -> String {
    let mut classes: Vec<String> = Vec::new();
    if let Some((lines, _)) = size.classes.get(scores::SOURCE) {
        classes.push(format!("{} {lines}", scores::SOURCE));
    }
    for (class, (lines, weight)) in &size.classes {
        if *class != scores::SOURCE {
            classes.push(format!("{class} {lines} at {weight}"));
        }
    }
    classes.join(", ")
}

/// Effective size, the review time it suggests, and lines by class.
pub(super) fn describe_size(change: &ChangeReport) -> String {
    let size = &change.size;
    let at_least = if change.partial { "at least " } else { "" };
    let commits = if change.own_commits {
        " in its own commits"
    } else {
        ""
    };
    let lines = format!(
        "size {at_least}{:.0} effective lines{commits}, about {}",
        size.effective,
        review_time(size)
    );
    match size.classes.is_empty() {
        true => lines,
        false => format!("{lines}: {}", describe_classes(size)),
    }
}

/// `#344 +37 (body)`, one per issue fixed.
pub(super) fn describe_fixes(votes: &Votes, repo: &str) -> Vec<String> {
    votes
        .through
        .iter()
        .map(|inherited| {
            let issue = &inherited.issue;
            let mut text = if issue.repo == repo {
                format!("#{}", issue.number)
            } else {
                format!("{}#{}", issue.repo, issue.number)
            };
            match inherited.votes {
                Some(votes) => {
                    let _ = write!(text, " +{votes}");
                }
                None => text.push_str(" not open"),
            }
            text.push_str(how(inherited.how));
            text
        })
        .collect()
}

/// How a fix was found, as a suffix: nothing for GitHub's closing
/// reference, otherwise where the text mentions the issue.
pub(super) fn how(how: How) -> &'static str {
    match how {
        How::Closes => "",
        How::Title => " (title)",
        How::Body => " (body)",
        How::Commit => " (commit)",
    }
}

/// A change's own votes and those it gets from the issues it fixes.
fn describe_votes(votes: &Votes, repo: &str) -> String {
    let fixes = describe_fixes(votes, repo);
    let mut text = format!("votes {}: own {}", votes.total(), votes.own);
    if !fixes.is_empty() {
        let _ = write!(text, ", fixes {}", fixes.join(", "));
    }
    text
}

/// What a stacked pull request is built on, and what it adds to that.
pub(super) fn describe_stack(stack: &Stack) -> String {
    let merges = match stack.new_merges {
        0 => String::new(),
        n => format!(" ({n} merge{})", plural(n)),
    };
    format!(
        "stacked on {}: {} commit{} of its own{merges}, +{} -{}",
        numbered(&stack.bases),
        stack.new_commits,
        plural(stack.new_commits),
        stack.additions,
        stack.deletions
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tag(name: &str, from: &[u64]) -> TopicTag {
        TopicTag {
            name: name.into(),
            from: from.to_vec(),
        }
    }

    #[test]
    fn a_topic_implied_by_its_subtopic_is_not_repeated() {
        let own = [
            tag("core-training", &[]),
            tag("core-training/gradients", &[]),
        ];
        assert_eq!(describe_topics(&own), "core-training/gradients");
        let fixed = [
            tag("core-training", &[7]),
            tag("core-training/gradients", &[7]),
        ];
        assert_eq!(describe_topics(&fixed), "core-training/gradients (from #7)");
        // A topic of its own, and a subtopic that only an issue it fixes
        // gives it.
        let both = [
            tag("core-training", &[]),
            tag("core-training/gradients", &[7]),
        ];
        assert_eq!(
            describe_topics(&both),
            "core-training, core-training/gradients (from #7)"
        );
    }
}
