//! The report as CSV, for spreadsheets: one row per change, lane by lane
//! in review order. Non-ASCII text is spelled in ASCII where there is a
//! usual spelling (dashes, quotes, the ellipsis) and becomes `?` otherwise;
//! the JSON keeps it exactly.

use super::text::{
    describe_bumps, describe_check, describe_fixes, describe_radius, describe_reach,
    describe_reasons, describe_topics,
};
use super::{Report, ascii, numbered};
use crate::claims::Claims;
use crate::order::Lane;

const COLUMNS: &[&str] = &[
    "lane",
    "place",
    "number",
    "title",
    "url",
    "author",
    "draft",
    "waiting",
    "updated_at",
    "types",
    "machines",
    "topics",
    "bumps",
    "reach",
    "radius",
    "tier",
    "lowered",
    "risk_reasons",
    "shared_source",
    "tests",
    "effective_lines",
    "own_commits",
    "review_hours",
    "votes",
    "own_votes",
    "inherited_votes",
    "fixes",
    "stacked_on",
    "base_of",
    "cluster",
    "duplicates",
    "overlaps",
    "conflicts",
    "conflicts_with_rev",
    "replaced",
    "score",
    "checks",
    "check_evidence",
    "may_close",
    "additions",
    "deletions",
    "fix_severity",
    "fix_severity_from",
    "claimed_speed",
    "claimed_slower",
    "claimed_unchanged",
    "claimed_hardware",
    "claimed_benchmark",
    "claimed_tests",
    "tag",
    "line",
    "gist",
    "summary",
];

pub fn csv(report: &Report) -> String {
    let mut out = String::new();
    record(&mut out, COLUMNS.iter().map(|c| c.to_string()));
    for lane in Lane::ALL {
        for number in report.lanes.get(&lane).into_iter().flatten() {
            let Some(change) = report.change(*number) else {
                continue;
            };
            let names: Vec<&str> = change.types.iter().map(|t| t.name.as_str()).collect();
            let duplicates: Vec<u64> = report.duplicates_of(*number).map(|(n, _)| n).collect();
            let bases = report
                .stack(*number)
                .map_or_else(String::new, |stack| numbered(&stack.bases));
            let flag = |on: bool| if on { "yes" } else { "no" }.to_string();
            // Without `[claims]`, the claims columns are empty rather
            // than "no".
            let claimed = |field: &dyn Fn(&Claims) -> String| {
                change.claims.as_ref().map(field).unwrap_or_default()
            };
            let checks: Vec<&str> = change.checks.iter().map(|c| c.name()).collect();
            let evidence: Vec<String> = change
                .checks
                .iter()
                .map(|c| describe_check(report, *number, c))
                .collect();
            record(
                &mut out,
                [
                    lane.name().to_string(),
                    change.rank.to_string(),
                    change.number.to_string(),
                    change.title.clone(),
                    change.url.clone(),
                    change.author.clone().unwrap_or_default(),
                    flag(change.draft),
                    change.waiting.join(", "),
                    change.updated_at.to_string(),
                    names.join(", "),
                    change.machines.join(", "),
                    describe_topics(&change.topics),
                    describe_bumps(&change.bumps, &report.rev),
                    describe_reach(change),
                    describe_radius(change, &report.endpoints).unwrap_or_default(),
                    change.risk.tier.name().to_string(),
                    flag(change.risk.lowered),
                    describe_reasons(&change.risk).join("; "),
                    format!("{}", change.risk.shared_source),
                    flag(change.risk.tests),
                    format!("{}", change.size.effective),
                    flag(change.own_commits),
                    format!("{:.2}", change.size.hours),
                    change.votes.total().to_string(),
                    change.votes.own.to_string(),
                    change.votes.inherited().to_string(),
                    describe_fixes(&change.votes, &report.repository).join("; "),
                    bases,
                    numbered(&change.base_of),
                    change
                        .cluster
                        .map_or_else(String::new, |c| (c + 1).to_string()),
                    numbered(&duplicates),
                    report.overlaps_of(*number).count().to_string(),
                    numbered(&change.conflicts),
                    flag(change.conflicts_with_rev),
                    change.replaced.to_string(),
                    format!("{}", change.score),
                    checks.join(", "),
                    // A check's evidence can contain "; ", so checks are
                    // separated by " | ".
                    evidence.join(" | "),
                    change
                        .may_close
                        .as_ref()
                        .map_or_else(String::new, |m| m.name().to_string()),
                    change.additions.to_string(),
                    change.deletions.to_string(),
                    change
                        .fix
                        .map_or_else(String::new, |fix| fix.severity.key().to_string()),
                    change
                        .fix
                        .map_or_else(String::new, |fix| fix.from.key().to_string()),
                    claimed(&|c| c.speed.join("; ")),
                    claimed(&|c| flag(c.slower)),
                    claimed(&|c| flag(c.unchanged)),
                    claimed(&|c| c.hardware.join(", ")),
                    claimed(&|c| flag(c.benchmark)),
                    claimed(&|c| flag(c.tests)),
                    change
                        .rungs
                        .as_ref()
                        .map(|r| r.tag.clone())
                        .unwrap_or_default(),
                    change
                        .rungs
                        .as_ref()
                        .map(|r| r.line.clone())
                        .unwrap_or_default(),
                    change
                        .rungs
                        .as_ref()
                        .map(|r| r.gist.clone())
                        .unwrap_or_default(),
                    change
                        .rungs
                        .as_ref()
                        .map(|r| r.summary.clone())
                        .unwrap_or_default(),
                ],
            );
        }
    }
    out
}

/// Writes one CSV record. A field containing a comma, quote or line break
/// is quoted, with its quotes doubled, and the record ends in CRLF, as RFC
/// 4180 specifies. A field a spreadsheet would read as a formula (a title
/// starting with `=`, for example) gets a leading `'`, which spreadsheets
/// take to mean "this is text".
fn record(out: &mut String, fields: impl IntoIterator<Item = String>) {
    for (i, field) in fields.into_iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        let mut field = ascii(&field);
        if field.starts_with(['=', '+', '-', '@', '\t', '\r']) {
            field.insert(0, '\'');
        }
        if field.contains([',', '"', '\n', '\r']) {
            out.push('"');
            out.push_str(&field.replace('"', "\"\""));
            out.push('"');
        } else {
            out.push_str(&field);
        }
    }
    out.push_str("\r\n");
}

/// The unclaimed issues as CSV, most wanted first: one row per open issue
/// that no open change fixes, with the open changes that mention it and
/// the open issues its title is like.
pub fn unclaimed_csv(report: &Report) -> String {
    let mut out = String::new();
    record(
        &mut out,
        [
            "number",
            "title",
            "url",
            "author",
            "created_at",
            "updated_at",
            "thumbs_up",
            "comments",
            "labels",
            "topics",
            "mentioned_by",
            "alike",
            "quiet_days",
            "question",
            "may_close",
            "tag",
            "line",
            "gist",
            "summary",
        ]
        .iter()
        .map(|c| c.to_string()),
    );
    for issue in &report.unclaimed {
        let alike: Vec<String> = issue
            .alike
            .iter()
            .map(|a| {
                format!(
                    "#{} ({}{})",
                    a.number,
                    a.words.join(", "),
                    if a.fixed { ", has a fix" } else { "" }
                )
            })
            .collect();
        record(
            &mut out,
            [
                issue.number.to_string(),
                issue.title.clone(),
                issue.url.clone(),
                issue.author.clone().unwrap_or_default(),
                issue.created_at.to_string(),
                issue.updated_at.to_string(),
                issue.votes.to_string(),
                issue.comments.to_string(),
                issue.labels.join(", "),
                issue.topics.join(", "),
                numbered(&issue.mentioned_by),
                alike.join("; "),
                issue.quiet_days.to_string(),
                if issue.question { "yes" } else { "no" }.to_string(),
                issue.may_close.join(", "),
                issue
                    .rungs
                    .as_ref()
                    .map(|r| r.tag.clone())
                    .unwrap_or_default(),
                issue
                    .rungs
                    .as_ref()
                    .map(|r| r.line.clone())
                    .unwrap_or_default(),
                issue
                    .rungs
                    .as_ref()
                    .map(|r| r.gist.clone())
                    .unwrap_or_default(),
                issue
                    .rungs
                    .as_ref()
                    .map(|r| r.summary.clone())
                    .unwrap_or_default(),
            ],
        );
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fields_are_quoted_only_when_they_must_be() {
        let mut out = String::new();
        record(
            &mut out,
            ["plain", "a, b", "say \"hi\"", "two\nlines", ""].map(String::from),
        );
        assert_eq!(out, "plain,\"a, b\",\"say \"\"hi\"\"\",\"two\nlines\",\r\n");
    }

    #[test]
    fn a_field_a_spreadsheet_would_evaluate_is_kept_as_text() {
        let mut out = String::new();
        record(
            &mut out,
            [
                "=HYPERLINK(\"x\",\"y\")",
                "+1",
                "-fix",
                "@sum",
                "\tx",
                "a=b",
                "#3 +1",
            ]
            .map(String::from),
        );
        assert_eq!(
            out,
            "\"'=HYPERLINK(\"\"x\"\",\"\"y\"\")\",'+1,'-fix,'@sum,'\tx,a=b,#3 +1\r\n"
        );
    }

    #[test]
    fn a_line_break_inside_a_field_is_kept_and_quoted() {
        let mut out = String::new();
        record(&mut out, ["first\r\nsecond".to_string()]);
        assert_eq!(out, "\"first\r\nsecond\"\r\n");
    }

    #[test]
    fn non_ascii_text_is_spelled_in_ascii() {
        assert_eq!(
            ascii(
                "\u{2060}fix(core): cache \u{2014} INT8 {-1, 0, +1}\u{2026} 2\u{00d7} \u{4f60}\u{2060}"
            ),
            "fix(core): cache - INT8 {-1, 0, +1}... 2x ?"
        );
    }
}
