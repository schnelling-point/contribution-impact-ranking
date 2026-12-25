//! What `related` prints: for each change asked about, where the report
//! would place it and what the report would say about it, then each open
//! change it relates to and how.

use super::text::{
    describe_check, describe_duplicate, describe_first, describe_fix_and_claims, describe_hours,
    describe_radius, describe_reach, describe_risk, describe_size,
};
use super::{Report, ascii};
use crate::proposed;
use crate::relations::{AskedChange, Consolidated, Related, RelatedChange, Relation};
use crate::workgraph::FileItem;

/// `related` as text: a few lines per change asked about, and two or more
/// per change it relates to.
pub fn related_text(related: &Related, report: &Report) -> String {
    let mut out = String::new();
    for asked in &related.changes {
        describe_asked(&mut out, related, report, asked);
    }
    // Titles and paths come from the source; spell them in ASCII.
    ascii(&out)
}

fn describe_asked(out: &mut String, related: &Related, report: &Report, asked: &AskedChange) {
    let change = asked.change;
    let mut line = |indent: usize, text: &str| {
        out.push_str(&" ".repeat(indent));
        out.push_str(text);
        out.push('\n');
    };
    match related.branch.filter(|_| change.number == proposed::NUMBER) {
        Some(branch) => {
            line(
                0,
                &format!(
                    "{}{} as a pull request against {} ({}), {} commit{}: {}",
                    branch.name,
                    match branch.in_place_of {
                        Some(n) => format!(", in place of #{n},"),
                        None => String::new(),
                    },
                    related.rev,
                    report.short_commit(),
                    branch.commits,
                    if branch.commits == 1 { "" } else { "s" },
                    change.title
                ),
            );
        }
        None => line(
            0,
            &format!("#{} {} {}", change.number, change.title, change.url),
        ),
    }
    line(
        2,
        &format!(
            "lane {}, place {} of {} in review order{}",
            change.lane.name(),
            change.rank,
            asked.in_lane,
            match describe_first(change, &report.rank_weights) {
                Some(first) => format!("; {first}"),
                None => String::new(),
            }
        ),
    );
    let said = describe_fix_and_claims(change);
    if !said.is_empty() {
        line(2, &said);
    }
    line(2, &describe_risk(&change.risk));
    line(2, &describe_size(change));
    let mut reach = format!("reach {}", describe_reach(change));
    if let Some(radius) = describe_radius(change, &report.endpoints) {
        reach.push_str(&format!("; blast radius {radius}"));
    }
    line(2, &reach);
    for check in &change.checks {
        line(
            2,
            &format!("check: {}", describe_check(report, change.number, check)),
        );
    }
    if change.conflicts_with_rev {
        line(
            2,
            &format!(
                "doesn't merge cleanly onto {}, so which open work it conflicts with isn't known",
                change.compared_with(related.rev)
            ),
        );
    }
    match asked.related.len() {
        0 => line(2, "no open pull request relates to it"),
        n => line(
            2,
            &format!(
                "{n} open pull request{} relate{} to it: {}",
                if n == 1 { "" } else { "s" },
                if n == 1 { "s" } else { "" },
                tally(&asked.related)
            ),
        ),
    }
    for other in &asked.related {
        line(4, &describe_other(other));
        for relation in other.relations {
            line(6, &describe_relation(relation, &report.repository));
        }
    }
}

/// How many open changes relate to it in each way: `it is stacked on 4, 1
/// conflicts with it, 26 change the same items`.
fn tally(related: &[RelatedChange]) -> String {
    let count = |kind: &str| {
        (related.iter())
            .filter(|other| other.relations.iter().any(|r| r.kind() == kind))
            .count()
    };
    // The words after each way's count, for one change and for several.
    let ways = [
        ("base-of", "stacked on it", "stacked on it"),
        ("duplicates", "may be the same work", "may be the same work"),
        ("conflicts", "conflicts with it", "conflict with it"),
        (
            "fix-same-issues",
            "fixes the same issues",
            "fix the same issues",
        ),
        (
            "consolidated-by",
            "consolidates code it copies",
            "consolidate code it copies",
        ),
        (
            "consolidates",
            "copies code it consolidates",
            "copy code it consolidates",
        ),
        (
            "change-same-items",
            "changes the same items",
            "change the same items",
        ),
        (
            "bump-same-dependency",
            "bumps the same dependencies",
            "bump the same dependencies",
        ),
    ];
    let mut parts = Vec::new();
    if let n @ 1.. = count("stacked-on") {
        parts.push(format!("it is stacked on {n}"));
    }
    for (kind, one, many) in ways {
        match count(kind) {
            0 => {}
            1 => parts.push(format!("1 {one}")),
            n => parts.push(format!("{n} {many}")),
        }
    }
    parts.join(", ")
}

/// `#123 Fused backward [standard lane, place 12, fixes wrong results, 3
/// votes, 2.1 h]`.
fn describe_other(other: &RelatedChange) -> String {
    let mut about = vec![format!("{} lane, place {}", other.lane.name(), other.rank)];
    if other.draft {
        about.push("draft".into());
    }
    if let Some(severity) = other.fix {
        about.push(format!("fixes {}", severity.problem()));
    }
    if other.votes > 0 {
        let s = if other.votes == 1 { "" } else { "s" };
        about.push(format!("{} vote{s}", other.votes));
    }
    about.push(describe_hours(other.hours));
    format!("#{} {} [{}]", other.number, other.title, about.join(", "))
}

/// One relation, described from the side of the change asked about.
fn describe_relation(relation: &Relation, repo: &str) -> String {
    match relation {
        Relation::StackedOn => "this is stacked on it: it merges first".into(),
        Relation::BaseOf => "it is stacked on this".into(),
        Relation::Duplicates { evidence } => {
            format!("the same work? {}", describe_duplicate(evidence, repo))
        }
        Relation::Conflicts { files } => format!("conflicts with this in {}", some(files, 3)),
        Relation::FixSameIssues { issues } => {
            let issues: Vec<String> = issues.iter().map(|n| format!("#{n}")).collect();
            format!("also fixes {}", issues.join(", "))
        }
        Relation::Consolidates { families } => {
            format!(
                "copies code this consolidates: {}",
                describe_consolidated(families, "this", "it")
            )
        }
        Relation::ConsolidatedBy { families } => {
            format!(
                "consolidates code this copies: {}",
                describe_consolidated(families, "it", "this")
            )
        }
        Relation::ChangeSameItems { items } => {
            format!("also changes {}", describe_items(items))
        }
        Relation::BumpSameDependency { name, manifests } => match manifests.as_slice() {
            [] => format!("also bumps {name}, in other manifests"),
            manifests => format!("also bumps {name}, in {} too", some(manifests, 3)),
        },
    }
}

/// The first three families one change consolidates and the other copies,
/// and how many more, each with what each change does, naming the
/// consolidating change `by` and the other `of`: `RotaryEmbedding::new
/// (this replaces 7 of 30; it edits a copy and adds 2 copies)`.
fn describe_consolidated(families: &[Consolidated], by: &str, of: &str) -> String {
    let shown: Vec<String> = (families.iter().take(3))
        .map(|f| {
            let mut does = Vec::new();
            if f.replaced > 0 {
                does.push(format!("replaces {} of {}", f.replaced, f.copies));
            }
            match f.shared {
                0 => {}
                1 => does.push("adds a shared version".to_string()),
                n => does.push(format!("adds {n} shared versions")),
            }
            let mut copies = Vec::new();
            if f.edits {
                copies.push("edits a copy".to_string());
            }
            match f.adds {
                0 => {}
                1 => copies.push("adds 1 copy".to_string()),
                n => copies.push(format!("adds {n} copies")),
            }
            format!(
                "{} ({by} {}; {of} {})",
                f.family,
                does.join(" and "),
                copies.join(" and ")
            )
        })
        .collect();
    match families.len().saturating_sub(3) {
        0 => shown.join(", "),
        n => format!("{} and {n} more", shown.join(", ")),
    }
}

/// The first four items, grouped by file, and how many more: `Tensor::matmul,
/// Tensor::reshape in core/tensor.rs; Linear in nn/linear.rs`.
fn describe_items(items: &[FileItem]) -> String {
    let mut files: Vec<(&str, Vec<&str>)> = Vec::new();
    for item in items.iter().take(4) {
        match files.iter_mut().find(|(path, _)| *path == item.path) {
            Some((_, names)) => names.push(&item.item),
            None => files.push((&item.path, vec![&item.item])),
        }
    }
    let shown: Vec<String> = files
        .iter()
        .map(|(path, names)| format!("{} in {path}", names.join(", ")))
        .collect();
    match items.len().saturating_sub(4) {
        0 => shown.join("; "),
        n => format!("{}; and {n} more", shown.join("; ")),
    }
}

/// The first `at_most` of `all`, and how many more there are.
fn some(all: &[String], at_most: usize) -> String {
    let shown = all[..all.len().min(at_most)].join(", ");
    match all.len().saturating_sub(at_most) {
        0 => shown,
        n => format!("{shown} and {n} more"),
    }
}
