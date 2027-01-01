//! The report as a single HTML page with tabs: an overview with counts per
//! topic, the review order, merge plans, principle checks, the work graph,
//! duplicates, stacks, the reach map, issues with pending fixes, dependency
//! bumps and repeated code. A topic filter applies to every tab.
//!
//! Tables are rendered here and work without JavaScript; they carry every
//! component of each score, so screen readers get the same information as
//! the graphical views. Without JavaScript the tabs render as one long
//! page. A script in the page draws the graphical views from JSON data,
//! also in the page, so the page needs no server and opens from disk.
//! Text from GitHub is escaped and non-ASCII characters become character
//! references, so the page is pure ASCII.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt::Write as _;

use super::text::{
    compared_with, describe_also, describe_bump, describe_claims, describe_classes,
    describe_closed, describe_duplicate, describe_edits, describe_first, describe_fix,
    describe_fixes, describe_hours, describe_landed, describe_piece_copying, describe_radius,
    describe_reasons, describe_shared, describe_stack, describe_too_large, describe_topics,
    describe_waiting, landings_once, review_time, short, why_duplicate,
};
use super::{BumpReport, BumpedDependency, ChangeReport, IssueReport, MayClose, Report, numbered};
use crate::checks::{self, Check, LandedBump};
use crate::config::PlanKind;
use crate::conflicts::Conflict;
use crate::fixes::How;
use crate::fork::{BuildBreak, BuiltPlan};
use crate::manifest::Landing;
use crate::order::Lane;
use crate::repeats::{self, Added, CodeCopy, Family, Piece, Repeats, Totals};
use crate::scores::Tier;
use crate::severity::Severity;
use crate::together::{self as plans, Plan};
use crate::topics;
use crate::views::Views;
use crate::workgraph::Stack;

use anyhow::Result;
use serde::Serialize;

/// The page's script. It draws the views from the `#views-data` JSON into
/// each tab's `#app-*` box, and runs the tabs, the topic filter and the
/// lane picker.
const SCRIPT: &str = include_str!("views.js");

/// What each lane is for, in a few words.
fn purpose(lane: Lane) -> &'static str {
    match lane {
        Lane::Fast => "Low risk. Review several at a sitting.",
        Lane::Standard => "Medium risk, and low-risk changes that need a review of their own.",
        Lane::Careful => "High risk: careful files, or many end points at once.",
        Lane::Waiting => "Not ready: waiting on the author, another pull request or a decision.",
    }
}

/// Whether the page shows a waiting lane in addition to the three risk lanes.
fn has_waiting_lane(report: &Report) -> bool {
    report.lanes_shown().contains(&Lane::Waiting)
}

/// A sentence saying what sends a pull request to the waiting lane, or an
/// empty string if the target has no waiting rule.
fn waiting_rule(report: &Report) -> String {
    describe_waiting(&report.rules.waiting).map_or_else(String::new, |rule| {
        format!(
            " {} isn't ready for review, so it goes to the waiting lane regardless of risk.",
            capitalized(&rule)
        )
    })
}

/// The page's tabs, as id and name. The bar shows the first [`MAIN_TABS`]
/// and folds the rest into a menu. Some tabs show a count of what they
/// list beside the name (see `html`).
const TABS: &[(&str, &str)] = &[
    ("overview", "Overview"),
    ("review", "Review order"),
    ("together", "Merge together"),
    ("reach", "Reach map"),
    ("unclaimed", "Unclaimed issues"),
    ("may-close", "May close"),
    ("checks", "Checks"),
    ("graph", "Work graph"),
    ("duplicates", "Duplicates"),
    ("stacks", "Stacks"),
    ("issues", "Issues"),
    ("dependencies", "Dependencies"),
    ("repeats", "Repeated code"),
];

/// How many of [`TABS`] the bar always shows.
const MAIN_TABS: usize = 5;

pub fn html(report: &Report, views: &Views) -> Result<String> {
    let mut out = String::new();
    let repo = esc(&report.repository);
    let _ = write!(
        out,
        "<!doctype html>\n<html lang=\"en\">\n<head>\n<meta charset=\"utf-8\">\n\
         <meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\n\
         <title>{repo} review order</title>\n<style>\n{STYLE}{}</style>\n</head>\n<body>\n",
        help_style()
    );
    let mut facts = format!(
        "Compared with <code>{}</code> (<code>{}</code>)",
        esc(&report.rev),
        esc(report.short_commit())
    );
    if let Some(synced) = report.synced_at {
        let _ = write!(
            facts,
            "; snapshot updated {} UTC",
            synced.strftime("%Y-%m-%d %H:%M")
        );
    }
    let _ = writeln!(
        out,
        "<header class=\"top\">\n<div class=\"head\">\n\
         <h1><a href=\"https://github.com/{repo}/pulls\">{repo}</a></h1>\n\
         <p class=\"lead\">{}</p>\n</div>\n{}<p class=\"stamp\">{facts}.</p>\n</header>",
        lead(report),
        report
            .about
            .as_deref()
            .map(|about| format!("<p class=\"about\">{}</p>\n", esc(about.trim())))
            .unwrap_or_default()
    );
    let counts: BTreeMap<&str, usize> = [
        ("review", report.changes.len()),
        (
            "checks",
            report.changes.iter().map(|c| c.checks.len()).sum(),
        ),
        ("duplicates", report.clusters.len()),
        ("stacks", report.series.len()),
        ("issues", report.issues.len()),
        ("unclaimed", report.unclaimed.len()),
        (
            "may-close",
            report
                .changes
                .iter()
                .filter(|c| c.may_close.is_some())
                .count(),
        ),
        ("dependencies", report.bumped.len()),
        ("repeats", report.repeats.pieces.len()),
    ]
    .into();
    let _ = writeln!(
        out,
        "<div class=\"bar\">\n<div class=\"bar-in\">\n<nav class=\"tabs\" aria-label=\"Report\">"
    );
    for (i, (id, name)) in TABS.iter().enumerate() {
        if i == MAIN_TABS {
            let _ = writeln!(
                out,
                "<details class=\"more\"><summary>More</summary>\n<div class=\"menu\">"
            );
        }
        let count = counts
            .get(id)
            .map(|n| format!(" <span class=\"count\">{n}</span>"))
            .unwrap_or_default();
        let _ = writeln!(out, "<a href=\"#{id}\">{name}{count}</a>");
    }
    let _ = writeln!(
        out,
        "</div>\n</details>\n</nav>\n<div id=\"controls\" hidden></div>\n</div>\n</div>\n<main>"
    );
    help(&mut out, report);
    overview(&mut out, report);
    let _ = writeln!(
        out,
        "<section id=\"review\" class=\"tab\">\n<h2 class=\"hide\">Review order</h2>\n\
         <div id=\"lanes\"></div>\n<div id=\"app-review\" class=\"app\" hidden></div>\n\
         <noscript><p>The review order needs JavaScript. The file <code>report.csv</code> beside \
         this page has the same rows.</p></noscript>\n</section>"
    );
    together(&mut out, report);
    view(
        &mut out,
        "reach",
        "Reach map",
        &format!(
            "The code's end points{} by directory. For the chosen pull request, + marks those it \
             adds, ~ those it edits, and &gt; those that use its code.",
            kinds(report, "and"),
        ),
    );
    unclaimed(&mut out, report);
    may_close(&mut out, report);
    principles(&mut out, report);
    view(
        &mut out,
        "graph",
        "Work graph",
        "Pull requests connected by stacks, fixes and duplicates, largest groups first. Solid \
         arrows run from a base to the pull request stacked on it, dashed ones to an issue it \
         fixes, and dotted boxes hold a cluster of duplicates. Click a node to choose it, or a \
         dashed one to expand it.",
    );
    let _ = writeln!(
        out,
        "<section id=\"duplicates\" class=\"tab\">\n<h2>Duplicates</h2>\n<p class=\"intro\">Pull \
         requests that look like the same work, and the files they change in common: a Venn \
         diagram for two or three, an UpSet plot for more. Usually only one in a cluster should \
         be kept.</p>\n\
         <div id=\"app-duplicates\" class=\"app\" hidden></div>"
    );
    clusters(&mut out, report);
    let _ = writeln!(out, "</section>");
    let _ = writeln!(
        out,
        "<section id=\"stacks\" class=\"tab\">\n<h2>Stacks</h2>\n<p class=\"intro\">Every pull \
         request once, by lane in review order, under the pull request it is stacked on; review \
         the base first.</p>\n\
         <div id=\"app-stacks\" class=\"app\" hidden></div>"
    );
    stacks(&mut out, report);
    let _ = writeln!(out, "</section>");
    issues(&mut out, report);
    dependencies(&mut out, report);
    repeats(&mut out, report);
    let _ = writeln!(
        out,
        "</main>\n<div id=\"tip\" role=\"tooltip\" hidden></div>\n\
         <script type=\"application/json\" id=\"views-data\">{}</script>\n\
         <script type=\"application/json\" id=\"rows-data\">{}</script>\n\
         <script>\n{SCRIPT}</script>\n</body>\n</html>",
        views.script_json()?,
        crate::views::script_json(&rows(report))?
    );
    Ok(out)
}

/// The line under the page's heading: how many pull requests are open
/// and how many of them wait for review.
fn lead(report: &Report) -> String {
    let open = report.changes.len();
    let split = if has_waiting_lane(report) {
        let waiting = report
            .changes
            .iter()
            .filter(|c| c.lane == Lane::Waiting)
            .count();
        format!(
            "{} waiting for review, {} waiting on their authors or other work",
            thousands(open - waiting),
            thousands(waiting)
        )
    } else {
        match report.changes.iter().filter(|c| c.draft).count() {
            0 => "all ready for review".to_string(),
            drafts => format!(
                "{} ready for review, {} draft{}",
                thousands(open - drafts),
                thousands(drafts),
                plural(drafts)
            ),
        }
    };
    format!(
        "<strong>{} open pull request{}</strong>: {split}.",
        thousands(open),
        plural(open)
    )
}

/// `3,032`: a count with its thousands separated.
fn thousands(n: usize) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, digit) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(digit);
    }
    out
}

/// The target's end point kinds as its config names them, in parentheses,
/// with `last` before the final one: " (backends, examples and models)".
/// Empty if the target has none.
fn kinds(report: &Report, last: &str) -> String {
    let names: Vec<String> = report.endpoints.keys().map(|kind| esc(kind)).collect();
    match names.as_slice() {
        [] => String::new(),
        [one] => format!(" ({one})"),
        [rest @ .., end] => format!(" ({} {last} {end})", rest.join(", ")),
    }
}

/// A tab the script draws.
fn view(out: &mut String, id: &str, name: &str, intro: &str) {
    let _ = writeln!(
        out,
        "<section id=\"{id}\" class=\"tab\">\n<h2>{name}</h2>\n<p class=\"intro\">{intro}</p>\n\
         <noscript><p>This view needs JavaScript.</p>\
         </noscript>\n<div id=\"app-{id}\" class=\"app\" hidden></div>\n</section>"
    );
}

/// The topics an element is shown under, for the filter.
fn topics_attr<'a>(names: impl IntoIterator<Item = &'a str>) -> String {
    tags("data-topics", names)
}

/// ` data-topics="a b"`: names as an HTML attribute, each once, in sorted
/// order.
fn tags<'a>(attribute: &str, names: impl IntoIterator<Item = &'a str>) -> String {
    let names: std::collections::BTreeSet<&str> = names.into_iter().collect();
    let names: Vec<&str> = names.into_iter().collect();
    format!(" {attribute}=\"{}\"", esc(&names.join(" ")))
}

/// `1 issue`, `3 issues`.
fn counted(n: usize, noun: &str) -> String {
    format!("{n} {noun}{}", plural(n))
}

/// `1 family`, `3 families`: [`counted`] for a noun whose plural isn't
/// formed by adding `s`.
fn counted_as(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

fn change_topics(report: &Report, numbers: &[u64]) -> String {
    topics_attr(
        numbers
            .iter()
            .filter_map(|n| report.change(*n))
            .flat_map(|c| c.topics.iter().map(|t| t.name.as_str())),
    )
}

/// The overview: the first pull requests of each review lane, each with
/// why it is there, then the lanes' merge plans, whom to ask to split
/// their work and what may close; the topics and the counts are folded.
fn overview(out: &mut String, report: &Report) {
    let _ = writeln!(
        out,
        "<section id=\"overview\" class=\"tab\">\n<h2 class=\"hide\">Overview</h2>\n\
         <div class=\"home\">\n<div class=\"first\">\n<h3>Review first</h3>"
    );
    for lane in Lane::REVIEW {
        let numbers = report.lanes.get(&lane).map_or(&[][..], Vec::as_slice);
        let name = lane.name();
        let _ = writeln!(
            out,
            "<div class=\"lane-top\">\n<h4><a href=\"#lane-{name}\">{} lane</a> {} \
             <small>{}</small></h4>",
            capitalized(name),
            tally(report, numbers),
            purpose(lane)
        );
        todo_list(out, report, numbers, NEXT, |change| {
            let mut why = why_line(report, change);
            // The review time follows what it fixes and what it reaches.
            let at = usize::from(change.fix.is_some())
                + usize::from(reach_words(report, change).is_some());
            why.insert(at.min(why.len()), review_time(&change.size));
            why.join(" \u{b7} ")
        });
        let _ = writeln!(
            out,
            "<p class=\"more\"><a href=\"#lane-{name}\">The whole lane</a></p>\n</div>"
        );
    }
    let _ = writeln!(out, "</div>\n<div class=\"side\">");
    suites(out, report);
    todo(out, report);
    let _ = writeln!(out, "</div>\n</div>");
    if !report.warnings.is_empty() {
        let _ = writeln!(out, "<ul class=\"warnings\">");
        for warning in &report.warnings {
            let _ = writeln!(out, "<li>Warning: {}</li>", esc(warning));
        }
        let _ = writeln!(out, "</ul>");
    }
    let _ = writeln!(
        out,
        "<details class=\"fold\">\n<summary><h3>Topics</h3></summary>\n<p class=\"intro\">Choose a \
         topic to limit every tab to its work.</p>"
    );
    // Topics with the most pull requests come first, each followed by its
    // subtopics, also in that order.
    let by_count =
        |t: &&super::TopicCount| (std::cmp::Reverse(t.changes), std::cmp::Reverse(t.issues));
    let mut top: Vec<_> = report
        .topics
        .iter()
        .filter(|t| topics::parent(&t.name).is_none())
        .collect();
    top.sort_by_key(by_count);
    let mut topics = Vec::new();
    for topic in top {
        topics.push(topic);
        let mut subtopics: Vec<_> = report
            .topics
            .iter()
            .filter(|t| topics::parent(&t.name) == Some(topic.name.as_str()))
            .collect();
        subtopics.sort_by_key(by_count);
        topics.extend(subtopics);
    }
    let most = topics.iter().map(|t| t.changes).max().unwrap_or(0).max(1);
    let _ = writeln!(
        out,
        "<div class=\"scroll\"><table class=\"topics\">\n<thead><tr><th scope=\"col\">Topic</th>\
         <th scope=\"col\">Pull requests</th><th scope=\"col\">Issues with a fix</th>\
         <th scope=\"col\">Unclaimed issues</th></tr></thead>\n<tbody>"
    );
    for topic in &topics {
        let name = esc(&topic.name);
        // A subtopic is listed under its topic by the part of its name
        // after the slash.
        let (class, shown) = match topic.name.rsplit_once('/') {
            Some((_, sub)) => (" class=\"sub\"", esc(sub)),
            None => ("", name.clone()),
        };
        // A bar is at least a pixel wide, so a topic with a single pull
        // request still shows one; a topic with only issues shows none.
        let bar = if topic.changes > 0 {
            format!(
                "<span class=\"bar-fill\" style=\"width: {}px\"></span>",
                (160 * topic.changes / most).max(1)
            )
        } else {
            String::new()
        };
        let _ = writeln!(
            out,
            "<tr{class}><th scope=\"row\"><a href=\"#tab=review&amp;topic={name}\" \
             data-topic=\"{name}\">{shown}</a></th><td>{bar}{}</td><td>{}</td><td>{}</td></tr>",
            topic.changes, topic.issues, topic.unclaimed
        );
    }
    let _ = writeln!(
        out,
        "<tr class=\"none\"><th scope=\"row\">no topic</th><td>{}</td><td>{}</td><td>{}</td></tr>\n\
         </tbody>\n</table></div>\n<p class=\"note\">A pull request can have several topics, and \
         also inherits those of the issues it fixes; an unclaimed issue, one with no fix in any \
         open pull request, counts under its own. A subtopic's work counts toward its parent \
         too.</p>\n</details>\n<details class=\"fold\">\n<summary><h3>Counts</h3></summary>",
        report.no_topic.changes, report.no_topic.issues, report.no_topic.unclaimed
    );
    summary(out, report);
    let _ = writeln!(out, "</details>\n</section>");
}

/// How many pull requests each list on the overview shows: the first
/// ones, of the chosen topic if there is one.
const NEXT: usize = 3;
const ASK: usize = 3;

/// The checks that suggest asking an author to split a pull request.
const SPLIT: &[&str] = &["too-large", "edits-others"];

/// The overview's lists of whom to ask to split their work, and what may
/// close, each with its first few in review order.
fn todo(out: &mut String, report: &Report) {
    let split = breaking(report, SPLIT);
    let _ = writeln!(
        out,
        "<div class=\"box\">\n<h3>Ask the authors to split {}</h3>\n<p class=\"hint\">Too large \
         for one review, or adds an end point while editing others.</p>",
        tally(report, &split)
    );
    todo_list(out, report, &split, ASK, |change| {
        let mut why = vec![format!(
            "{} lane, place {}",
            change.lane.name(),
            change.rank
        )];
        for check in &change.checks {
            match check {
                Check::TooLarge {
                    effective, hours, ..
                } => why.push(format!(
                    "{}, about {}",
                    effective_lines(*effective),
                    describe_hours(*hours)
                )),
                Check::EditsOthers { adds, edits } => why.push(describe_edits(adds, edits)),
                _ => {}
            }
        }
        why.join(" \u{b7} ")
    });
    let _ = writeln!(
        out,
        "<p class=\"more\">All, with the evidence: <a href=\"#check-too-large\">too large</a>, \
         <a href=\"#check-edits-others\">adds an end point and edits others</a></p>\n</div>"
    );
    let close = closing(report);
    let _ = writeln!(
        out,
        "<div class=\"box\">\n<h3>May close {}</h3>\n<p class=\"hint\">Done already, the same \
         work as an earlier one, in a plan's way, abandoned, or unrequested and left. A person \
         decides.</p>",
        tally(report, &close)
    );
    todo_list(out, report, &close, ASK, |change| {
        format!(
            "{} lane, place {} \u{b7} {}",
            change.lane.name(),
            change.rank,
            closing_why(report, change)
        )
    });
    let _ = writeln!(
        out,
        "<p class=\"more\"><a href=\"#may-close\">All, by reason</a></p>\n</div>"
    );
    wanted(out, report);
}

/// The overview's list of the most wanted unclaimed issues: open issues
/// with no fix in any open pull request, the first few by thumbs-up.
fn wanted(out: &mut String, report: &Report) {
    let mut of_topic: BTreeMap<&str, usize> = BTreeMap::new();
    for issue in &report.unclaimed {
        for topic in &issue.topics {
            *of_topic.entry(topic.as_str()).or_default() += 1;
        }
    }
    let by: Vec<String> = of_topic
        .iter()
        .map(|(name, count)| format!("{name}={count}"))
        .collect();
    let _ = writeln!(
        out,
        "<div class=\"box\">\n<h3><a href=\"#unclaimed\">Wanted, with no fix</a> <span \
         class=\"tally\" data-all=\"{0}\" data-by-topic=\"{1}\">{0}</span></h3>\n<p \
         class=\"hint\">Open issues that no open pull request fixes, the most thumbs-up \
         first.</p>\n<ul class=\"todo-list\" data-first=\"{ASK}\">",
        report.unclaimed.len(),
        esc(&by.join(" "))
    );
    let mut shown = 0;
    let mut of_topic: BTreeMap<&str, usize> = BTreeMap::new();
    for issue in &report.unclaimed {
        let mut keep = shown < ASK;
        for topic in &issue.topics {
            let count = of_topic.entry(topic.as_str()).or_default();
            keep |= *count < ASK;
            *count += 1;
        }
        if !keep {
            continue;
        }
        let hidden = if shown < ASK { "" } else { " hidden" };
        shown += 1;
        let mut why = vec![
            match issue.votes {
                0 => "no thumbs-up".to_string(),
                n => format!("{n} thumbs-up"),
            },
            counted(issue.comments as usize, "comment"),
        ];
        if !issue.mentioned_by.is_empty() {
            why.push(format!("mentioned by {}", numbered(&issue.mentioned_by)));
        }
        let why = esc(&why.join(" \u{b7} "));
        let text = headline(
            "issue",
            issue.number,
            &issue.title,
            issue.rungs.as_ref(),
            issue.unwritten,
        );
        let _ = writeln!(
            out,
            "<li{}{hidden}><a class=\"title\" href=\"#issue-{}\">#{} {}</a>\
             <small title=\"{why}\">{why}</small></li>",
            topics_attr(issue.topics.iter().map(String::as_str)),
            issue.number,
            issue.number,
            text,
        );
    }
    let empty = if report.unclaimed.is_empty() {
        ""
    } else {
        " hidden"
    };
    let _ = writeln!(
        out,
        "<li class=\"empty\"{empty}>None.</li>\n</ul>\n<p class=\"more\"><a \
         href=\"#unclaimed\">All of them</a>, by thumbs-up, comments or age</p>\n</div>"
    );
}

/// `1 effective line`, `under 1 effective line`, `59 effective lines`.
fn effective_lines(effective: f64) -> String {
    if effective > 0.0 && effective < 0.5 {
        "under 1 effective line".to_string()
    } else {
        counted(effective.round() as usize, "effective line")
    }
}

/// The reasons a pull request may close, strongest first, each with its
/// heading and what it means.
const CLOSING: &[(&str, &str, &str)] = &[
    (
        "superseded",
        "Done already",
        "Already on the revision, bumping what it already has, or fixing an issue that is \
         closed.",
    ),
    (
        "duplicate",
        "The same work as an earlier one",
        "Duplicates open pull requests opened before it; usually one in a cluster is kept.",
    ),
    (
        "covered",
        "In the way of a plan",
        "Not a fix, it patches one model's own copy of what a plan below makes one shared \
         piece, and changes nothing shared. Better done once, in the plan.",
    ),
    (
        "abandoned",
        "Abandoned",
        "Not a fix, quiet for a year or more, no longer merges onto the revision, and no \
         votes.",
    ),
    (
        "unrequested",
        "Unrequested and left",
        "Not a fix, no votes, no issue it fixes, and quiet for six months or more. Ask the \
         author before closing; it may still be wanted.",
    ),
];

/// The pull requests that may close, strongest reason first, then in
/// review order.
fn closing(report: &Report) -> Vec<u64> {
    let strength = |c: &ChangeReport| {
        let name = c.may_close.as_ref().map_or("", |m| m.name());
        CLOSING.iter().position(|(n, _, _)| *n == name)
    };
    let mut changes: Vec<&ChangeReport> = (report.changes.iter())
        .filter(|c| c.may_close.is_some())
        .collect();
    changes.sort_by_key(|c| (strength(c), c.lane, c.rank));
    changes.iter().map(|c| c.number).collect()
}

/// Why `change` may close, in a few words with its evidence, as plain
/// text.
fn closing_why(report: &Report, change: &ChangeReport) -> String {
    let quiet = |days: i64| match days / 365 {
        0 => format!("quiet for {} months", days / 30),
        1 => "quiet for a year".to_string(),
        n => format!("quiet for {n} years"),
    };
    match &change.may_close {
        None => String::new(),
        Some(MayClose::Superseded { .. }) => {
            let mut why = Vec::new();
            for check in &change.checks {
                match check {
                    Check::AlreadyMerged {} => why.push(format!(
                        "merges cleanly onto {} and changes nothing there",
                        change.compared_with(&report.rev)
                    )),
                    Check::BumpLanded { bumps, landings } => {
                        why.push(describe_landed(bumps, landings))
                    }
                    Check::FixesClosed { issues } => {
                        for issue in issues {
                            why.push(format!(
                                "fixes #{}, {}",
                                issue.number,
                                describe_closed(report, change.number, issue)
                            ));
                        }
                    }
                    _ => {}
                }
            }
            why.join(" \u{b7} ")
        }
        Some(MayClose::Duplicate { earlier }) => {
            format!("same work as {}, opened earlier", numbered(earlier))
        }
        Some(MayClose::Covered { plan }) => {
            let model = (change.reach.get("models"))
                .and_then(|m| m.edited.first().or(m.added.first()))
                .map_or("one model", |path| {
                    path.rsplit('/')
                        .next()
                        .unwrap_or(path)
                        .trim_end_matches(".rs")
                });
            format!("patches {model} alone; plan #{plan} shares it")
        }
        Some(MayClose::Abandoned { quiet_days }) => format!(
            "{}, conflicts with {}, no votes",
            quiet(*quiet_days),
            report.rev
        ),
        Some(MayClose::Unrequested { quiet_days }) => {
            format!("{}, not a fix, no votes or issue", quiet(*quiet_days))
        }
    }
}

/// The tab of pull requests that may close, by reason.
fn may_close(out: &mut String, report: &Report) {
    let all = closing(report);
    let _ = writeln!(
        out,
        "<section id=\"may-close\" class=\"tab\">\n<h2>Pull requests that may close: \
         <span class=\"shown\">{}</span></h2>\n<p class=\"intro\">Open pull requests that look \
         done, duplicated, in a plan's way or left, each under the strongest reason that holds. \
         A fix is never listed for being quiet, unrequested or in a plan's way. This says where \
         to look first; a person decides.</p>",
        all.len()
    );
    for (name, heading, meaning) in CLOSING {
        let numbers: Vec<u64> = (all.iter().copied())
            .filter(|&n| {
                report
                    .change(n)
                    .and_then(|c| c.may_close.as_ref())
                    .is_some_and(|m| m.name() == *name)
            })
            .collect();
        let _ = writeln!(
            out,
            "<section id=\"close-{name}\" class=\"part\">\n<h3>{heading}: {}</h3>\n\
             <p class=\"note\">{meaning}</p>",
            tally(report, &numbers)
        );
        let _ = writeln!(out, "<ul class=\"close-list\">");
        for change in numbers.iter().filter_map(|n| report.change(*n)) {
            let draft = if change.draft {
                " <span class=\"tag\">draft</span>"
            } else {
                ""
            };
            let text = headline(
                "pr",
                change.number,
                &change.title,
                change.rungs.as_ref(),
                change.unwritten,
            );
            let _ = writeln!(
                out,
                "<li{}><a class=\"title\" href=\"#pr-{}\">#{} {}</a>{draft}\
                 <small>{} lane, place {} &#xb7; {}</small></li>",
                change_topics(report, &[change.number]),
                change.number,
                change.number,
                text,
                change.lane.name(),
                change.rank,
                esc(&closing_why(report, change))
            );
        }
        if numbers.is_empty() {
            let _ = writeln!(out, "<li class=\"empty\">None.</li>");
        }
        let _ = writeln!(out, "</ul>\n</section>");
    }
    plans(out, report);
    let _ = writeln!(out, "</section>");
}

/// The target's plans, each with the open pull requests it bears on.
fn plans(out: &mut String, report: &Report) {
    if report.plans.is_empty() {
        return;
    }
    let _ = writeln!(
        out,
        "<section id=\"project-plans\" class=\"part\">\n<h3>Plans</h3>\n<p class=\"note\">Issues \
         and pull requests that set out a larger change, from the target's config, and the open \
         work they bear on.</p>"
    );
    let repo = &report.repository;
    for plan in &report.plans {
        let (kind, means) = match plan.kind {
            PlanKind::Shared => (
                "one shared piece",
                "In its way: pull requests that patch one model's copy instead.",
            ),
            PlanKind::Revamp => (
                "a redesign",
                "Fixes in its scope, still wanted until it lands; none may close for it.",
            ),
            PlanKind::Alternatives => (
                "alternatives",
                "Each implements it; pick one to review, rather than closing any for it.",
            ),
        };
        let _ = writeln!(
            out,
            "<div class=\"project-plan\">\n<h4><a href=\"https://github.com/{repo}/issues/{0}\">#{0}</a> \
             {1} <small>{kind}, {2}</small></h4>\n<p class=\"note\">{means}</p>",
            plan.number,
            esc(&plan.name),
            tally(report, &plan.changes)
        );
        if let Some(said) = &plan.said {
            let _ = writeln!(out, "<blockquote>{}</blockquote>", esc(said));
        }
        let _ = writeln!(out, "<ul class=\"close-list\">");
        for change in plan.changes.iter().filter_map(|n| report.change(*n)) {
            let text = headline(
                "pr",
                change.number,
                &change.title,
                change.rungs.as_ref(),
                change.unwritten,
            );
            let _ = writeln!(
                out,
                "<li{}><a class=\"title\" href=\"#pr-{}\">#{} {}</a>\
                 <small>{} lane, place {}</small></li>",
                change_topics(report, &[change.number]),
                change.number,
                change.number,
                text,
                change.lane.name(),
                change.rank,
            );
        }
        if plan.changes.is_empty() {
            let _ = writeln!(out, "<li class=\"empty\">None.</li>");
        }
        let _ = writeln!(out, "</ul>\n</div>");
    }
    let _ = writeln!(out, "</section>");
}

/// The changes that break any of these checks, in review order.
fn breaking(report: &Report, names: &[&str]) -> Vec<u64> {
    let mut changes: Vec<&ChangeReport> = report
        .changes
        .iter()
        .filter(|c| c.checks.iter().any(|check| names.contains(&check.name())))
        .collect();
    changes.sort_by_key(|c| (c.lane, c.rank));
    changes.iter().map(|c| c.number).collect()
}

/// A list of the first `first` of `numbers`, each on two lines: its title,
/// linked to its row, and `why`, as plain text. It also contains, hidden,
/// the first `first` of each topic, so that under a topic filter the
/// script can show the first ones the filter leaves.
fn todo_list(
    out: &mut String,
    report: &Report,
    numbers: &[u64],
    first: usize,
    why: impl Fn(&ChangeReport) -> String,
) {
    let _ = writeln!(out, "<ul class=\"todo-list\" data-first=\"{first}\">");
    let mut shown = 0;
    let mut of_topic: BTreeMap<&str, usize> = BTreeMap::new();
    for change in numbers.iter().filter_map(|n| report.change(*n)) {
        let mut keep = shown < first;
        for topic in &change.topics {
            let count = of_topic.entry(topic.name.as_str()).or_default();
            keep |= *count < first;
            *count += 1;
        }
        if !keep {
            continue;
        }
        let hidden = if shown < first { "" } else { " hidden" };
        shown += 1;
        let draft = if change.draft {
            " <span class=\"tag\">draft</span>"
        } else {
            ""
        };
        let why = esc(&why(change));
        let text = headline(
            "pr",
            change.number,
            &change.title,
            change.rungs.as_ref(),
            change.unwritten,
        );
        let _ = writeln!(
            out,
            "<li{}{hidden}><a class=\"title\" href=\"#pr-{}\">#{} {}</a>{draft}\
             <small title=\"{why}\">{why}</small></li>",
            change_topics(report, &[change.number]),
            change.number,
            change.number,
            text,
        );
    }
    let empty = if numbers.is_empty() { "" } else { " hidden" };
    let _ = writeln!(out, "<li class=\"empty\"{empty}>None.</li>\n</ul>");
}

/// How many `numbers` there are, in all and for each topic. The script
/// shows the count for the chosen topic.
fn tally(report: &Report, numbers: &[u64]) -> String {
    let mut of_topic: BTreeMap<&str, usize> = BTreeMap::new();
    for change in numbers.iter().filter_map(|n| report.change(*n)) {
        for topic in &change.topics {
            *of_topic.entry(topic.name.as_str()).or_default() += 1;
        }
    }
    let by: Vec<String> = of_topic
        .iter()
        .map(|(name, count)| format!("{name}={count}"))
        .collect();
    format!(
        "<span class=\"tally\" data-all=\"{0}\" data-by-topic=\"{1}\">{0}</span>",
        numbers.len(),
        esc(&by.join(" "))
    )
}

fn summary(out: &mut String, report: &Report) {
    let in_lane = |lane: Lane| report.lanes.get(&lane).map_or(0, Vec::len);
    let lanes: Vec<String> = report
        .lanes_shown()
        .iter()
        .map(|&lane| {
            format!(
                "<a href=\"#lane-{0}\">{0} {1}</a>",
                lane.name(),
                in_lane(lane)
            )
        })
        .collect();
    let mut tiers: BTreeMap<Tier, usize> = BTreeMap::new();
    for change in &report.changes {
        *tiers.entry(change.risk.tier).or_default() += 1;
    }
    let lowered = report.changes.iter().filter(|c| c.risk.lowered).count();
    let tiers: Vec<String> = tiers
        .iter()
        .rev()
        .map(|(tier, count)| match tier {
            Tier::Medium if lowered > 0 => {
                format!("medium {count} ({lowered} lowered from high)")
            }
            tier => format!("{} {count}", tier.name()),
        })
        .collect();
    // A change can fix several issues, so each change counts once.
    let fixing: BTreeSet<u64> = report
        .issues
        .iter()
        .flat_map(|i| i.fixed_by.iter().map(|(number, _)| *number))
        .collect();
    let inheriting = report
        .changes
        .iter()
        .filter(|c| c.votes.inherited() > 0)
        .count();
    let endpoints: Vec<String> = report
        .endpoints
        .iter()
        .map(|(kind, count)| format!("{} {count}", esc(kind)))
        .collect();
    let broken: Vec<String> = checks::NAMES
        .iter()
        .map(|name| {
            let n = report
                .changes
                .iter()
                .filter(|c| c.checks.iter().any(|check| check.name() == *name))
                .count();
            format!("<a href=\"#check-{name}\">{}</a> {n}", checks::title(name))
        })
        .collect();
    // The tab's badge counts broken checks, and a pull request can break
    // several, so the line gives both counts.
    let breaking = counted(
        report
            .changes
            .iter()
            .filter(|c| !c.checks.is_empty())
            .count(),
        "pull request",
    );
    let broken_all = counted(
        report.changes.iter().map(|c| c.checks.len()).sum(),
        "principle check",
    );
    let wanted_count = report.unclaimed.iter().filter(|i| i.votes > 0).count();
    let inherit = match inheriting {
        1 => "1 pull request inherits votes from the issues it fixes".to_string(),
        n => format!("{n} pull requests inherit votes from the issues they fix"),
    };
    let _ = writeln!(
        out,
        "<ul class=\"summary\">\n\
         <li>Lanes: {}</li>\n\
         <li>Risk: {}</li>\n\
         <li><a href=\"#checks\">{broken_all} broken</a> by {breaking}: {}</li>\n\
         <li><a href=\"#issues\">{}</a> ({}) {} a fix waiting on merge, in {}; {inherit}</li>\n\
         <li><a href=\"#unclaimed\">{}</a> {} no fix in any open pull request; {} of them {} \
         thumbs-up, and {} may close without a change</li>\n\
         <li><a href=\"#dependencies\">{} bumped</a>, {} of them by several pull \
         requests</li>\n\
         <li><a href=\"#stacks\">{} in {} series</a>; <a href=\"#duplicates\">{} in {}</a>; \
         {}, among {} compared</li>\n\
         <li>{}</li>\n\
         <li>End points: {}</li>\n</ul>",
        lanes.join(", "),
        tiers.join(", "),
        broken.join(", "),
        counted(report.issues.len(), "open issue"),
        counted(report.problems.len(), "problem"),
        if report.issues.len() == 1 {
            "has"
        } else {
            "have"
        },
        counted(fixing.len(), "pull request"),
        counted(report.unclaimed.len(), "open issue"),
        if report.unclaimed.len() == 1 {
            "has"
        } else {
            "have"
        },
        wanted_count,
        if wanted_count == 1 { "has" } else { "have" },
        report
            .unclaimed
            .iter()
            .filter(|i| !i.may_close.is_empty())
            .count(),
        counted_as(report.bumped.len(), "dependency", "dependencies"),
        report.bumped.iter().filter(|b| b.changes.len() > 1).count(),
        counted(report.stacks.len(), "stack"),
        report.series.len(),
        counted(report.duplicates.len(), "duplicate pair"),
        counted(report.clusters.len(), "cluster"),
        counted(report.overlaps.len(), "overlapping pair"),
        counted(report.compared, "pull request"),
        by_class(&report.repeats, |totals, class| {
            format!(
                "<a href=\"#repeats\">{}</a>{}, which would replace {}; open pull requests edit {}",
                counted_as(
                    totals.pieces,
                    "piece of repeated code",
                    "pieces of repeated code"
                ),
                match class {
                    Some(class) => format!(
                        " {}: {}",
                        within(class),
                        counted_as(totals.families, "family of copies", "families of copies")
                    ),
                    None => format!(
                        " in {}",
                        counted_as(totals.families, "family of copies", "families of copies")
                    ),
                },
                counted(totals.replaced, "line"),
                counted_as(totals.edited, "family", "families")
            )
        }),
        endpoints.join(", ")
    );
}

/// A piece's note: `7 families, 68 copies in 39 files; one shared version
/// per family would replace 995 lines.`, and what open pull requests do to
/// its copies.
fn piece_note(piece: &Piece) -> String {
    format!(
        "{}, {} copies in {}; one shared version per family would replace {} lines.{}",
        counted_as(piece.families.len(), "family", "families"),
        piece.copies(),
        counted(piece.files(), "file"),
        piece.replaced(),
        match describe_piece_copying(piece) {
            Some(copying) => format!(" {copying}."),
            None => String::new(),
        }
    )
}

/// The key a class has in the page's filter of repeated code: its kind of
/// end point, or `(outside)` for families with no copy in one. Kinds are
/// TOML keys, which can't contain parentheses unless quoted.
fn class_key(class: Option<&str>) -> &str {
    class.unwrap_or("(outside)")
}

/// A class of repeated code: `models`, `outside every end point`.
fn class_name(class: Option<&str>) -> String {
    match class {
        Some(kind) => esc(kind),
        None => "outside every end point".to_string(),
    }
}

/// Where a class of repeated code is: `in models`, `outside every end
/// point`.
fn within(class: Option<&str>) -> String {
    match class {
        Some(_) => format!("in {}", class_name(class)),
        None => class_name(class),
    }
}

/// The filter of end points on the repeated-code tab: all of the code, or
/// one class, each with its number of families. Nothing when there are
/// fewer than two classes.
fn pick_class(repeats: &Repeats) -> String {
    if repeats.classes.len() < 2 {
        return String::new();
    }
    let options: String = (repeats.classes.iter())
        .map(|totals| {
            let class = totals.class.as_deref();
            format!(
                "<option value=\"{}\">{} ({})</option>",
                esc(class_key(class)),
                class_name(class),
                counted_as(totals.families, "family", "families")
            )
        })
        .collect();
    format!(
        "\n<p class=\"pick-class\"><label>End points: <select id=\"repeat-class\" \
         autocomplete=\"off\"><option value=\"\">all ({})</option>{options}</select></label></p>",
        counted_as(repeats.totals(|_| true).families, "family", "families")
    )
}

/// `say` of all the repeated code, then of each class, each in a span the
/// page's filter of repeated code shows when its class is chosen: the
/// first when none is. Only the first when there are fewer than two
/// classes, since there is nothing to choose.
fn by_class(repeats: &Repeats, say: impl Fn(&Totals, Option<Option<&str>>) -> String) -> String {
    let all = say(&repeats.totals(|_| true), None);
    if repeats.classes.len() < 2 {
        return all;
    }
    let mut out = format!("<span data-class-totals=\"\">{all}</span>");
    for totals in &repeats.classes {
        let class = totals.class.as_deref();
        let _ = write!(
            out,
            "<span data-class-totals=\"{}\" class=\"off-class\">{}</span>",
            esc(class_key(class)),
            say(totals, Some(class))
        );
    }
    out
}

/// The rows of the review order, for the page's script to draw: for each
/// change, the line of why it is where it is, its review time, its blast
/// radius, and its details, which the script shows when the row is opened.
#[derive(Serialize)]
struct Rows<'a> {
    /// How many end points the blast radius is out of, and what they are.
    of: usize,
    noun: String,
    /// What each lane is for.
    purpose: BTreeMap<&'static str, &'static str>,
    rows: BTreeMap<u64, Row>,
    /// The files and items that `overlaps` names, each once.
    names: Vec<&'a str>,
    /// Each pair of pull requests that change the same items, which a
    /// row's details list when opened: the two numbers and, for each file,
    /// its name, its first few items and how many more there are, by their
    /// place in `names`. A large project has many of these, and each is
    /// kept once rather than in the details of both of its pull requests.
    overlaps: Vec<(u64, u64, Vec<SharedFile>)>,
}

/// A file two pull requests both change: its name, its first few items
/// and how many more there are, by their place in [`Rows::names`].
type SharedFile = (usize, Vec<usize>, usize);

#[derive(Serialize)]
struct Row {
    /// Why it is where it is, in a few short parts: see [`why_line`].
    why: Vec<String>,
    /// Its estimated review time, as the details give it: `3 min`.
    time: String,
    /// Its blast radius: the end points it edits plus those it reaches.
    radius: usize,
    /// Its reach in words: see [`reach_words`].
    #[serde(skip_serializing_if = "Option::is_none")]
    reach: Option<String>,
    /// The row's details as HTML, with every text from the source escaped.
    detail: String,
}

fn rows(report: &Report) -> Rows<'_> {
    let mut names = Vec::new();
    let mut known: HashMap<&str, usize> = HashMap::new();
    let mut name = |text| {
        *known.entry(text).or_insert_with(|| {
            names.push(text);
            names.len() - 1
        })
    };
    let overlaps = (report.overlaps.iter())
        .map(|overlap| {
            let mut by_file: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
            for item in &overlap.items {
                by_file.entry(&item.path).or_default().push(&item.item);
            }
            let files = (by_file.into_iter())
                .map(|(path, items)| {
                    let shown = items.iter().take(SHOWN_ITEMS).map(|i| name(i)).collect();
                    (name(path), shown, items.len().saturating_sub(SHOWN_ITEMS))
                })
                .collect();
            (overlap.pair.0, overlap.pair.1, files)
        })
        .collect();
    Rows {
        names,
        overlaps,
        of: report.endpoints.values().sum(),
        noun: endpoint_noun(report).to_string(),
        purpose: report
            .lanes_shown()
            .into_iter()
            .map(|lane| (lane.name(), purpose(lane)))
            .collect(),
        rows: report
            .changes
            .iter()
            .map(|change| {
                let row = Row {
                    why: why_line(report, change),
                    time: review_time(&change.size),
                    radius: change.radius(),
                    reach: reach_words(report, change),
                    detail: detail(report, change),
                };
                (change.number, row)
            })
            .collect(),
    }
}

/// The marked titles, for the help's line on headlines: the lines are
/// written by a local run and committed, so the daily report can be ahead
/// of them.
fn gaps(w: &super::Written) -> String {
    let mut parts = Vec::new();
    if w.missing > 0 {
        parts.push(format!("{} new since the lines were written", w.missing));
    }
    if w.stale > 0 {
        parts.push(format!("{} changed since", w.stale));
    }
    if parts.is_empty() {
        return String::new();
    }
    format!("; a title marked * has none yet ({})", parts.join(", "))
}

/// What a list or table shows for an item: its written line when it has
/// one, else its title, in a span the zoom finds by its kind and number
/// (`data-pr` or `data-issue`), with the title as written as the tooltip
/// when the line differs from it. A title shown for want of a line is
/// marked (`data-unwritten`), with the reason as the tooltip. Escaped
/// markup.
fn headline(
    kind: &str,
    number: u64,
    title: &str,
    rungs: Option<&super::Rungs>,
    unwritten: Option<super::Unwritten>,
) -> String {
    match (rungs, unwritten) {
        (Some(r), _) if r.line != title => format!(
            "<span class=\"rung\" data-{kind}=\"{number}\" title=\"{}\">{}</span>",
            esc(title),
            esc(&r.line)
        ),
        (None, Some(gap)) => format!(
            "<span class=\"rung\" data-{kind}=\"{number}\" data-unwritten=\"{}\" \
             title=\"{}\">{}</span>",
            gap.name(),
            gap.reason(),
            esc(title)
        ),
        _ => format!(
            "<span class=\"rung\" data-{kind}=\"{number}\">{}</span>",
            esc(title)
        ),
    }
}

/// What the end points are called: the target's one kind (`areas`), or
/// `end points` when it has several.
fn endpoint_noun(report: &Report) -> &str {
    match report.endpoints.keys().collect::<Vec<_>>().as_slice() {
        [one] => one.as_str(),
        _ => "end points",
    }
}

/// `models`, `model`: a kind of end point as its config names it, made
/// singular when there is one.
fn of_kind(n: usize, kind: &str) -> String {
    if n != 1 {
        return format!("{n} {kind}");
    }
    let one = if let Some(stem) = kind.strip_suffix("ies") {
        format!("{stem}y")
    } else if ["sses", "ches", "shes", "xes"]
        .iter()
        .any(|end| kind.ends_with(end))
    {
        kind[..kind.len() - 2].to_string()
    } else {
        kind.strip_suffix('s').unwrap_or(kind).to_string()
    };
    format!("1 {one}")
}

/// A change's reach in words, adding up as its blast radius does: `edits
/// 1 area; 30 more import it`, `could affect 233 of 236 end points` when
/// it edits only code they share, `adds 1 model`. `None` when it adds,
/// edits and reaches no end point.
fn reach_words(report: &Report, change: &ChangeReport) -> Option<String> {
    let mut added = Vec::new();
    let mut edited = Vec::new();
    let mut reached = 0;
    for (kind, touched) in &change.reach {
        if !touched.added.is_empty() {
            added.push(of_kind(touched.added.len(), kind));
        }
        let edits = touched.edited.len() - touched.gone;
        if edits > 0 {
            edited.push(of_kind(edits, kind));
        }
        reached += touched.reached.len();
    }
    let listed = |words: &[String]| match words {
        [] => String::new(),
        [one] => one.clone(),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
    };
    let mut parts = Vec::new();
    if !added.is_empty() {
        parts.push(format!("adds {}", listed(&added)));
    }
    if !edited.is_empty() {
        parts.push(format!("edits {}", listed(&edited)));
    }
    let verb = match reached {
        1 => "uses its code",
        _ => "use its code",
    };
    match (reached, edited.is_empty()) {
        (0, _) => {}
        (n, false) => {
            let last = parts.pop().unwrap_or_default();
            parts.push(format!("{last}; {n} more {verb}"));
        }
        (n, true) => parts.push(format!(
            "could affect {n} of {} {}",
            report.endpoints.values().sum::<usize>(),
            endpoint_noun(report)
        )),
    }
    (!parts.is_empty()).then(|| parts.join(", "))
}

/// Why a change is where it is, in a few short parts for one line: what
/// it fixes, its reach, what raises its score, and what its description
/// claims. Plain text, not yet escaped.
fn why_line(report: &Report, change: &ChangeReport) -> Vec<String> {
    let mut parts = Vec::new();
    if let Some(fix) = &change.fix {
        parts.push(match fix.from {
            crate::severity::Found::Default => "A fix".to_string(),
            _ => format!("Fixes {}", fix.severity.problem()),
        });
    }
    if let Some(reach) = reach_words(report, change) {
        parts.push(reach);
    }
    if let Some(claims) = change.claims.as_ref().and_then(short_claims) {
        parts.push(claims);
    }
    let weights = &report.rank_weights;
    let votes = change.votes.total() as usize;
    if votes > 0 && weights.votes > 0.0 {
        parts.push(counted(votes, "vote"));
    }
    if !change.conflicts.is_empty() && weights.conflicts > 0.0 {
        parts.push(format!("conflicts with {}", change.conflicts.len()));
    }
    if change.replaced > 0 && weights.replaced > 0.0 {
        parts.push(format!(
            "removes {}",
            counted_as(change.replaced, "copy", "copies")
        ));
    }
    parts
}

/// What a description claims, briefly: `says "1.9x faster" on M2 Max; no
/// benchmark`, `mentions RTX 4090; benchmark`, `says tests were run`.
fn short_claims(claims: &crate::claims::Claims) -> Option<String> {
    let mut said = match claims.speed.first() {
        Some(figure) => {
            let slower = if claims.slower { " (slower)" } else { "" };
            format!("says \"{figure}\"{slower}")
        }
        None if claims.unchanged => "says speed is unchanged".to_string(),
        None => String::new(),
    };
    if !claims.hardware.is_empty() {
        let shown: Vec<&str> = claims.hardware.iter().take(2).map(String::as_str).collect();
        let more = match claims.hardware.len().saturating_sub(2) {
            0 => String::new(),
            n => format!(" +{n}"),
        };
        said = match said.is_empty() {
            true => format!("mentions {}{more}", shown.join(", ")),
            false => format!("{said} on {}{more}", shown.join(", ")),
        };
    }
    let mut notes = Vec::new();
    if !said.is_empty() {
        notes.push(if claims.benchmark {
            "benchmark"
        } else {
            "no benchmark"
        });
    } else if claims.benchmark {
        said = "mentions a benchmark".to_string();
    }
    if claims.tests {
        if said.is_empty() {
            said = "says tests were run".to_string();
        } else {
            notes.push("tests");
        }
    }
    if said.is_empty() {
        return None;
    }
    Some(match notes.is_empty() {
        true => said,
        false => format!("{said}; {}", notes.join(", ")),
    })
}

/// A row's details: why it has its place, what it fixes and claims, who
/// opened it, the checks it breaks, its types, reach, size, risk and
/// votes, and the work it relates to.
fn detail(report: &Report, change: &ChangeReport) -> String {
    let repo = &report.repository;
    let mut out = String::new();
    let mut fact = |name: &str, value: String| {
        let _ = write!(out, "<dt>{name}</dt><dd>{value}</dd>");
    };
    let lane = report.lanes.get(&change.lane).map_or(0, Vec::len);
    fact(
        "Place",
        format!(
            "{} of {lane} in the {} lane<small>{}</small>",
            change.rank,
            change.lane.name(),
            why_place(report, change)
        ),
    );
    if let Some(fix) = &change.fix {
        fact("Fix", esc(&describe_fix(fix)));
    }
    if let Some(claims) = change.claims.as_ref().and_then(describe_claims) {
        fact("Claims", esc(&claims));
    }
    let mut meta = Vec::new();
    if let Some(author) = &change.author {
        meta.push(format!("by {}", esc(author)));
    }
    meta.push(format!(
        "updated {}",
        change.updated_at.strftime("%Y-%m-%d")
    ));
    meta.push(format!("+{} -{}", change.additions, change.deletions));
    let mut opened = format!(
        "<a href=\"{}\">#{}</a> {}",
        esc(&change.url),
        change.number,
        meta.join(", ")
    );
    if !change.topics.is_empty() {
        let _ = write!(
            opened,
            "<small class=\"topics\">{}</small>",
            esc(&describe_topics(&change.topics))
        );
    }
    fact("Opened", opened);
    if !change.checks.is_empty() {
        let mut list = String::from("<ul class=\"checks\">");
        for check in &change.checks {
            let _ = write!(
                list,
                "<li><a href=\"#check-{}\">{}</a>: {}</li>",
                check.name(),
                checks::title(check.name()),
                check_evidence(report, change.number, check)
            );
        }
        list.push_str("</ul>");
        fact("Checks", list);
    }
    // Types, machines, and what an addition also changes.
    let types: Vec<String> = change.types.iter().map(|t| esc(&t.name)).collect();
    let mut kind = types.join(", ");
    if !change.machines.is_empty() {
        let _ = write!(kind, " [{}]", esc(&change.machines.join(", ")));
    }
    for t in change.types.iter().filter(|t| !t.also_changes.is_empty()) {
        let files: usize = t.also_changes.iter().map(|g| g.paths.len()).sum();
        let _ = write!(
            kind,
            "<small class=\"note\">{} also changes {files} file{}: {}</small>",
            esc(&t.name),
            plural(files),
            esc(&describe_also(change, &t.name))
        );
    }
    if !kind.is_empty() {
        fact("Types", kind.trim_start().to_string());
    }
    // What it edits and what that reaches, then their sum, unless the
    // words already give it.
    let mut reach = match reach_words(report, change) {
        Some(words) if change.radius() > 0 && !words.starts_with("could affect") => format!(
            "{}: {} of {} {}",
            capitalized(&esc(&words)),
            change.radius(),
            report.endpoints.values().sum::<usize>(),
            esc(endpoint_noun(report))
        ),
        Some(words) => capitalized(&esc(&words)),
        None => "None".to_string(),
    };
    if let Some(radius) = describe_radius(change, &report.endpoints) {
        let _ = write!(
            reach,
            "<small class=\"note\"><a href=\"#tab=reach&amp;pr={}\">blast radius</a>: {}</small>",
            change.number,
            esc(&radius)
        );
    }
    fact("Reach", reach);
    let at_least = if change.partial { "at least " } else { "" };
    let own = if change.own_commits {
        "in its own commits; "
    } else {
        ""
    };
    fact(
        "Size",
        format!(
            "{at_least}{:.0} lines, {}<small>{own}{}</small>",
            change.size.effective,
            review_time(&change.size),
            esc(&describe_classes(&change.size))
        ),
    );
    let risk = &change.risk;
    let tier = risk.tier.name();
    let letter = tier[..1].to_uppercase();
    let lowered = if risk.lowered {
        ", lowered from high"
    } else {
        ""
    };
    let mut risky = format!("<span class=\"tier {tier}\"><b>{letter}</b> {tier}</span>{lowered}");
    let reasons = describe_reasons(risk);
    if !reasons.is_empty() {
        let _ = write!(risky, ": {}", esc(&reasons.join("; ")));
    }
    let _ = write!(risky, "<small>{}</small>", esc(&describe_shared(risk)));
    fact("Risk", risky);
    let votes = &change.votes;
    let mut voted = format!("{}<small>own {}", votes.total(), votes.own);
    for (inherited, text) in votes.through.iter().zip(describe_fixes(votes, repo)) {
        let issue = &inherited.issue;
        let _ = write!(
            voted,
            "; <a href=\"https://github.com/{}/issues/{}\">{}</a>",
            esc(&issue.repo),
            issue.number,
            esc(&text)
        );
    }
    voted.push_str("</small>");
    fact("Votes", voted);
    let mut related = String::new();
    work(&mut related, report, change);
    if related != "-" {
        fact("Related", related);
    }
    format!("<dl class=\"facts\">{out}</dl>")
}

/// The factors of a change's score, each with its exponent unless that is
/// 1, leaving out any factor whose exponent is 0: `(1 + 2 votes) x (1 + 3
/// conflicts) over 1.6 h`, or `no votes or conflicts, over 12 min`. Copies
/// replaced are mentioned only when there are some, since few changes
/// replace any. A fix that comes first adds its severity's weight and its
/// blast radius: `..., x 8 for wrong results x (1 + 233 end points)`.
fn factors(report: &Report, change: &ChangeReport) -> String {
    let product = product(report, change);
    let weights = &report.rank_weights;
    let Some(fix) = change.fix.filter(|fix| weights.first(fix.severity)) else {
        return product;
    };
    let mut extra = Vec::new();
    let weight = weights.severity.of(fix.severity);
    if weight != 1.0 {
        extra.push(format!("x {weight} for {}", fix.severity.problem()));
    }
    if weights.radius > 0.0 {
        let radius = change.radius();
        extra.push(format!(
            "x (1 + {}){}",
            counted(radius, "end point"),
            if weights.radius == 1.0 {
                String::new()
            } else {
                format!("<sup>{}</sup>", weights.radius)
            }
        ));
    }
    if extra.is_empty() {
        product
    } else {
        format!("{product}, {}", extra.join(" "))
    }
}

/// The factors of a change's score that every change has: see [`factors`].
fn product(report: &Report, change: &ChangeReport) -> String {
    let weights = &report.rank_weights;
    let power = |exponent: f64| {
        if exponent == 1.0 {
            String::new()
        } else {
            format!("<sup>{exponent}</sup>")
        }
    };
    let mut product = Vec::new();
    let mut none = Vec::new();
    for (count, noun, exponent) in [
        (change.votes.total() as usize, "vote", weights.votes),
        (change.conflicts.len(), "conflict", weights.conflicts),
    ] {
        // When it conflicts with the revision, its conflicts with other
        // changes aren't known, which `why_place` says next.
        if exponent == 0.0 || (noun == "conflict" && change.conflicts_with_rev) {
            continue;
        }
        if count == 0 {
            none.push(format!("{noun}s"));
        } else {
            product.push(format!("(1 + {}){}", counted(count, noun), power(exponent)));
        }
    }
    if change.replaced > 0 && weights.replaced > 0.0 {
        product.push(format!(
            "(1 + {} replaced){}",
            counted_as(change.replaced, "copy", "copies"),
            power(weights.replaced)
        ));
    }
    let text = match (product.is_empty(), none.is_empty()) {
        (false, _) => product.join(" x "),
        (true, false) => format!("no {},", none.join(" or ")),
        (true, true) => String::new(),
    };
    let time = format!("{}{}", review_time(&change.size), power(weights.hours));
    match (text.is_empty(), weights.hours > 0.0) {
        (false, true) => format!("{text} over {time}"),
        (false, false) => text.trim_end_matches(',').to_string(),
        (true, true) => format!("{time} of review"),
        (true, false) => "1".to_string(),
    }
}

/// A score as text: a whole number from 10 up, one decimal place from 0.1
/// up, and two significant figures below that, so that no score is shown
/// as 0. The exponents are bounded, so a score is positive and finite, but
/// one that isn't is shown as it is.
fn format_score(score: f64) -> String {
    if !(score > 0.0 && score.is_finite()) {
        format!("{score}")
    } else if score >= 9.95 {
        format!("{score:.0}")
    } else if score >= 0.095 {
        format!("{score:.1}")
    } else {
        let decimals = (1 - score.log10().floor() as i32).max(1) as usize;
        format!("{score:.decimals$}")
    }
}

/// Why a change has its place in its lane: its score and the factors that
/// make it up, whether it is a fix that comes first, and the rules that
/// move it (after its bases, before the changes stacked on it, and next to
/// its duplicates). Drafts go after ready changes unless one of those rules
/// moves them ahead.
fn why_place(report: &Report, change: &ChangeReport) -> String {
    let mut why = vec![format!(
        "score {}: {}",
        format_score(change.score),
        factors(report, change)
    )];
    if let Some(first) = describe_first(change, &report.rank_weights) {
        why.push(first);
    }
    if change.conflicts_with_rev && report.rank_weights.conflicts > 0.0 {
        why.push(format!(
            "it conflicts with <code>{}</code>, so its conflicts with other pull requests can't be \
             checked",
            esc(change.compared_with(&report.rev))
        ));
    }
    if !change.waiting.is_empty() {
        why.push(format!(
            "in the waiting lane: {}",
            esc(&change.waiting.join(", "))
        ));
    }
    if change.draft {
        // A change stacked on it, or its cluster, can move it ahead of
        // ready changes; the reasons added below say which.
        why.push(
            if change.ahead_of_ready || change.lane == Lane::Waiting && report.rules.waiting.drafts
            {
                "a draft"
            } else if change.lane == Lane::Waiting {
                "a draft, so after the others"
            } else {
                "a draft, so after those ready"
            }
            .to_string(),
        );
    }
    // Its lane contains every open change, reported or not.
    let lane = report
        .lanes
        .get(&change.lane)
        .map_or(&[][..], Vec::as_slice);
    let in_lane = |n: &u64| lane.contains(n);
    let bases: Vec<u64> = report
        .stack(change.number)
        .map(|stack| stack.bases.iter().copied().filter(in_lane).collect())
        .unwrap_or_default();
    if !bases.is_empty() {
        why.push(format!(
            "after {}, its base{}",
            links(&bases),
            plural(bases.len())
        ));
    }
    // The changes stacked on it can set its place, since a change's bases
    // come before it.
    let heads: Vec<u64> = change.base_of.iter().copied().filter(in_lane).collect();
    if !heads.is_empty() {
        why.push(format!("before {}, stacked on it", links(&heads)));
    }
    // A cluster's members follow the first of them in the lane.
    let first = change
        .cluster
        .and_then(|i| report.clusters.get(i))
        .and_then(|members| lane.iter().copied().find(|n| members.contains(n)));
    // Skip that member if it is one of the change's bases, which are
    // already mentioned.
    if let Some(first) = first.filter(|first| *first != change.number && !bases.contains(first)) {
        why.push(format!(
            "follows {}, the first of its <a href=\"#term-work-graph\">cluster of duplicates</a> \
             in this lane",
            link(first)
        ));
    }
    why.join("; ")
}

/// A change's cell in the Work graph column: the branch it merges into,
/// its stack, cluster, duplicates, overlaps and conflicts, and the
/// repeated code it edits or replaces.
fn work(out: &mut String, report: &Report, change: &ChangeReport) {
    let mut parts = Vec::new();
    if let Some(branch) = &change.branch {
        parts.push(format!(
            "merges into <code>{}</code>, so it is compared with that branch instead of \
             <code>{}</code>, and only with other pull requests that merge into it",
            esc(branch),
            esc(&report.rev)
        ));
    }
    if let Some(stack) = report.stack(change.number) {
        parts.push(stacked(stack));
    }
    if !change.base_of.is_empty() {
        parts.push(format!("base of {}", links(&change.base_of)));
    }
    if let Some(cluster) = change.cluster {
        let others: Vec<u64> = report.clusters[cluster]
            .iter()
            .copied()
            .filter(|&n| n != change.number)
            .collect();
        parts.push(format!(
            "<a href=\"#cluster-{}\">cluster {}</a> with {}",
            cluster + 1,
            cluster + 1,
            links(&others)
        ));
    }
    for (other, duplicate) in report.duplicates_of(change.number) {
        parts.push(format!(
            "duplicates {}: {}",
            link(other),
            esc(&describe_duplicate(&duplicate.evidence, &report.repository))
        ));
    }
    // The script lists the overlaps from the rows' data when opened.
    let overlaps = report.overlaps_of(change.number).count();
    if overlaps > 0 {
        parts.push(format!(
            "<details class=\"overlaps\" data-pr=\"{}\"><summary>overlaps {} pull request{}\
             </summary><ul></ul></details>",
            change.number,
            overlaps,
            plural(overlaps)
        ));
    }
    if change.conflicts_with_rev {
        parts.push(format!(
            "<a href=\"#term-conflicts\">conflicts</a> with <code>{}</code>, so it needs a \
             rebase",
            esc(change.compared_with(&report.rev))
        ));
    }
    let mut conflicts: Vec<(u64, &Conflict)> = report.conflicts.of(change.number).collect();
    conflicts.sort_by_key(|(other, _)| *other);
    if !conflicts.is_empty() {
        let mut list = String::new();
        for (other, conflict) in &conflicts {
            let files: Vec<String> = conflict
                .files
                .iter()
                .map(|f| format!("<code>{}</code>", esc(f)))
                .collect();
            let _ = write!(list, "<li>{}: {}</li>", link(*other), files.join(", "));
        }
        parts.push(format!(
            "<details><summary><a href=\"#term-conflicts\">conflicts</a> with {} pull \
             request{}</summary><ul>{list}</ul></details>",
            conflicts.len(),
            plural(conflicts.len())
        ));
    }
    let mut list = String::new();
    let mut edited = 0;
    for piece in &report.repeats.pieces {
        for family in piece
            .families
            .iter()
            .filter(|f| f.changes.contains(&change.number))
        {
            edited += 1;
            let _ = write!(
                list,
                "<li><a href=\"#{}\"><code>{}</code></a>: {} copies in {}</li>",
                repeat_id(&piece.name),
                esc(family.name()),
                family.copies.len(),
                counted(family.files(), "file")
            );
        }
    }
    if edited > 0 {
        parts.push(format!(
            "<details><summary>edits <a href=\"#term-repeated-code\">repeated code</a>: {}\
             </summary><ul>{list}</ul></details>",
            counted_as(edited, "family", "families")
        ));
    }
    if let Some(copies) = report
        .repeats
        .of(change.number)
        .filter(|c| !c.replaces.is_empty())
    {
        let list: String = copies
            .replaces
            .iter()
            .map(|replaced| {
                let cuts: Vec<String> = replaced
                    .cuts
                    .iter()
                    .map(|cut| {
                        let how = if cut.left == 0 {
                            "removed".to_string()
                        } else {
                            format!("cut from {} lines to {}", cut.lines, cut.left)
                        };
                        format!(
                            "<code>{}</code> in <code>{}</code> {how}",
                            esc(&cut.item),
                            esc(&cut.file)
                        )
                    })
                    .collect();
                format!(
                    "<li><a href=\"#{}\"><code>{}</code></a>: {} of {} copies; {}</li>",
                    repeat_id(&replaced.family.piece),
                    esc(&replaced.family.name),
                    replaced.count,
                    replaced.family.copies,
                    cuts.join(", ")
                )
            })
            .collect();
        parts.push(format!(
            "<details><summary>replaces <a href=\"#term-copies-replaced\">{}</a> of repeated \
             code</summary><ul>{list}</ul></details>",
            counted_as(copies.replaced(), "copy", "copies")
        ));
    }
    if parts.is_empty() {
        let _ = write!(out, "-");
    }
    for part in parts {
        let _ = write!(out, "<div>{part}</div>");
    }
}

/// How many of the items two pull requests share in a file a row lists.
const SHOWN_ITEMS: usize = 3;

fn clusters(out: &mut String, report: &Report) {
    let _ = writeln!(
        out,
        "<h3>Clusters: <span class=\"shown\">{}</span></h3>\n<p>Pull requests look like the \
         same work when they share commits, close the same issue, add the same item, make the \
         same change to a file, or have similar titles and change the same rarely changed \
         item. Within a lane, a cluster's members are listed together.</p>",
        report.clusters.len()
    );
    for (i, cluster) in report.clusters.iter().enumerate() {
        let _ = writeln!(
            out,
            "<div class=\"entry\"{2}>\n<h4 id=\"cluster-{0}\">Cluster {0}: {1}</h4>\n<ul>",
            i + 1,
            links(cluster),
            change_topics(report, cluster)
        );
        for number in cluster {
            let _ = writeln!(out, "<li>{}</li>", member(report, *number));
        }
        let _ = writeln!(out, "</ul>\n<ul class=\"evidence\">");
        for duplicate in &report.duplicates {
            let (a, b) = duplicate.pair;
            if cluster.contains(&a) {
                let _ = writeln!(
                    out,
                    "<li>{} and {}: {}</li>",
                    link(a),
                    link(b),
                    esc(&describe_duplicate(&duplicate.evidence, &report.repository))
                );
            }
        }
        let _ = writeln!(out, "</ul>\n</div>");
    }
}

fn stacks(out: &mut String, report: &Report) {
    let _ = writeln!(
        out,
        "<h3>Series: <span class=\"shown\">{}</span></h3>\n<p>{} stacked on others, in \
         these series. A pull request stacked on others contains their commits, so its size \
         and risk count only its own commits, and each lane lists its bases before it.</p>",
        report.series.len(),
        match report.stacks.len() {
            1 => "1 pull request is".to_string(),
            n => format!("{n} pull requests are"),
        }
    );
    for series in &report.series {
        let _ = writeln!(
            out,
            "<div class=\"entry\"{}>\n<h4>Series {}</h4>\n<ul>",
            change_topics(report, series),
            links(series)
        );
        for number in series {
            let more = report
                .stack(*number)
                .map(|stack| format!("; {}", stacked(stack)))
                .unwrap_or_default();
            let _ = writeln!(out, "<li>{}</li>", member_with(report, *number, &more));
        }
        let _ = writeln!(out, "</ul>\n</div>");
    }
}

/// The Merge together tab: a card for each lane's plan and each topic's.
/// The script shows the lanes' cards, or the chosen topic's.
fn together(out: &mut String, report: &Report) {
    let built = built_intro(report);
    let waiting = if report.lanes_shown().contains(&Lane::Waiting) {
        " Pull requests in the waiting lane are not considered."
    } else {
        ""
    };
    let _ = writeln!(
        out,
        "<section id=\"together\" class=\"tab\">\n<h2>Merge together</h2>\n<p class=\"intro\">For \
         each lane, the most valuable set of its first {} pull requests that merge cleanly \
         together, in the order to merge them: review it as a whole, or pick any one alone.\
         {waiting}{built}</p>\n<div id=\"plans\">",
        plans::FIRST,
    );
    if report.together.is_empty() {
        let _ = writeln!(
            out,
            "<p class=\"note\">No merge plans: either no review lane has pull requests, or \
             <code>report</code> could not merge them with git (see the warnings on the \
             Overview).</p>"
        );
    }
    for plan in &report.together {
        plan_html(out, report, plan);
    }
    let _ = writeln!(out, "</div>\n</section>");
}

/// The overview's summary of the lanes' merge plans: for each, how many of
/// its first pull requests merge together, and how the set built.
fn suites(out: &mut String, report: &Report) {
    let lanes: Vec<&Plan> = (report.together.iter())
        .filter(|plan| !plan.scope.starts_with("topic "))
        .collect();
    if lanes.is_empty() {
        return;
    }
    let _ = writeln!(
        out,
        "<div class=\"box\">\n<h3><a href=\"#together\">Merge together</a></h3>\n\
         <p class=\"hint\">Each lane's most valuable set of its first {} that merge cleanly \
         together.</p>\n<ul class=\"suites\">",
        plans::FIRST
    );
    for plan in lanes {
        let lane = plan.scope.strip_suffix(" lane").unwrap_or(&plan.scope);
        let status = match report.built.iter().find(|p| p.scope == plan.scope) {
            Some(picked) => built_pill(report, &picked.built),
            None => String::new(),
        };
        let _ = writeln!(
            out,
            "<li><a href=\"#plan-{}\">{}</a>: {} of {} together{status}</li>",
            esc(lane),
            plan_name(&plan.scope),
            plan.merge.len(),
            plan.considered.len()
        );
    }
    let _ = writeln!(out, "</ul>\n</div>");
}

/// A sentence naming the plans shown whose sets were built, or nothing if
/// none were.
fn built_intro(report: &Report) -> String {
    let scopes: Vec<String> = (report.together.iter())
        .filter(|plan| report.built.iter().any(|b| b.scope == plan.scope))
        .map(|plan| format!("the {}", esc(&plan.scope)))
        .collect();
    let (sets, are) = match scopes.as_slice() {
        [] => return String::new(),
        [one] => (format!("set of {one}"), "is"),
        [rest @ .., last] => (format!("sets of {} and {last}", rest.join(", ")), "are"),
    };
    format!(
        " The {sets} {are} also built and tested with the target's steps; a pull request whose \
         merge breaks one is left out."
    )
}

/// What a plan is called: `Fast lane`, `Topic quantization`.
fn plan_name(scope: &str) -> String {
    match scope.strip_prefix("topic ") {
        Some(topic) => format!("Topic {}", esc(topic)),
        None => capitalized(&esc(scope)),
    }
}

/// A plan as a card: its name, how many of its pull requests merge
/// together, how the set built, the set in merge order, what was left out
/// and why, and what will need a rebase.
fn plan_html(out: &mut String, report: &Report, plan: &Plan) {
    let id = match plan.scope.strip_suffix(" lane") {
        Some(lane) if !plan.scope.starts_with("topic ") => format!(" id=\"plan-{}\"", esc(lane)),
        _ => String::new(),
    };
    let picked = report.built.iter().find(|p| p.scope == plan.scope);
    let hours: f64 = (plan.merge.iter())
        .filter_map(|&n| report.change(n))
        .map(|c| c.size.hours)
        .sum();
    let together = match plan.merged {
        true => "merge cleanly together",
        false => "can go together, by what is known of each pair",
    };
    let badge = picked.map_or_else(String::new, |picked| built_pill(report, &picked.built));
    let _ = writeln!(
        out,
        "<article class=\"plan\"{id} data-plan=\"{}\">\n<h3>{}</h3>\n<p class=\"verdict\">\
         <b>{} of the first {}</b> {together}, {} of review in all.{badge}</p>",
        esc(&plan.scope),
        plan_name(&plan.scope),
        plan.merge.len(),
        plan.considered.len(),
        describe_hours(hours),
    );
    let file = |f: &str| format!("<code>{}</code>", esc(f));
    if !plan.merge.is_empty() {
        let _ = writeln!(out, "<ol class=\"suite\">");
        for &n in &plan.merge {
            let _ = writeln!(out, "<li>{}</li>", suite_entry(report, n, ""));
        }
        let _ = writeln!(out, "</ol>");
    }
    if let Some(picked) = picked {
        built_html(out, report, picked);
    }
    if !plan.left_out.is_empty() {
        let _ = writeln!(
            out,
            "<h4>Left out <span class=\"count\">{}</span></h4>\n<ul class=\"out\">",
            plan.left_out.len()
        );
        for left in &plan.left_out {
            let why = left.why.describe(&link, &file);
            let _ = writeln!(out, "<li>{}</li>", suite_entry(report, left.number, &why));
        }
        let _ = writeln!(out, "</ul>");
    }
    if !plan.rebase.is_empty() {
        let _ = writeln!(
            out,
            "<details class=\"fold\"><summary>Needing a rebase afterward <span class=\"count\">{}\
             </span></summary>\n<ul class=\"out\">",
            plan.rebase.len()
        );
        for rebase in &plan.rebase {
            let with: Vec<String> = rebase
                .with
                .iter()
                .map(|w| format!("{} in {}", link(w.number), plans::some(&w.files, &file)))
                .collect();
            let with = format!("conflicts with {}", with.join("; "));
            let _ = writeln!(
                out,
                "<li>{}</li>",
                suite_entry(report, rebase.number, &with)
            );
        }
        let _ = writeln!(out, "</ul>\n</details>");
    }
    if !plan.merge.is_empty() {
        // One command per pull request, so any one can be merged alone.
        let lines: Vec<String> = (plan.merge.iter())
            .map(|n| {
                format!(
                    "git pull --no-ff --no-edit https://github.com/{} pull/{n}/head",
                    esc(&report.repository)
                )
            })
            .collect();
        let _ = writeln!(
            out,
            "<details class=\"fold\"><summary>Git commands</summary>\n<p class=\"note\">On a \
             checkout of <code>{}</code>, in merge order; each line merges one pull request.</p>\n\
             <pre class=\"printed\">{}</pre>\n</details>",
            esc(&report.rev),
            lines.join("\n")
        );
    }
    let _ = writeln!(
        out,
        "<details class=\"fold diagram\"><summary>Diagram</summary>\n<div class=\"app\"></div>\n\
         </details>\n</article>"
    );
}

/// A pull request in a plan: its tier, link and full title, its lane and
/// place, and `why`, which is HTML.
fn suite_entry(report: &Report, number: u64, why: &str) -> String {
    let Some(change) = report.change(number) else {
        return format!("#{number} (not reported){why}");
    };
    let tier = change.risk.tier.name();
    let mut notes = vec![
        format!("{} lane, place {}", change.lane.name(), change.rank),
        review_time(&change.size),
    ];
    if !why.is_empty() {
        notes.push(why.to_string());
    }
    format!(
        "<span class=\"tier {tier}\" title=\"{tier} risk\"><b>{}</b></span> {} {} <small>{}</small>",
        tier[..1].to_uppercase(),
        link(number),
        esc(&change.title),
        notes.join(" &#xb7; ")
    )
}

/// A badge with a short verdict on how a set built, `builds, tests pass`
/// or `fails clippy`, and what it means on hover. When the revision
/// itself fails, the badge says so: no pull request is to blame.
fn built_pill(report: &Report, built: &crate::fork::BuildResult) -> String {
    let branch = report.rev.rsplit('/').next().unwrap_or(&report.rev);
    let (class, status, title) = match (built.run.failed(), built.stopped) {
        (_, true) => (
            " warn",
            "build stopped early".to_string(),
            "The build ran out of time before it finished; what it found so far is below."
                .to_string(),
        ),
        (None, _) if built.run.steps.is_empty() => (
            "",
            "not built".to_string(),
            "The build stopped before the set was run.".to_string(),
        ),
        (None, _) => {
            let steps: Vec<&str> = built.run.steps.iter().map(|s| s.name.as_str()).collect();
            (
                " ok",
                "builds, tests pass".to_string(),
                format!(
                    "Merged in this order and built in a sandbox, the set passes every step: {}.",
                    steps.join(", ")
                ),
            )
        }
        (Some(step), _) => match built.revision.as_ref().and_then(|r| r.failed()) {
            Some(own) => (
                " warn",
                match own.name == step.name {
                    true => format!("{branch} fails {} too", own.name),
                    false => format!("{branch} fails {}", own.name),
                },
                format!(
                    "{} fails {} without any of these pull requests, so no merge is to blame and \
                     none is left out. The set fails {} as well, and the steps after it did not \
                     run.",
                    report.rev, own.name, step.name
                ),
            ),
            None => (
                " bad",
                format!("fails {}", step.name),
                format!(
                    "Merged in this order and built in a sandbox, the set fails {}; the output is \
                     below.",
                    step.name
                ),
            ),
        },
    };
    format!(
        " <span class=\"pill{class}\" title=\"{}\">{}</span>",
        esc(&title),
        esc(&status)
    )
}

/// How a plan's set did when built and tested: the branch it was built
/// as, how it did, and each pull request left out after building, with
/// the reason and, folded, the output.
fn built_html(out: &mut String, report: &Report, picked: &BuiltPlan) {
    use super::together::{describe_seconds, revision_fails, step_summary};
    let built = &picked.built;
    let printed = |step: &crate::fork::StepRun| {
        format!(
            "<details class=\"fold\"><summary>Output</summary><pre class=\"printed\">{}</pre>\
             </details>",
            esc(&step.output)
        )
    };
    let short = |commit: &str| commit.get(..12).unwrap_or(commit).to_string();
    let on = match picked.revision == report.commit {
        true => String::new(),
        false => format!(
            ", on {} instead of the plan's revision",
            esc(&short(&picked.revision))
        ),
    };
    let how = match (&built.revision, built.run.failed()) {
        (Some(revision), Some(failed)) => {
            let step = revision.failed().unwrap_or(failed);
            let rev = format!("{} ({})", report.rev, short(&picked.revision));
            format!(
                " {}; {}.</p>\n{}",
                esc(&revision_fails(&failed.name, &step.name, &rev)),
                step_summary(step),
                printed(step)
            )
        }
        (None, Some(failed)) => format!(
            " The branch fails {}; {}.</p>\n{}",
            esc(&failed.name),
            step_summary(failed),
            printed(failed)
        ),
        (_, None) if built.run.steps.is_empty() => "</p>".to_string(),
        (_, None) => {
            let steps: Vec<String> = (built.run.steps.iter())
                .map(|step| format!("{} in {}", esc(&step.name), describe_seconds(step.seconds)))
                .collect();
            format!(" It passes {}.</p>", steps.join(", "))
        }
    };
    let _ = writeln!(
        out,
        "<p class=\"built\">Built and tested in a sandbox as the branch <code>{}</code>{on}, one \
         merge commit per pull request, with {} of them merged.{how}",
        esc(&picked.branch),
        built.merged.len(),
    );
    if built.stopped {
        let _ = writeln!(
            out,
            "<p class=\"note\">{}</p>",
            super::together::stopped(built)
        );
    }
    if !built.left_out.is_empty() {
        let _ = writeln!(
            out,
            "<h4>Left out after building <span class=\"count\">{}</span></h4>\n<ul class=\"out\">",
            built.left_out.len()
        );
        for broken in &built.left_out {
            let (why, step) = match &broken.why {
                BuildBreak::Fails { step } => (
                    format!(
                        "fails {} on both runs when merged after the ones above it, though those \
                         pass; {}",
                        esc(&step.name),
                        step_summary(step)
                    ),
                    Some(step),
                ),
                BuildBreak::Conflicts => (
                    "its merge conflicts with the pull requests before it".to_string(),
                    None,
                ),
                BuildBreak::StackedOn { on } => (
                    format!("stacked on {}, which was left out", link(*on)),
                    None,
                ),
            };
            let _ = writeln!(
                out,
                "<li>{}{}</li>",
                suite_entry(report, broken.number, &why),
                step.map(printed).unwrap_or_default()
            );
        }
        let _ = writeln!(out, "</ul>");
    }
}

/// What check `name` asks of a pull request, and why.
fn principle(report: &Report, name: &str) -> String {
    match name {
        "already-merged" => {
            "Merged onto the revision, or onto the branch it merges into, it changes nothing \
             there: every line it changes is already on it, because the same change landed \
             under another pull request or was cherry-picked. It only needs closing, with a \
             pointer to what landed it."
        }
        "bump-landed" => {
            "Every dependency it bumps is already at that version or newer on the revision, \
             and it changes nothing else, in the manifests or beyond them: the bump landed in \
             another form. The last commit to each dependency's line says where, and names the \
             pull request when it is a squash merge. It only needs closing."
        }
        "fixes-closed" => {
            "An issue it says it fixes is already closed: the pull request may no longer be \
             needed, or it should name the issue it actually fixes."
        }
        "duplicates" => {
            "It looks like the same work as an earlier open pull request, based on the \
             evidence shown. The earlier one is not flagged, since there was nothing to \
             duplicate when it was opened. Usually one is kept, or one is rebuilt on top of the \
             other."
        }
        "edits-others" => {
            "It adds an end point and also edits existing ones. A new end point is best \
             reviewed on its own, with the other edits in a separate pull request."
        }
        "copies-code" => {
            "It adds a function, method or type that resembles code in another file, where \
             one shared version could serve both. Calling the existing code, or sharing one \
             version, keeps the copies from drifting apart. Moving code is not copying, and \
             neither is adding a shared version that replaces copies."
        }
        "too-large" => {
            return format!(
                "It has more effective lines than one review can cover ({:.0} here): reviewers \
                 find fewer defects beyond 200 to 400 lines at a time. A stacked pull request \
                 counts only its own commits.",
                report.one_review
            );
        }
        _ => "",
    }
    .to_string()
}

/// The Checks tab: each principle check with the pull requests that break
/// it, in review order.
fn principles(out: &mut String, report: &Report) {
    let _ = writeln!(
        out,
        "<section id=\"checks\" class=\"tab\">\n<h2>Principle checks</h2>\n<p class=\"intro\">\
         Pull requests that do something a contribution usually shouldn't, each with its \
         evidence: something to ask the author about, or a reason to close. A pull request can \
         fail several checks.</p>"
    );
    let mut changes: Vec<&ChangeReport> = report
        .changes
        .iter()
        .filter(|c| !c.checks.is_empty())
        .collect();
    changes.sort_by_key(|c| (c.lane, c.rank));
    for name in checks::NAMES {
        let breaking: Vec<(&ChangeReport, &Check)> = changes
            .iter()
            .filter_map(|c| Some((*c, c.checks.iter().find(|check| check.name() == name)?)))
            .collect();
        let _ = writeln!(
            out,
            "<section id=\"check-{name}\" class=\"part\">\n<h3>{}: <span class=\"shown\">{}</span>\
             </h3>\n<p>{}</p>",
            capitalized(checks::title(name)),
            breaking.len(),
            principle(report, name)
        );
        if !breaking.is_empty() {
            let _ = writeln!(out, "<ul class=\"checked\">");
            for (change, check) in breaking {
                let _ = writeln!(
                    out,
                    "<li{}>{}<br>{}</li>",
                    change_topics(report, &[change.number]),
                    member(report, change.number),
                    check_evidence(report, change.number, check)
                );
            }
            let _ = writeln!(out, "</ul>");
        }
        let _ = writeln!(out, "</section>");
    }
    let _ = writeln!(out, "</section>");
}

/// The bumps a change makes that the revision has, and where it got them,
/// with each pull request and commit linked (see
/// [`describe_landed`]).
fn landed_evidence(report: &Report, bumps: &[LandedBump], landings: &[Landing]) -> String {
    let bumps: Vec<String> = bumps.iter().map(|bump| esc(&describe_bump(bump))).collect();
    let mut text = bumps.join("; ");
    let repository = esc(&report.repository);
    let landed: Vec<String> = landings_once(landings)
        .map(|landing| {
            let commit = format!(
                "<a href=\"https://github.com/{repository}/commit/{}\">{}</a>",
                esc(&landing.commit),
                esc(short(&landing.commit))
            );
            let day = landing.at.strftime("%Y-%m-%d");
            match landing.by {
                Some(number) => format!(
                    "<a href=\"https://github.com/{repository}/pull/{number}\">#{number}</a> \
                     ({commit}, {day})"
                ),
                None => format!("{commit} ({}, {day})", esc(&landing.subject)),
            }
        })
        .collect();
    if !landed.is_empty() {
        let _ = write!(text, "; landed by {}", landed.join(", "));
    }
    text
}

/// A check's evidence, with its pull requests and issues linked.
fn check_evidence(report: &Report, number: u64, check: &Check) -> String {
    match check {
        Check::AlreadyMerged {} => format!(
            "merges cleanly onto <code>{}</code> and changes no file there",
            esc(compared_with(report, number))
        ),
        Check::BumpLanded { bumps, landings } => landed_evidence(report, bumps, landings),
        Check::FixesClosed { issues } => {
            let all: Vec<String> = issues
                .iter()
                .map(|issue| {
                    format!(
                        "<a href=\"{}\">#{}</a> {}, {}",
                        esc(&issue.url),
                        issue.number,
                        esc(&issue.title),
                        esc(&describe_closed(report, number, issue))
                    )
                })
                .collect();
            all.join("; ")
        }
        Check::Duplicates { earlier } => {
            let all: Vec<String> = earlier
                .iter()
                .map(|&other| {
                    format!(
                        "{} ({})",
                        link(other),
                        esc(&why_duplicate(report, number, other))
                    )
                })
                .collect();
            all.join("; ")
        }
        Check::EditsOthers { adds, edits } => esc(&describe_edits(adds, edits)),
        Check::CopiesCode { copies } => copies_evidence(report, copies),
        Check::TooLarge {
            effective,
            hours,
            one_review,
        } => esc(&describe_too_large(*effective, *hours, *one_review)),
    }
}

fn issues(out: &mut String, report: &Report) {
    let fixing: BTreeSet<u64> = report
        .issues
        .iter()
        .flat_map(|i| i.fixed_by.iter().map(|(number, _)| *number))
        .collect();
    let several = fixing
        .iter()
        .filter(|n| report.solves(**n).len() > 1)
        .count();
    let _ = writeln!(
        out,
        "<section id=\"issues\" class=\"tab\">\n<h2>Issues with fixes waiting on merge: \
         <span class=\"shown\">{}</span></h2>\n<p class=\"intro\">Open issues that an open pull \
         request closes, or says it fixes in its title, description or commits. Each issue is \
         on the left, and the pull requests that fix it are on the right, smallest first. \
         Issues that share a fix and mention the same thing are grouped as one problem. An \
         issue's thumbs-up are added to the votes of each pull request that fixes it, so a fix \
         for a popular issue moves up its lane.</p>\n<p>In all, {} {} grouped into {}, fixed \
         by {}; {several} of these {} more than one problem.</p>",
        report.issues.len(),
        counted(report.issues.len(), "issue"),
        if report.issues.len() == 1 {
            "is"
        } else {
            "are"
        },
        counted(report.problems.len(), "problem"),
        counted(fixing.len(), "pull request"),
        if several == 1 { "solves" } else { "solve" },
    );
    if report.issues.is_empty() {
        let _ = writeln!(out, "</section>");
        return;
    }
    let _ = writeln!(
        out,
        "<div class=\"scroll\"><table class=\"fixes\">\n<thead><tr><th scope=\"col\">Issue</th>\
         <th scope=\"col\" class=\"fix\">Fixed by</th></tr></thead>"
    );
    let issue = |number: u64| report.issues.iter().find(|i| i.number == number);
    let thumbs = |problem: &crate::problems::Problem| -> u64 {
        problem
            .issues
            .iter()
            .filter_map(|n| issue(*n))
            .map(|i| i.votes)
            .sum()
    };
    let mut problems: Vec<(usize, &crate::problems::Problem)> =
        report.problems.iter().enumerate().collect();
    problems.sort_by_key(|(_, p)| (std::cmp::Reverse(thumbs(p)), p.issues[0]));
    for (index, problem) in problems {
        let issues: Vec<&IssueReport> = problem.issues.iter().filter_map(|n| issue(*n)).collect();
        let mut fixes: Vec<(u64, How)> = Vec::new();
        for issue in &issues {
            for &(number, found) in &issue.fixed_by {
                if !fixes.iter().any(|(n, _)| *n == number) {
                    fixes.push((number, found));
                }
            }
        }
        let size = |n: u64| report.change(n).map_or(f64::MAX, |c| c.size.effective);
        fixes.sort_by(|a, b| size(a.0).total_cmp(&size(b.0)).then(a.0.cmp(&b.0)));
        let topics = topics_attr(issues.iter().flat_map(|i| report.issue_topics(i)));
        let _ = writeln!(
            out,
            "<tbody class=\"problem\"{topics}>\n<tr><td class=\"issue\">"
        );
        for issue in &issues {
            let votes = match issue.votes {
                0 => "no thumbs-up".to_string(),
                1 => "1 thumbs-up".to_string(),
                n => format!("{n} thumbs-up"),
            };
            // Each issue is tagged with its own topics, so under a topic
            // filter a problem shows, and counts, only its issues of that
            // topic.
            let text = headline(
                "issue",
                issue.number,
                &issue.title,
                issue.rungs.as_ref(),
                issue.unwritten,
            );
            let _ = writeln!(
                out,
                "<p id=\"issue-{0}\"{3}><a href=\"{1}\">#{0}</a> {2} <small>{votes}</small></p>",
                issue.number,
                esc(&issue.url),
                text,
                tags("data-issue-topics", report.issue_topics(issue))
            );
        }
        if issues.len() > 1 {
            let words: Vec<String> = problem
                .words
                .iter()
                .map(|w| format!("\"{}\"", esc(w)))
                .collect();
            let _ = writeln!(
                out,
                "<small class=\"note\">These {} issues are one problem: their titles mention {}, \
                 and one pull request fixes more than one of them. A topic filter shows only the \
                 issues in that topic.</small>",
                issues.len(),
                words.join(", ")
            );
        }
        let _ = writeln!(out, "</td><td class=\"fix\">");
        for (i, (number, found)) in fixes.iter().enumerate() {
            let Some(change) = report.change(*number) else {
                continue;
            };
            let smallest = if i == 0 && fixes.len() > 1 {
                "<span class=\"tag\">smallest</span> "
            } else {
                ""
            };
            let mut notes = vec![
                size_note(report, change),
                format!(
                    "{} lane, {} of {}",
                    change.lane.name(),
                    change.rank,
                    report.lanes.get(&change.lane).map_or(0, Vec::len)
                ),
                fixes_how(*found).to_string(),
            ];
            let solves = report.solves(*number);
            let here = issues
                .iter()
                .filter(|i| i.fixed_by.iter().any(|(n, _)| n == number))
                .count();
            if solves.len() > 1 {
                let others: Vec<String> = solves
                    .iter()
                    .filter(|p| **p != index)
                    .filter_map(|p| report.problems[*p].issues.first())
                    .map(|n| format!("<a href=\"#issue-{n}\">#{n}</a>"))
                    .collect();
                notes.push(format!(
                    "solves {} problems: this one and {}",
                    solves.len(),
                    others.join(", ")
                ));
            }
            if here > 1 {
                notes.push(format!("fixes {here} of this problem's issues"));
            }
            let _ = writeln!(
                out,
                "<p>{smallest}{} {} <small>{}</small></p>",
                link(*number),
                esc(&change.title),
                notes.join("; ")
            );
        }
        let _ = writeln!(out, "</td></tr>\n</tbody>");
    }
    let _ = writeln!(out, "</table></div>\n</section>");
}

/// The unclaimed issues: open issues that no open pull request fixes, the
/// most wanted first, as a table whose columns sort. Each row says who
/// opened it and when, its labels and topics, the open pull requests that
/// mention it, and the open issues its title is like.
fn unclaimed(out: &mut String, report: &Report) {
    let n = report.unclaimed.len();
    let voted = report.unclaimed.iter().filter(|i| i.votes > 0).count();
    let mentioned = report
        .unclaimed
        .iter()
        .filter(|i| !i.mentioned_by.is_empty())
        .count();
    let like_fixed = report
        .unclaimed
        .iter()
        .filter(|i| i.alike.iter().any(|a| a.fixed))
        .count();
    let closable = report
        .unclaimed
        .iter()
        .filter(|i| !i.may_close.is_empty())
        .count();
    let _ = writeln!(
        out,
        "<section id=\"unclaimed\" class=\"tab\">\n<h2>Open issues with no fix: \
         <span class=\"shown\">{n}</span></h2>\n<p class=\"intro\">Open issues that no open pull \
         request claims: none closes it, names it in its title, or says it fixes it in its \
         description or commits. GitHub's own search for issues without a linked pull request \
         misses the ones a pull request only names in its text; this list doesn't. The most \
         wanted come first: by thumbs-up, then comments, then the oldest. A column's heading \
         sorts by it. An issue that an open pull request mentions only in its description, \
         which leaves it unclaimed, says so, and so does one whose title is like another open \
         issue's, which may report the same thing.</p>\n\
         <p>{}; {voted} {} thumbs-up, {mentioned} \
         {} mentioned by an open pull request, and {like_fixed} {} a title like an issue that \
         does have a fix. {closable} <span class=\"tag\">may close</span> without a change: \
         quiet for a year or more with no thumbs-up, and a question, or without comments, or \
         opened by an account that is gone. Someone still has to decide; this says where to \
         look first.</p>",
        no_fix_waiting(n, report.open_issues),
        if voted == 1 { "has" } else { "have" },
        if mentioned == 1 { "is" } else { "are" },
        if like_fixed == 1 { "has" } else { "have" },
    );

    if report.unclaimed.is_empty() {
        let _ = writeln!(out, "</section>");
        return;
    }
    if closable > 0 {
        let _ = writeln!(
            out,
            "<p class=\"only-close\"><label><input type=\"checkbox\" id=\"only-close\" \
             autocomplete=\"off\"> Only the \
             <span class=\"close-count\">{closable}</span> that may close</label></p>"
        );
    }
    let column = |key: &str, name: &str, small: &str, sorted: bool, class: &str| {
        format!(
            "<th scope=\"col\" class=\"{class}\" data-key=\"{key}\" aria-sort=\"{}\"><button \
             type=\"button\" class=\"sort\" title=\"Sort by {}\">{name}<span class=\"arrow\" \
             aria-hidden=\"true\">{}</span></button><small>{small}</small></th>",
            if sorted { "descending" } else { "none" },
            name.to_ascii_lowercase(),
            if sorted { " &darr;" } else { "" }
        )
    };
    let _ = writeln!(
        out,
        "<table class=\"rows issues sortable\">\n<colgroup><col>\
         <col class=\"c-count\"><col class=\"c-count\"><col class=\"c-opened\">\
         <col class=\"c-opened\"></colgroup>\n\
         <thead><tr><th scope=\"col\" class=\"pr\">Issue<small>who, when, and what else \
         touches it</small></th>{}{}{}{}</tr></thead>\n<tbody>",
        column("votes", "Thumbs-up", "on the issue", true, "num"),
        column("comments", "Comments", "on the issue", false, "num"),
        column("age", "Opened", "oldest first", false, "num date"),
        column("quiet", "Quiet since", "longest first", false, "num date"),
    );
    for (i, issue) in report.unclaimed.iter().enumerate() {
        let days = issue.age_days;
        let mut notes = vec![format!(
            "opened {} by {}",
            ago(days),
            issue.author.as_deref().unwrap_or("a deleted account")
        )];
        if !issue.labels.is_empty() {
            notes.push(issue.labels.join(", "));
        }
        if !issue.topics.is_empty() {
            notes.push(issue.topics.join(", "));
        }
        if !issue.may_close.is_empty() {
            notes.push(format!("may close: {}", issue.may_close.join(", ")));
        }
        let mut notes: Vec<String> = notes.iter().map(|note| esc(note)).collect();
        if !issue.mentioned_by.is_empty() {
            // A report of chosen changes leaves the others off the page, and
            // the unclaimed list is about every open one: link those to
            // GitHub.
            let mentioned: Vec<String> = (issue.mentioned_by.iter())
                .map(|&n| {
                    if report.change(n).is_some() {
                        link(n)
                    } else {
                        format!(
                            "<a href=\"https://github.com/{}/pull/{n}\">#{n}</a>",
                            esc(&report.repository)
                        )
                    }
                })
                .collect();
            notes.push(format!("mentioned, not fixed, by {}", mentioned.join(", ")));
        }
        for like in &issue.alike {
            // An unclaimed issue is on this tab, and a fixed one on the
            // Issues tab when its fix is in the report; otherwise GitHub.
            let on_page = !like.fixed || report.issues.iter().any(|i| i.number == like.number);
            let href = if on_page {
                format!("#issue-{}", like.number)
            } else {
                format!(
                    "https://github.com/{}/issues/{}",
                    esc(&report.repository),
                    like.number
                )
            };
            notes.push(format!(
                "title like <a href=\"{href}\">#{}</a> ({}), which {}",
                like.number,
                esc(&like.words.join(", ")),
                if like.fixed {
                    "has a fix waiting"
                } else {
                    "has none either"
                }
            ));
        }
        let opened = issue.created_at.strftime("%Y-%m-%d").to_string();
        let quiet = issue.updated_at.strftime("%Y-%m-%d").to_string();
        let close = if issue.may_close.is_empty() {
            ""
        } else {
            " data-close=\"1\""
        };
        let tag = if issue.may_close.is_empty() {
            ""
        } else {
            " <span class=\"tag\">may close</span>"
        };
        let text = headline(
            "issue",
            issue.number,
            &issue.title,
            issue.rungs.as_ref(),
            issue.unwritten,
        );
        let _ = writeln!(
            out,
            "<tr id=\"issue-{0}\"{1}{close} data-order=\"{i}\" data-votes=\"{2}\" \
             data-comments=\"{3}\" data-age=\"{days}\" data-quiet=\"{7}\"><td class=\"issue\">\
             <a href=\"{4}\">#{0}</a> {5}{tag}<br><small>{6}</small></td>\
             <td class=\"num\">{2}</td><td class=\"num\">{3}</td>\
             <td class=\"num date\"><time datetime=\"{opened}\">{opened}</time></td>\
             <td class=\"num date\"><time datetime=\"{quiet}\">{quiet}</time></td></tr>",
            issue.number,
            topics_attr(issue.topics.iter().map(String::as_str)),
            issue.votes,
            issue.comments,
            esc(&issue.url),
            text,
            notes.join(" &middot; "),
            issue.quiet_days,
        );
    }
    let _ = writeln!(out, "</tbody>\n</table>\n</section>");
}

/// "In all, 3 of the 9 open issues have no fix waiting": the noun goes
/// with the open issues, the verb with how many are unclaimed.
fn no_fix_waiting(unclaimed: usize, open: usize) -> String {
    format!(
        "In all, {unclaimed} of the {open} open {} {} no fix waiting",
        if open == 1 { "issue" } else { "issues" },
        if unclaimed == 1 { "has" } else { "have" }
    )
}

/// `today`, `3 days ago`, `2 months ago`, `1 year ago`, `3 years ago`.
fn ago(days: i64) -> String {
    match days {
        0 => "today".to_string(),
        1 => "yesterday".to_string(),
        2..=30 => format!("{days} days ago"),
        // 360 to 364 days would be a twelfth month; they stay 11 months,
        // since a year starts at 365.
        31..=364 => match (days / 30).min(11) {
            1 => "1 month ago".to_string(),
            months => format!("{months} months ago"),
        },
        _ => match days / 365 {
            1 => "1 year ago".to_string(),
            years => format!("{years} years ago"),
        },
    }
}

/// A change's effective size and review time: `21 lines, 3 min`. When some
/// of its lines count for less than source, as a vendored kernel's do, its
/// raw line counts and its lines by class follow: `0 lines, 1 min (+322
/// -232: generated 554 at 0)`. For a stacked change, these count only its
/// own commits, as its size does.
fn size_note(report: &Report, change: &ChangeReport) -> String {
    let at_least = if change.partial { "at least " } else { "" };
    let note = format!(
        "{at_least}{:.0} lines, {}",
        change.size.effective,
        review_time(&change.size)
    );
    if change
        .size
        .classes
        .keys()
        .all(|c| *c == crate::scores::SOURCE)
    {
        return note;
    }
    let (additions, deletions, own) = match report.stack(change.number) {
        Some(stack) if change.own_commits => {
            (stack.additions, stack.deletions, " in its own commits")
        }
        _ => (change.additions, change.deletions, ""),
    };
    format!(
        "{note} (+{additions} -{deletions}{own}: {})",
        esc(&describe_classes(&change.size))
    )
}

/// How a fix was found, phrased from the issue's side.
fn fixes_how(how: How) -> &'static str {
    match how {
        How::Closes => "closes it",
        How::Title => "says so in its title",
        How::Body => "says so in its description",
        How::Commit => "says so in a commit",
    }
}

/// The Dependencies tab: dependencies bumped by several changes first,
/// then those bumped by one.
fn dependencies(out: &mut String, report: &Report) {
    let (several, one): (Vec<&BumpedDependency>, Vec<&BumpedDependency>) =
        report.bumped.iter().partition(|b| b.changes.len() > 1);
    let _ = writeln!(
        out,
        "<section id=\"dependencies\" class=\"tab\">\n<h2>Dependency bumps: \
         <span class=\"shown\">{}</span></h2>\n<p class=\"intro\">Open pull requests that \
         change the required version of a dependency in a Cargo manifest, whether from \
         Dependabot or anyone else. Pull requests that bump a dependency in the same manifest \
         conflict, since each changes the same line: one gets merged and the others are rebased \
         or closed. Bumps in different manifests can all be merged, though the manifests may \
         then require different versions. A pull request that changes more than the manifests \
         usually includes the code changes the new version needs. The version on the base \
         branch shows whether a bump is still needed.</p>",
        report.bumped.len()
    );
    let _ = writeln!(
        out,
        "<section class=\"part\">\n<h3>Bumped by several pull requests: \
         <span class=\"shown\">{}</span></h3>",
        several.len()
    );
    for bumped in &several {
        let _ = writeln!(
            out,
            "<div class=\"entry\"{}>\n<h4 id=\"dep-{1}\">{1}</h4>",
            change_topics(report, &bumped.changes),
            esc(&bumped.name)
        );
        let note = if bumped.conflicts.is_empty() {
            "No conflict: each bumps it in a different manifest.".to_string()
        } else {
            let manifests: Vec<String> = bumped
                .conflicts
                .iter()
                .map(|m| format!("<code>{}</code>", esc(m)))
                .collect();
            format!(
                "They conflict: more than one bumps it in {}.",
                manifests.join(", ")
            )
        };
        let _ = writeln!(out, "<p class=\"note\">{note}</p>");
        bump_table(out, report, bumped, false);
        let _ = writeln!(out, "</div>");
    }
    let _ = writeln!(
        out,
        "</section>\n<section class=\"part\">\n<h3>Bumped by one: \
         <span class=\"shown\">{}</span></h3>",
        one.len()
    );
    if !one.is_empty() {
        let _ = writeln!(out, "<div class=\"scroll\">");
        bump_head(out, true);
        for bumped in &one {
            bump_rows(out, report, bumped, true);
        }
        let _ = writeln!(out, "</tbody>\n</table></div>");
    }
    let _ = writeln!(out, "</section>\n</section>");
}

fn repeats(out: &mut String, report: &Report) {
    let repeats = &report.repeats;
    let settings = &repeats.settings;
    let skipped = match settings.skip.as_slice() {
        [] => String::new(),
        [one] => format!(" outside {}", esc(one)),
        [rest @ .., last] => format!(" outside {} and {}", esc(&rest.join(", ")), esc(last)),
    };
    let unparsed = if repeats.unparsed.is_empty() {
        String::new()
    } else {
        let files: Vec<String> = repeats
            .unparsed
            .iter()
            .map(|f| format!("<code>{}</code>", esc(f)))
            .collect();
        format!(
            " These files could not be parsed and were not compared: {}.",
            files.join(", ")
        )
    };
    let _ = writeln!(
        out,
        "<section id=\"repeats\" class=\"tab\">\n<h2>Repeated code: <span class=\"shown\">{}\
         </span></h2>\n<p class=\"intro\">Code written in several places across the {} \
         Rust files{skipped} at <code>{}</code> that is similar enough for one shared version to \
         replace it. Similar copies may still use different types under the same names (a model \
         and its quantized variant, for example); the shared version would then be generic over \
         those types. Two items (functions or types) count as copies when they share at least \
         {}% of their 8-token sequences, after replacing the names of variables and fields, \
         numbers and strings, while keeping keywords, type names and the names of what they \
         call. Functions are compared by their bodies. Items shorter than {} tokens are not \
         compared. Copies linked by similarity form a family, named after its most common item \
         name, and families are grouped by the type their items belong to, largest potential \
         saving first. A shared version is a copy outside the end points, which the others \
         could call. When a topic is selected, only the groups its pull requests edit, copy or \
         replace are shown, each with all of its families. A family's end points are those its \
         copies are in, such as models; the filter of end points shows only the families of \
         one kind, and the counts for them.{unparsed}</p>\n<p class=\"note\">{} Of the open pull \
         requests, {} copies of repeated code, and {} <a href=\"#check-copies-code\">code from \
         other files</a>.</p>{}",
        repeats.pieces.len(),
        repeats.files,
        esc(&report.rev),
        percent(settings.similarity),
        settings.min_tokens,
        by_class(repeats, |totals, class| {
            format!(
                "{}{} families containing {} copies in {}, out of {} items compared; one shared \
                 version per family would replace {} lines. {} families already have a shared \
                 version, and open pull requests edit {} families.",
                match class {
                    Some(class) => format!("{}, ", capitalized(&within(class))),
                    None => String::new(),
                },
                totals.families,
                totals.copies,
                counted(totals.files, "file"),
                repeats.items,
                totals.replaced,
                totals.shared,
                totals.edited
            )
        }),
        match report.changes.iter().filter(|c| c.replaced > 0).count() {
            1 => "1 replaces".to_string(),
            n => format!("{n} replace"),
        },
        match report
            .changes
            .iter()
            .filter(|c| c.checks.iter().any(|check| check.name() == "copies-code"))
            .count()
        {
            1 => "1 copies".to_string(),
            n => format!("{n} copy"),
        },
        pick_class(repeats),
    );
    for piece in &repeats.pieces {
        // The open pull requests that edit, add or replace its copies, or
        // add a shared version.
        let mut changes: Vec<u64> = piece
            .families
            .iter()
            .flat_map(|f| {
                (f.changes.iter().copied())
                    .chain(f.adding.iter().map(|c| c.number))
                    .chain(f.sharing.iter().map(|c| c.number))
                    .chain(f.replacing.iter().map(|c| c.number))
            })
            .collect();
        changes.sort_unstable();
        changes.dedup();
        // A piece with families of several classes has a note for each,
        // which the filter of end points shows in place of the whole's.
        let classes: BTreeSet<Option<&str>> =
            piece.families.iter().map(|f| f.class.as_deref()).collect();
        let note = if classes.len() < 2 {
            piece_note(piece)
        } else {
            let mut note = format!("<span data-class-totals=\"\">{}</span>", piece_note(piece));
            for class in classes {
                let part = Piece {
                    name: piece.name.clone(),
                    families: (piece.families.iter())
                        .filter(|f| f.class.as_deref() == class)
                        .cloned()
                        .collect(),
                };
                let _ = write!(
                    note,
                    "<span data-class-totals=\"{}\" class=\"off-class\">{}</span>",
                    esc(class_key(class)),
                    piece_note(&part)
                );
            }
            note
        };
        let _ = writeln!(
            out,
            "<div class=\"entry\"{}>\n<h3 id=\"{}\">{}</h3>\n<p class=\"note\">{note}</p>\n\
             <table class=\"repeats\">\n\
             <thead><tr><th scope=\"col\">Item</th><th scope=\"col\">Copies</th>\
             <th scope=\"col\">Lines each</th><th scope=\"col\">Replaced</th>\
             <th scope=\"col\">Shared version</th><th scope=\"col\">Open pull requests\
             </th></tr></thead>\n<tbody>",
            change_topics(report, &changes),
            repeat_id(&piece.name),
            esc(&piece.name),
        );
        for family in &piece.families {
            let others = family.other_names();
            let also = if others.is_empty() {
                String::new()
            } else {
                let shown: Vec<String> = others
                    .iter()
                    .take(3)
                    .map(|n| format!("<code>{}</code>", esc(n)))
                    .collect();
                let more = others.len().saturating_sub(3);
                format!(
                    "<br><small>also {}{}</small>",
                    shown.join(", "),
                    if more > 0 {
                        format!(" and {more} more")
                    } else {
                        String::new()
                    }
                )
            };
            let copies: Vec<String> = family
                .copies
                .iter()
                .map(|copy| {
                    let shared = if copy.endpoint.is_none() && !family.shared().is_empty() {
                        ", shared"
                    } else {
                        ""
                    };
                    format!(
                        "<li>{} <code>{}</code>, {} lines, {}% similar{shared}</li>",
                        blob(report, copy),
                        esc(&copy.item),
                        copy.lines(),
                        percent(copy.similarity)
                    )
                })
                .collect();
            let lines: Vec<usize> = family.copies.iter().map(|c| c.lines()).collect();
            let (least, most) = (
                lines.iter().min().copied().unwrap_or(0),
                lines.iter().max().copied().unwrap_or(0),
            );
            let each = if least == most {
                least.to_string()
            } else {
                format!("{least} to {most}")
            };
            let shared: Vec<String> = family
                .shared()
                .into_iter()
                .map(|c| blob(report, c))
                .collect();
            let shared = if shared.is_empty() {
                "none".to_string()
            } else {
                shared.join("<br>")
            };
            let editing = family_changes(family);
            let _ = writeln!(
                out,
                "<tr data-class=\"{}\"><td><code>{}</code>{also}<details><summary>The copies\
                 </summary><ul>{}</ul></details></td><td>{} in {}</td><td>{each}</td><td>{}</td>\
                 <td>{shared}</td><td>{editing}</td></tr>",
                esc(class_key(family.class.as_deref())),
                esc(family.name()),
                copies.join(""),
                family.copies.len(),
                counted(family.files(), "file"),
                family.replaced()
            );
        }
        let _ = writeln!(out, "</tbody>\n</table>\n</div>");
    }
    let _ = writeln!(out, "</section>");
}

/// The open pull requests that edit a family's copies, add copies of it,
/// replace them, and add a shared version of it, each list labelled, with
/// how many each adds or replaces when more than one: `add 3 copies: #12
/// (2), #15`.
fn family_changes(family: &Family) -> String {
    let mut lists = Vec::new();
    if !family.changes.is_empty() {
        lists.push(format!("edit: {}", links(&family.changes)));
    }
    for (verb, counted, noun) in [
        ("add", &family.adding, ("copy", "copies")),
        ("replace", &family.replacing, ("copy", "copies")),
        (
            "add",
            &family.sharing,
            ("shared version", "shared versions"),
        ),
    ] {
        if counted.is_empty() {
            continue;
        }
        let each: Vec<String> = counted
            .iter()
            .map(|c| match c.count {
                1 => link(c.number),
                n => format!("{} ({n})", link(c.number)),
            })
            .collect();
        lists.push(format!(
            "{verb} {}: {}",
            counted_as(repeats::total(counted), noun.0, noun.1),
            each.join(", ")
        ));
    }
    if lists.is_empty() {
        return "none".to_string();
    }
    lists
        .iter()
        .map(|list| format!("<div>{list}</div>"))
        .collect()
}

/// A copy, linked to its lines on GitHub at the commit the report compares
/// with.
fn blob(report: &Report, copy: &CodeCopy) -> String {
    format!(
        "<a href=\"https://github.com/{}/blob/{}/{}#L{}-L{}\"><code>{}</code>:{}</a>",
        esc(&report.repository),
        esc(&report.commit),
        esc(&copy.file),
        copy.start,
        copy.end,
        esc(&copy.file),
        copy.start
    )
}

/// The items a change adds that copy existing code, each with a link to
/// the code it most resembles, and that code's family and shared version.
fn copies_evidence(report: &Report, copies: &[Added]) -> String {
    let items: String = copies
        .iter()
        .map(|added| {
            let like = &added.like;
            let of = match &added.family {
                Some(family) => {
                    let shared = match family.shared.first() {
                        Some(shared) => format!("; the shared version is {}", blob(report, shared)),
                        None => String::new(),
                    };
                    format!(
                        ", one of <a href=\"#{}\">{} copies</a>{shared}",
                        repeat_id(&family.piece),
                        family.copies
                    )
                }
                None => String::new(),
            };
            format!(
                "<li><code>{}</code> in <code>{}</code>, {}% like <code>{}</code> in {}{of}</li>",
                esc(&added.item),
                esc(&added.file),
                percent(like.similarity),
                esc(&like.item),
                blob(report, like)
            )
        })
        .collect();
    format!(
        "<details><summary>{} resembling code in other files</summary><ul>{items}</ul></details>",
        counted(copies.len(), "item")
    )
}

/// The HTML id of a piece of repeated code: `repeat-` followed by its name,
/// with every character other than an ASCII letter, digit or `_` replaced
/// by `-`, so the page's links to it work.
fn repeat_id(name: &str) -> String {
    let slug: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' {
                c
            } else {
                '-'
            }
        })
        .collect();
    format!("repeat-{slug}")
}

/// A share from 0 to 1 as a whole percentage.
fn percent(share: f64) -> String {
    format!("{:.0}", share * 100.0)
}

/// A note on a bump, given `now`, the version the revision requires: empty
/// when the bump is still needed. "Past" means beyond `to` in the bump's
/// direction: newer for an upgrade, older for a downgrade.
fn describe_now(bump: &BumpReport, now: &str) -> &'static str {
    let read = |requirement: &str| version(requirement).ok_or_else(|| requirement.to_string());
    let (now, from, to) = (read(now), read(&bump.from), read(&bump.to));
    if now == from {
        ""
    } else if now == to {
        ", already applied"
    } else if let (Ok(now), Ok(from), Ok(to)) = (now, from, to)
        && ((to > from && now > to) || (to < from && now < to))
    {
        ", already past this"
    } else {
        ", changed since the bump"
    }
}

/// Whether a bump requires an older version than before, as #3738 takes
/// symphonia from 0.6.0 to 0.5.4.
fn is_downgrade(bump: &BumpReport) -> bool {
    version(&bump.to)
        .zip(version(&bump.from))
        .is_some_and(|(to, from)| to < from)
}

/// A requirement's version as a list of numbers, without its operator or
/// trailing zeros, so that `3`, `3.0` and `^3` are the same version and
/// versions compare as if padded with zeros: `=0.3.104` is `[0, 3, 104]`.
/// `None` for any other requirement, such as `>=1, <2`.
fn version(requirement: &str) -> Option<Vec<u64>> {
    let mut parts: Vec<u64> = requirement
        .trim_start_matches(['=', '^', '~', ' '])
        .split('.')
        .map(|part| part.parse().ok())
        .collect::<Option<_>>()?;
    while parts.last() == Some(&0) {
        parts.pop();
    }
    Some(parts)
}

fn bump_head(out: &mut String, named: bool) {
    let dependency = if named {
        "<th scope=\"col\">Dependency</th>"
    } else {
        ""
    };
    let _ = writeln!(
        out,
        "<table class=\"bumps\">\n<thead><tr>{dependency}<th scope=\"col\">Pull request</th>\
         <th scope=\"col\">Bump</th><th scope=\"col\">Besides manifests</th><th scope=\"col\">Size</th></tr></thead>\n<tbody>"
    );
}

fn bump_table(out: &mut String, report: &Report, bumped: &BumpedDependency, named: bool) {
    bump_head(out, named);
    bump_rows(out, report, bumped, named);
    let _ = writeln!(out, "</tbody>\n</table>");
}

/// A row for each change that bumps `bumped`. With `named`, the rows stand
/// alone rather than inside a dependency's entry, so each row names the
/// dependency and is tagged with its change's topics.
fn bump_rows(out: &mut String, report: &Report, bumped: &BumpedDependency, named: bool) {
    for &number in &bumped.changes {
        let Some(change) = report.change(number) else {
            continue;
        };
        let bumps: Vec<&BumpReport> = change
            .bumps
            .iter()
            .filter(|b| b.name == bumped.name)
            .collect();
        let what: Vec<String> = bumps
            .iter()
            .map(|b| {
                let manifests = b.manifests.len();
                let place = if manifests == 1 {
                    esc(&b.manifests[0])
                } else {
                    format!("{manifests} manifests")
                };
                let now = match &b.now {
                    Some(now) => format!(
                        "{} has {}{}",
                        esc(&report.rev),
                        esc(now),
                        describe_now(b, now)
                    ),
                    None => format!("{} doesn't list it", esc(&report.rev)),
                };
                let down = if is_downgrade(b) { ", a downgrade" } else { "" };
                format!(
                    "<p>{} to {}{down} <small>in {place}; {now}</small></p>",
                    esc(&b.from),
                    esc(&b.to)
                )
            })
            .collect();
        let beyond = match change.beyond_manifests {
            0 => "nothing".to_string(),
            n => format!("{n} file{}", plural(n)),
        };
        let (cell, tags) = if named {
            (
                format!(
                    "<th scope=\"row\" id=\"dep-{0}\">{0}</th>",
                    esc(&bumped.name)
                ),
                change_topics(report, &[number]),
            )
        } else {
            (String::new(), String::new())
        };
        let _ = writeln!(
            out,
            "<tr{tags}>{cell}<td>{}</td><td class=\"bump\">{}</td><td>{beyond}</td>\
             <td>{}</td></tr>",
            member_with(
                report,
                number,
                &format!(
                    ", by {}",
                    esc(change.author.as_deref().unwrap_or("unknown"))
                )
            ),
            what.join(""),
            size_note(report, change)
        );
    }
}

/// A change as a list entry: link, title, lane, place and risk tier.
fn member(report: &Report, number: u64) -> String {
    member_with(report, number, "")
}

/// A change as a list entry, as [`member`], with `more` after its risk
/// tier.
fn member_with(report: &Report, number: u64, more: &str) -> String {
    match report.change(number) {
        Some(change) => format!(
            "{} {} <small>{} lane, place {}; {} risk{more}</small>",
            link(number),
            esc(&change.title),
            change.lane.name(),
            change.rank,
            change.risk.tier.name()
        ),
        None => format!("#{number} (not reported){more}"),
    }
}

/// How descriptions declare stacks, as a clause to follow "Stacked pull
/// requests contain other pull requests' commits"; empty when the target
/// has no phrases for declaring them.
fn declared(phrases: &[String]) -> String {
    let quoted: Vec<String> = phrases.iter().map(|p| format!("\"{p}\"")).collect();
    match quoted.as_slice() {
        [] => String::new(),
        [one] => format!(
            ", or declare in their description that they build on them, on a line starting \
             with {one} with its checkbox unticked"
        ),
        [rest @ .., last] => format!(
            ", or declare in their description that they build on them, on a line starting \
             with {} or {last} with its checkbox unticked",
            rest.join(", ")
        ),
    }
}

/// A link to a change's row.
fn link(number: u64) -> String {
    format!("<a href=\"#pr-{number}\">#{number}</a>")
}

fn links(numbers: &[u64]) -> String {
    let all: Vec<String> = numbers.iter().map(|&n| link(n)).collect();
    all.join(", ")
}

/// What a stacked change is built on, with its bases linked.
fn stacked(stack: &Stack) -> String {
    let text = describe_stack(stack);
    let own = text.split_once(": ").map_or("", |(_, own)| own);
    format!("stacked on {}: {}", links(&stack.bases), esc(own))
}

fn plural(n: usize) -> &'static str {
    if n == 1 { "" } else { "s" }
}

fn capitalized(word: &str) -> String {
    let mut chars = word.chars();
    chars.next().map_or_else(String::new, |first| {
        first.to_ascii_uppercase().to_string() + chars.as_str()
    })
}

/// `text` escaped for HTML text and attribute values: markup characters
/// are escaped, non-ASCII characters become character references, and
/// control characters, which HTML doesn't allow, become the replacement
/// character.
pub(super) fn esc(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            ' '..='~' | '\n' | '\t' => out.push(c),
            c if c.is_control() => out.push_str("&#xfffd;"),
            c => {
                let _ = write!(out, "&#x{:x};", c as u32);
            }
        }
    }
    out
}

/// "How to read this page": a few lines on how the page works, then each
/// term with a short definition, which the script also shows on hover,
/// and the target's rules for it from its config. Each term has an id the
/// page links to. The section is folded, and the script hides it behind
/// the help button once a reader has seen it.
fn help(out: &mut String, report: &Report) {
    let rules = &report.rules;
    let listed = |names: &[String]| {
        let names: Vec<&str> = names.iter().map(String::as_str).collect();
        match names.as_slice() {
            [] => String::new(),
            [one] => (*one).to_string(),
            [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
        }
    };
    let unbatched = if rules.unbatched.is_empty() {
        String::new()
    } else {
        format!(
            ", including low-risk changes of type {}, which are never batched because each \
             needs its own measurements",
            listed(&rules.unbatched)
        )
    };
    let weights = &report.rank_weights;
    let power = |exponent: f64| {
        if exponent == 1.0 {
            String::new()
        } else {
            format!("^{exponent}")
        }
    };
    let score = format!(
        "(1 + votes){} x (1 + conflicts){} x (1 + copies replaced){} / review hours{}. One is \
         added to each count so that none can make the score 0, and a review counts as at least \
         a minute, so a pull request with no votes, conflicts or copies replaced that takes an \
         hour scores 1. The target sets each factor's exponent, here votes {}, conflicts {}, \
         copies replaced {} and review hours {}; an exponent of 0 leaves the factor out",
        power(weights.votes),
        power(weights.conflicts),
        power(weights.replaced),
        power(weights.hours),
        weights.votes,
        weights.conflicts,
        weights.replaced,
        weights.hours
    );
    // How fixes come first, when the target puts them first.
    let first = match weights.fixes_first {
        None => String::new(),
        Some(least) => {
            let weighed: Vec<String> = (Severity::ALL.iter())
                .filter(|severity| severity.at_least(least))
                .map(|&severity| {
                    format!("{} {}", severity.problem(), weights.severity.of(severity))
                })
                .collect();
            let radius = if weights.radius > 0.0 {
                format!(
                    " and by (1 + blast radius){}, so that a fix that reaches much of the code \
                     comes before one that reaches little",
                    power(weights.radius)
                )
            } else {
                String::new()
            };
            format!(
                " {} come first in their lane, before the other pull requests, and their score \
                 is multiplied by the weight of their severity ({}){radius}. Among the other \
                 pull requests, a fix is ordered like any change.",
                capitalized(&least.and_worse()),
                listed(&weighed)
            )
        }
    };
    let careful = if rules.careful.is_empty() {
        "a careful file (this target names none)".to_string()
    } else {
        format!("a careful file ({})", listed(&rules.careful))
    };
    let low_types = if rules.low_types.is_empty() {
        String::new()
    } else {
        format!(
            ", has only the types {} with at most {} lines of shared source",
            listed(&rules.low_types),
            rules.small
        )
    };
    // What keeps a change to one end point from being low risk, and what
    // counts as shared source. Both depend on whether the target names end
    // points that other code runs on.
    let (contained, medium, shared) = if rules.depended_on.is_empty() {
        (
            "edits at most one end point and no shared source".to_string(),
            "it edits shared source, or more than one end point".to_string(),
            "source files outside every end point, plus careful files".to_string(),
        )
    } else {
        let runs_on = listed(&rules.depended_on);
        (
            format!(
                "edits at most one end point (other than the {runs_on}, which other code runs \
                 on) and no shared source"
            ),
            format!("it edits shared source, more than one end point, or one of the {runs_on}"),
            format!("source files outside every end point, the {runs_on}, and careful files"),
        )
    };
    let mut terms = vec![
        (
            "lane",
            "Lanes and places",
            format!(
                "High-risk changes go to the careful lane. Low-risk changes go to the fast lane, \
                 to be reviewed in batches: several small changes read and merged in one \
                 sitting. Everything else goes to the standard lane{unbatched}.{} Within a lane, \
                 pull requests are ordered by score: {score}. Ties go to the quicker review, then \
                 the older pull request, and drafts go last.{first} Two rules then adjust the \
                 order: a pull request comes after the ones it is stacked on, and the members of \
                 a cluster of duplicates follow the first of them in the lane, so copies of the \
                 same work are reviewed together. Each place comes with the reason for it.",
                waiting_rule(report)
            ),
        ),
        (
            "reach",
            "Reach and end points",
            format!(
                "End points are the units that reach is counted in{}. Shared files, which other \
                 code depends on, belong to no end point. A pull request's reach is the end \
                 points it adds, the ones it edits, and the ones it reaches: those whose code \
                 uses code it edits, directly or through other code. A change to a function that \
                 many end points call reaches all of them. The Reach column \
                 shows the ones it adds (+N) and edits (~N), then its blast radius: for each kind \
                 of end point, the ones it edits that the revision still has, plus the ones it \
                 reaches. The end points it only reaches don't affect its risk tier. {}",
                kinds(report, "and"),
                match &report.graph.error {
                    Some(_) => "The code graph was not built for this report, so no end points \
                                are reached through code."
                        .to_string(),
                    None => format!(
                        "Uses come from a graph of the {} items in the code at the revision, \
                         linking each item to the items its code refers to. A path refers to \
                         what its file imports or defines; a method call refers to every method \
                         of that name on the types the item mentions, or that the signatures of \
                         the code it calls mention. This is approximate: a call through a value \
                         whose type none of those mention is missed, every method of that name \
                         on such a type counts as called, and every path counts, regardless of \
                         the config.",
                        report.graph.items
                    ),
                }
            ),
        ),
        (
            "effective-lines",
            "Size: effective lines",
            format!(
                "Lines added and removed, weighted by file type: source counts in full, while \
                 tests, examples, docs and generated code count less. Review time assumes {:.0} \
                 effective lines an hour. One review covers at most {:.0}; a pull request with \
                 more is too large for one review. A stacked pull request counts only its own \
                 commits.",
                report.lines_per_hour, report.one_review
            ),
        ),
        (
            "tier",
            "Risk tier",
            format!(
                "Shown as H, M or L, by letter as well as color. High if it changes {careful}, \
                 or edits at least {:.0}% of some kind's end points (and at least three of them); \
                 a high-risk change that includes tests and at most {} lines of shared source is \
                 lowered to medium. Low if it only adds end points{low_types}, or {contained}. \
                 Otherwise medium, because {medium}; each row gives the reason. Shared source is \
                 code that other code depends on: {shared}.",
                rules.wide * 100.0,
                rules.small
            ),
        ),
        (
            "types",
            "Types",
            format!(
                "The kind of change, worked out from the pull request's paths and title using \
                 the target's rules: {}. A pull request can have several types, or none.",
                listed(&rules.types)
            ),
        ),
        (
            "checks",
            "Checks",
            "Principles a pull request breaks, each with its evidence: it fixes an issue that is \
             already closed, duplicates an earlier open pull request, adds an end point while \
             editing others, copies code from another file, or is too large for one review."
                .to_string(),
        ),
        (
            "votes",
            "Votes",
            "Thumbs-up on the pull request, plus those on the open issues it fixes, whether \
             GitHub links them or the pull request mentions them in its title, body or commits. \
             Issues found in the text are marked (title), (body) or (commit)."
                .to_string(),
        ),
        (
            "conflicts",
            "Conflicts",
            format!(
                "Each pull request is merged onto {rev} with git merge-tree; one that doesn't \
                 merge cleanly needs a rebase. Two pull requests that each merge cleanly \
                 conflict if they can't be merged together: whichever goes in first, the other \
                 has to be rebased. A pull request that many others conflict with is worth \
                 reviewing early, since merging it settles the code they share. Each conflict is \
                 listed with the files involved.",
                rev = report.rev
            ),
        ),
        (
            "repeated-code",
            "Repeated code",
            format!(
                "Code written in several files that is similar enough for one shared version to \
                 replace it, though similar copies may use different types under the same \
                 names. Two functions or types count as copies when they share at least \
                 {}% of their 8-token sequences, after replacing the names of variables and \
                 fields, numbers and strings, while keeping the names of what they call. A \
                 shared version is a copy outside the end points, which the others could call.",
                percent(report.repeats.settings.similarity)
            ),
        ),
        (
            "copies-replaced",
            "Copies replaced",
            "Copies of repeated code that a pull request removes, or shrinks to half their lines \
             or fewer, in files it keeps, minus any copies of the same code it adds. A pull \
             request that adds a shared version and has twenty models call it replaces 19; one \
             that only moves code (to another file, into a test, or within a file) replaces \
             none. Fewer copies means less to keep in sync, so replaced copies raise the score."
                .to_string(),
        ),
        (
            "unclaimed",
            "Unclaimed issue",
            "An open issue that no open pull request claims: none closes it through the source, \
             none names it in its title, and none says it fixes it in its description or \
             commits. A pull request that mentions the issue only in its description leaves it \
             unclaimed, and the issue's row names that pull request. Two open issues whose titles share two or more rare words are noted as \
             alike, since they may report the same thing; when one of them has a fix waiting, \
             that fix may close both. An issue quiet for a year or more with no thumbs-up that \
             is a question, has no comments, or was opened by an account that is gone may close \
             without a change; a person still decides."
                .to_string(),
        ),
        (
            "work-graph",
            "Work graph",
            format!(
                "Stacked pull requests contain other pull requests' commits{}. Duplicates look \
                 like the same work, based on the evidence for each pair; a cluster of duplicates \
                 is built pair by pair, so two members may be related only through a third. \
                 Overlapping pull requests change the same functions or types, so merging one may \
                 make the other conflict.",
                declared(&report.rules.declared),
            ),
        ),
    ];
    // Fixes and claims, when the target asks for them, follow types.
    let mut extra = Vec::new();
    if rules.grades_fixes {
        extra.push((
            "fixes",
            "Fixes and severity",
            format!(
                "A pull request is a fix when its title matches the target's rule for fixes, \
                 unless every file it changes is one the target counts as outside the code, such \
                 as docs, tests or CI. The description doesn't make a pull request a fix, since \
                 descriptions of new features often mention the bugs they avoid. Each fix has \
                 one severity, the most serious its rules find: wrong results (wrong output \
                 without an error, such as wrong values or gradients, NaN, or corrupted data), \
                 breakage (a panic, crash, hang, leak or memory error, or a failure to build or \
                 run), error handling (an error returned or reported better, or validation \
                 added), or a minor problem (warnings, lints, typos or cosmetic output). The \
                 rules for the title decide first; when none matches, the rules for the \
                 description decide, and when none of those matches either, the fix has the \
                 target's default severity. Each row shows which.{}",
                match weights.fixes_first {
                    Some(least) => format!(
                        " {} come first in their lane; see Lanes and places.",
                        capitalized(&least.and_worse())
                    ),
                    None => String::new(),
                }
            ),
        ));
    }
    if rules.reads_claims {
        extra.push((
            "claims",
            "What the description says",
            "What the title and description say about speed, hardware, benchmarks and tests. \
             These are the author's claims, which this report doesn't check, and they don't \
             affect the order. A speed figure compares two things, such as \"1.9x faster\", \
             \"32% slower\", \"12 -> 9 ms\", or the first row of a table with columns before \
             and after the change; at most three are shown. Hardware is found by the names in \
             the target's list. A description mentions a benchmark when it shows benchmark \
             output or a table of timings, or uses the word. It says tests were run or added \
             when it says so in words or shows the command; a box left unticked in a \
             checklist doesn't count. A claim of speed or hardware without a benchmark is \
             marked \"no benchmark\"."
                .to_string(),
        ));
    }
    let at = terms
        .iter()
        .position(|(id, _, _)| *id == "types")
        .map_or(0, |i| i + 1);
    terms.splice(at..at, extra);
    // The terms the review order's columns use, after the lanes.
    let (uses, reach_by) = (
        "use its code",
        "An end point counts when its code uses an item the change edits, directly or through \
         other code.",
    );
    let new = [
        (
            "place",
            "Place",
            "Each lane is reviewed from place 1 down. The reason for a place is in its row's \
             details."
                .to_string(),
        ),
        (
            "score",
            "Score",
            "See Lanes and places for how the score is worked out.".to_string(),
        ),
        (
            "blast-radius",
            "Blast radius",
            format!(
                "The end points a pull request edits that the revision still has, plus those \
                 that {uses}. {reach_by} The risk tier counts only what a pull request edits, so \
                 a low-risk change to code that much of the project depends on can have a wide \
                 blast radius."
            ),
        ),
    ];
    let at = terms
        .iter()
        .position(|(id, _, _)| *id == "lane")
        .map_or(0, |i| i + 1);
    terms.splice(at..at, new);
    let waiting = if has_waiting_lane(report) {
        ", or waiting while it isn't ready"
    } else {
        ""
    };
    let first = match weights.fixes_first {
        Some(least) => format!(" {} come first.", capitalized(&least.and_worse())),
        None => String::new(),
    };
    let lines = match &report.written {
        Some(w) => format!(
            "<li data-tabs=\"{ZOOMED}\"><b>Headlines</b> are written by a model ({}) from each \
             item's own text, so a list reads in one voice; hover one for the title as written. \
             {} of {} open items have one{}. Nothing else on this page is a model's.</li>\n",
            esc(&w.models.join(", ")),
            w.items,
            w.open,
            gaps(w)
        ),
        None => String::new(),
    };
    let tab_name = |id: &str| {
        TABS.iter()
            .find(|(tab, _)| *tab == id)
            .map_or("this page", |(_, name)| name)
    };
    let _ = writeln!(
        out,
        "<details id=\"help\" class=\"help\">\n<summary><span>How to read <span class=\"help-tab\">\
         {}</span></span></summary>\n<div class=\"help-body\">\n<ul class=\"steps\">\n\
         <li data-tabs=\"overview\"><b>Start here.</b> What to review first, what merges \
         together, what to ask authors to split, and which issues are wanted. Each heading opens \
         its tab.</li>\n\
         <li data-tabs=\"review\"><b>Lanes.</b> Each open pull request is in one <a \
         class=\"term\" href=\"#term-lane\">lane</a> by its risk: fast, standard or \
         careful{waiting}. Review a lane from the top.</li>\n\
         <li data-tabs=\"review\"><b>Order.</b> A <a class=\"term\" href=\"#term-score\">score\
         </a> orders each lane: votes, conflicts it settles and copies it removes, over review \
         time.{first}</li>\n\
         <li data-tabs=\"review\"><b>Rows.</b> Open one for its details; a column's heading \
         sorts by it.</li>\n\
         <li data-tabs=\"together\"><b>Merge plans.</b> For each lane, the most valuable set of \
         its first pull requests that merge cleanly together, in merge order. Review a plan as a \
         whole, or pick any one alone.</li>\n\
         <li data-tabs=\"reach\"><b>Reach.</b> The code's end points by directory. Choose a \
         pull request: + marks what it adds, ~ what it edits, &gt; what uses its code.</li>\n\
         <li data-tabs=\"unclaimed\"><b>Unclaimed.</b> Issues no open pull request claims, most \
         wanted first. <i>may close</i> marks one that may close without a change; a person \
         still decides.</li>\n\
         <li data-tabs=\"may-close\"><b>May close.</b> Pull requests that look done, \
         duplicated, in a plan's way, abandoned, or unrequested and left, under the strongest \
         reason. A fix is never listed for being quiet or in a plan's way; a person decides. \
         Below them, each plan with the work it bears on.</li>\n\
         <li data-tabs=\"checks\"><b>Checks.</b> Things a contribution usually shouldn't do, \
         each with its evidence: a question for the author, or a reason to close.</li>\n\
         <li data-tabs=\"graph\"><b>Graph.</b> Solid arrows run from a base to what is stacked \
         on it, dashed ones to an issue it fixes; dotted boxes hold duplicates. Click a node to \
         choose it.</li>\n\
         <li data-tabs=\"duplicates\"><b>Duplicates.</b> Pull requests that look like the same \
         work, with the files they share. Usually only one in a cluster should be kept.</li>\n\
         <li data-tabs=\"stacks\"><b>Stacks.</b> Each pull request under the one it is stacked \
         on. Review the base first.</li>\n\
         <li data-tabs=\"issues\"><b>Fixes waiting.</b> Each issue on the left, the pull \
         requests that fix it on the right, smallest first. An issue's thumbs-up count as votes \
         for its fixes.</li>\n\
         <li data-tabs=\"dependencies\"><b>Bumps.</b> Pull requests that bump the same \
         manifest conflict: merge one, rebase or close the rest.</li>\n\
         <li data-tabs=\"repeats\"><b>Repeated code.</b> Code copied across files that one \
         shared version could replace, the most lines first. The End points box limits it to \
         one kind.</li>\n\
         <li data-tabs=\"{ZOOMED}\"><b>Zoom.</b> Press = for more detail and - for less: a few \
         words per item, a line, a sentence, a few sentences, then everything. The Lines box in \
         the bar does the same, and so does Ctrl + scroll over a list. A slow pinch stops \
         between two levels, and so do the , and . keys, a quarter of a level at a time; Esc \
         stops a zoom where it is.</li>\n{lines}\
         <li><b>Topics and the finder.</b> A topic narrows every tab; the finder goes to a pull \
         request by its number or title.</li>\n\
         </ul>\n<h3>Terms</h3>\n<dl id=\"glossary\" class=\"glossary\">",
        tab_name("overview")
    );
    for (id, term, meaning) in terms {
        let _ = writeln!(
            out,
            "<div data-tabs=\"{}\"><dt id=\"term-{id}\">{term}</dt><dd><p class=\"short\">{}</p>\
             <details><summary>More</summary><p>{}</p></details></dd></div>",
            term_tabs(id),
            esc(&short_definition(report, id)),
            esc(&meaning)
        );
    }
    let _ = writeln!(out, "</dl>\n</div>\n</details>");
}

/// The tabs the script zooms, whose help explains the zoom and the
/// headlines.
const ZOOMED: &str = "overview review issues unclaimed";

/// The tabs whose help lists a term: those that show what it names.
fn term_tabs(id: &str) -> &'static str {
    match id {
        "lane" | "tier" => "overview review together",
        "place" | "score" | "types" | "fixes" | "claims" => "review",
        "votes" => "review may-close",
        "blast-radius" | "reach" => "review reach",
        "effective-lines" => "review together checks",
        "checks" => "overview review checks may-close",
        "conflicts" => "review together dependencies may-close",
        "repeated-code" => "overview checks repeats",
        "copies-replaced" => "review repeats",
        "unclaimed" => "overview unclaimed",
        "work-graph" => "graph duplicates stacks",
        _ => "",
    }
}

/// The rules that show each tab's part of the help and hide the rest,
/// one per tab, keyed by the tab the script writes on the help. A term a
/// link asks for shows on any tab.
fn help_style() -> String {
    TABS.iter()
        .map(|(id, _)| {
            format!(
                "#help[data-tab=\"{id}\"] [data-tabs]:not([data-tabs~=\"{id}\"]):not(.asked) \
                 {{ display: none; }}\n"
            )
        })
        .collect()
}

/// A term's definition in a sentence or two, for the help and for the
/// page to show on hover.
fn short_definition(report: &Report, id: &str) -> String {
    let uses = "use its code";
    let waiting = if has_waiting_lane(report) {
        "; and waiting, for work that isn't ready"
    } else {
        ""
    };
    match id {
        "lane" => format!(
            "A queue by the risk of merging: fast for low risk, reviewed several at a sitting; \
             standard; careful for high risk{waiting}."
        ),
        "place" => "Its position in its lane: 1 is reviewed first.".to_string(),
        "score" => "What orders a lane: votes, conflicts it settles and repeated code it \
                    removes, divided by review time. Higher comes first."
            .to_string(),
        "reach" => format!(
            "The end points{} a pull request adds or edits, and those that {uses}.",
            kinds(report, "and")
        ),
        "blast-radius" => format!(
            "How much of the project a mistake could affect: the end points a pull request \
             edits, plus those that {uses}. It doesn't set the risk."
        ),
        "effective-lines" => format!(
            "Lines changed, weighted by file type: source counts in full, tests and docs less. \
             Review time assumes {:.0} an hour.",
            report.lines_per_hour
        ),
        "tier" => "High, medium or low, from what a pull request edits: careful files or many \
                   end points make it high; one end point and no shared code, low."
            .to_string(),
        "types" => "The kind of change, from its paths and title.".to_string(),
        "fixes" => "Whether a pull request fixes something, and how serious it is: wrong \
                    results, breakage, error handling or minor."
            .to_string(),
        "claims" => "What the description says about speed, hardware, benchmarks and tests. \
                     The report doesn't check it."
            .to_string(),
        "checks" => "Principles a pull request breaks, each with its evidence.".to_string(),
        "votes" => "Thumbs-up on the pull request and on the open issues it fixes.".to_string(),
        "conflicts" => "Open pull requests it can't be merged together with: whichever goes \
                        first, the other needs a rebase."
            .to_string(),
        "repeated-code" => "Code written in several files that one shared version could \
                            replace."
            .to_string(),
        "copies-replaced" => "Copies of repeated code that a pull request removes.".to_string(),
        "work-graph" => "How pull requests relate: stacked on one another, duplicates, or \
                         changing the same code."
            .to_string(),
        "unclaimed" => "An open issue that no open pull request fixes, by its closing \
                        references or its text."
            .to_string(),
        _ => String::new(),
    }
}

const STYLE: &str = ":root {
  color-scheme: light dark;
  --bg: #f6f7f9; --card: #ffffff; --fg: #1c2128; --muted: #5b6470; --faint: #8b939e; --line: #e1e4e8;
  --head: #f0f2f5; --hover: #f5f7fa; --link: #0a5fc2; --accent: #0a5fc2; --chosen: #e8f1fc;
  --low: #1a7f37; --medium: #9a6700; --high: #cf222e;
  --ok-bg: #e7f5ec; --bad-bg: #fdecec; --warn-bg: #fbf3dd;
  --set0: #0969da; --set1: #bf3989; --set2: #1a7f37;
  --issue-bg: #fff6e8; --fix-bg: #edf4ff; --shadow: 0 1px 2px rgba(20, 30, 45, 0.06);
  --wide: 1120px;
}
@media (prefers-color-scheme: dark) {
  :root {
    --bg: #0e1116; --card: #161b22; --fg: #e3e8ee; --muted: #9aa4b0; --faint: #6e7781; --line: #2b323b;
    --head: #1b2129; --hover: #1a2028; --link: #5ba4f6; --accent: #5ba4f6; --chosen: #172638;
    --low: #3fb950; --medium: #d29922; --high: #f85149;
    --ok-bg: #12261a; --bad-bg: #2d1416; --warn-bg: #2b2210;
    --set0: #4493f8; --set1: #db61a2; --set2: #3fb950;
    --issue-bg: #2a2012; --fix-bg: #0f2136; --shadow: none;
  }
}
* { box-sizing: border-box; }
html { -webkit-text-size-adjust: 100%; }
body { margin: 0; background: var(--bg); color: var(--fg);
  font: 14px/1.5 -apple-system, BlinkMacSystemFont, \"Segoe UI\", Helvetica, Arial, sans-serif; }
.top, main, .bar-in { max-width: var(--wide); margin-left: auto; margin-right: auto; padding-left: 16px; padding-right: 16px; }
a { color: var(--link); text-decoration: none; }
a:hover { text-decoration: underline; }
code { font: 12px ui-monospace, SFMono-Regular, Menlo, monospace; }
h1, h2, h3, h4 { line-height: 1.3; }
h2 { font-size: 18px; margin: 20px 0 6px; }
h3 { font-size: 15px; margin: 16px 0 6px; }
h4 { font-size: 14px; margin: 14px 0 4px; }
small { display: block; color: var(--muted); }
.hide { position: absolute; width: 1px; height: 1px; overflow: hidden; clip: rect(0 0 0 0); white-space: nowrap; }
/* The page's first lines: the repository and what is open, in a card like
   the overview's, then what the project is. */
.top { padding-top: 18px; padding-bottom: 10px; }
.head { padding: 12px 18px; background: var(--card); border: 1px solid var(--line); border-radius: 12px;
  box-shadow: var(--shadow); }
.top h1 { font-size: 18px; font-weight: 650; margin: 0 0 2px; }
.top h1 a { color: var(--fg); }
.lead { font-size: 15px; line-height: 1.45; margin: 0; }
.lead strong { font-weight: 650; }
.about { margin: 8px 2px 0; color: var(--muted); font-size: 13px; }
.stamp { margin: 2px 2px 0; color: var(--faint); font-size: 12px; }
/* The bar: one slim line that stays at the top. */
.bar { position: sticky; top: 0; z-index: 20; background: var(--card); border-bottom: 1px solid var(--line);
  box-shadow: var(--shadow); }
.bar-in { display: flex; align-items: center; gap: 10px; height: 44px; position: relative; }
nav.tabs { display: flex; align-items: stretch; height: 100%; min-width: 0; flex: none; }
nav.tabs > a, nav.tabs summary { display: flex; align-items: center; gap: 6px; padding: 0 10px; color: var(--fg);
  white-space: nowrap; border-bottom: 2px solid transparent; text-decoration: none; cursor: pointer; }
nav.tabs > a:hover, nav.tabs summary:hover { background: var(--hover); text-decoration: none; }
nav.tabs a[aria-current=\"page\"], nav.tabs details.current > summary { border-bottom-color: var(--accent); font-weight: 600; }
details.more { position: relative; display: flex; }
details.more > summary { list-style: none; height: 100%; }
details.more > summary::-webkit-details-marker { display: none; }
details.more > summary::after { content: \"\"; border: 4px solid transparent; border-top-color: currentColor;
  margin-top: 4px; }
.menu { position: absolute; top: 100%; left: 0; z-index: 30; min-width: 200px; padding: 6px; background: var(--card);
  border: 1px solid var(--line); border-radius: 10px; box-shadow: 0 8px 24px rgba(0, 0, 0, 0.14); }
.menu a { display: flex; justify-content: space-between; gap: 12px; padding: 6px 10px; color: var(--fg); border-radius: 6px; }
.menu a:hover { background: var(--hover); text-decoration: none; }
.menu a[aria-current=\"page\"] { font-weight: 600; background: var(--chosen); }
.count { display: inline-block; min-width: 1.7em; padding: 0 6px; border-radius: 10px; font-size: 11.5px; line-height: 18px;
  font-weight: 500; text-align: center; color: var(--muted); background: var(--head); }
/* The tabs keep their width; when the bar is short of room the finder and
   the topic narrow instead, so nothing is drawn over the tabs. */
#controls { display: flex; align-items: center; justify-content: flex-end; gap: 8px; margin-left: auto; min-width: 0;
  flex: 1 1 auto; }
#controls select, #controls input { font: inherit; font-size: 13px; height: 30px; padding: 0 8px; color: var(--fg);
  background: var(--bg); border: 1px solid var(--line); border-radius: 8px; }
#controls select { max-width: 150px; min-width: 72px; }
.finder { position: relative; flex: 0 1 190px; min-width: 64px; }
#find { width: 100%; box-sizing: border-box; }
#found { position: absolute; top: 36px; right: 0; z-index: 30; width: min(460px, calc(100vw - 32px)); margin: 0; padding: 6px;
  list-style: none; background: var(--card); border: 1px solid var(--line); border-radius: 10px;
  box-shadow: 0 8px 24px rgba(0, 0, 0, 0.14); }
#found li { display: flex; align-items: baseline; gap: 6px; padding: 6px 8px; border-radius: 6px; cursor: pointer; }
#found li[aria-selected=\"true\"] { background: var(--chosen); }
#found li .title { flex: 1; min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
#found li small { display: inline; white-space: nowrap; }
#found li.none { color: var(--muted); cursor: default; }
.chip { display: inline-flex; align-items: center; gap: 2px; height: 28px; padding: 0 2px 0 8px; border-radius: 14px;
  background: var(--chosen); white-space: nowrap; }
.chip[hidden] { display: none; }
.chip a { color: var(--fg); font-weight: 600; }
button.x { font: inherit; font-size: 16px; line-height: 1; width: 24px; height: 24px; padding: 0; color: var(--muted);
  background: none; border: none; border-radius: 12px; cursor: pointer; }
button.x:hover { background: var(--head); color: var(--fg); }
button.icon { flex: none; display: inline-flex; align-items: center; justify-content: center; width: 30px; height: 30px;
  padding: 0; font: inherit; font-weight: 700; color: var(--muted); background: none; border: 1px solid var(--line);
  border-radius: 15px; cursor: pointer; }
button.icon:hover { color: var(--fg); background: var(--hover); }
button.icon.search { display: none; }
/* Where the tabs leave too little room for the controls beside them, the
   zoom, the topic and the finder fold behind a button, and the tabs scroll
   sideways. */
@media (max-width: 1110px) {
  .bar-in { gap: 6px; padding-right: 8px; }
  nav.tabs { flex: 1 1 auto; overflow-x: auto; scrollbar-width: none; }
  nav.tabs::-webkit-scrollbar { display: none; }
  nav.tabs > a, nav.tabs summary { padding: 0 8px; }
  details.more { position: static; }
  .menu { left: auto; right: 8px; }
  button.icon.search { display: inline-flex; }
  #controls { display: none; position: absolute; top: 44px; left: 0; right: 0; padding: 8px 16px; flex-wrap: wrap;
    background: var(--card); border-bottom: 1px solid var(--line); box-shadow: 0 8px 16px rgba(0, 0, 0, 0.1); }
  .bar.show-controls #controls { display: flex; }
  #controls select { max-width: none; flex: 1 1 140px; }
  .finder { flex: 1 1 180px; }
  #find { width: 100%; }
  #found { left: 0; right: auto; }
}
main { padding-bottom: 48px; }
p.filtered { margin: 12px 0 0; padding: 8px 12px; border-radius: 8px; background: var(--chosen); }
p.filtered b { font-weight: 600; }
.intro { margin-top: 0; color: var(--muted); }
.note { color: var(--muted); }
button.link { font: inherit; color: var(--link); background: none; border: none; padding: 0; cursor: pointer; text-align: left; }
button.link:hover { text-decoration: underline; }
/* Terms explain themselves on hover; their definitions live in the help. */
a.term { color: inherit; text-decoration: underline dotted var(--faint); text-underline-offset: 3px; cursor: help; }
#tip { position: absolute; z-index: 40; padding: 8px 10px; font-size: 12.5px; line-height: 1.45; color: var(--card);
  background: var(--fg); border-radius: 8px; box-shadow: 0 6px 18px rgba(0, 0, 0, 0.2); }
#tip b { font-weight: 600; }
/* How to read this page: a slim line until it is opened; once seen, it
   waits behind the help button. */
.help { margin: 12px 0 0; }
.help > summary { display: inline-flex; align-items: center; gap: 6px; color: var(--link); cursor: pointer; list-style: none; }
.help > summary::-webkit-details-marker { display: none; }
.help > summary::before { content: \"?\"; display: inline-flex; align-items: center; justify-content: center;
  width: 18px; height: 18px; font-size: 11px; font-weight: 700; border: 1px solid currentColor; border-radius: 9px; }
.help[open] > summary .x, .help:not(.seen) > summary .x { display: inline-block; }
.js .help.seen:not([open]) { display: none; }
.help[open] { padding: 12px 18px 4px; background: var(--card); border: 1px solid var(--line); border-radius: 12px; }
.steps { padding-left: 18px; margin: 10px 0; }
.steps li { margin-bottom: 4px; }
.glossary { display: grid; grid-template-columns: repeat(auto-fill, minmax(min(300px, 100%), 1fr)); gap: 0 28px; }
.glossary dt { font-weight: 600; margin-top: 10px; }
.glossary dd { margin: 0; }
.glossary dd p { margin: 2px 0; }
.glossary dd details { color: var(--muted); font-size: 13px; }
.glossary dd details > summary { font-size: 12px; color: var(--link); }
/* The overview: the first reviews on the left, the rest beside them. */
.home { display: grid; grid-template-columns: minmax(0, 1fr) 330px; gap: 8px 36px; align-items: start; }
@media (max-width: 940px) { .home { grid-template-columns: minmax(0, 1fr); } }
.first > h3, .side h3 { font-size: 12px; font-weight: 600; letter-spacing: 0.06em; text-transform: uppercase; color: var(--muted); }
.first > h3 { margin: 18px 0 8px; }
.lane-top { margin-bottom: 14px; padding: 6px 16px 4px; background: var(--card); border: 1px solid var(--line); border-radius: 12px; }
.lane-top h4 { display: flex; align-items: baseline; gap: 8px; margin: 8px 0 4px; font-size: 15px; }
.lane-top h4 small { display: inline; font-weight: 400; font-size: 12.5px; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.lane-top h4 > a { color: var(--fg); white-space: nowrap; }
.tally { font-weight: 500; font-size: 12px; color: var(--muted); }
.lane-top .tally, .box h3 .tally { display: inline-block; padding: 0 6px; border-radius: 10px; background: var(--head); }
.todo-list { margin: 0; padding: 0; list-style: none; }
.todo-list li { padding: 6px 0; border-top: 1px solid var(--line); min-width: 0; }
.todo-list li:first-child { border-top: none; }
.todo-list .title { display: block; color: var(--fg); font-weight: 500; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.todo-list li .tag { float: right; margin-left: 6px; }
.todo-list small { font-size: 12.5px; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.todo-list .empty { color: var(--muted); }
.close-list { margin: 0 0 18px; padding: 0; list-style: none; }
.close-list li { padding: 6px 0; border-top: 1px solid var(--line); }
.close-list .title { color: var(--fg); font-weight: 500; }
.close-list li .tag { margin-left: 6px; }
.close-list small { display: block; color: var(--muted); font-size: 12.5px; }
.close-list .empty { color: var(--muted); }
.project-plan h4 small { color: var(--muted); font-weight: 400; }
.project-plan blockquote { margin: 6px 0 8px; padding: 2px 0 2px 12px; border-left: 3px solid var(--line); color: var(--muted); }
p.more { margin: 4px 0 8px; font-size: 12.5px; }
.side { padding-top: 4px; }
.box { margin: 14px 0; padding: 4px 16px 6px; background: var(--card); border: 1px solid var(--line); border-radius: 12px; }
.box h3 { margin: 12px 0 2px; }
.box h3 a { color: inherit; }
.box .hint { margin: 0 0 6px; color: var(--muted); font-size: 12.5px; }
ul.suites { margin: 0 0 8px; padding: 0; list-style: none; }
ul.suites li { padding: 4px 0; }
.pill { display: inline-block; margin-left: 4px; padding: 0 8px; border-radius: 10px; font-size: 11.5px; line-height: 18px;
  font-weight: 500; color: var(--muted); background: var(--head); white-space: nowrap; }
.pill.ok { color: var(--low); background: var(--ok-bg); }
.pill.bad { color: var(--high); background: var(--bad-bg); }
.pill.warn { color: var(--medium); background: var(--warn-bg); }
.pill[title] { cursor: help; }
.warnings { padding: 8px 12px 8px 28px; color: var(--high); background: var(--bad-bg); border-radius: 8px; }
details.fold { margin: 10px 0; }
details.fold > summary { cursor: pointer; color: var(--muted); }
details.fold > summary h3 { display: inline; font-size: 14px; color: var(--fg); }
.summary { padding-left: 20px; }
.summary li { margin-bottom: 4px; }
table.topics { width: auto; min-width: 22em; }
table.topics th, table.topics td { padding: 3px 8px; }
table.topics th[scope=\"row\"] { font-weight: 400; }
table.topics td { white-space: nowrap; }
table.topics tr.none { color: var(--muted); }
table.topics tr.sub th[scope=\"row\"] { padding-left: 1.6em; }
.bar-fill { display: inline-block; height: 8px; margin-right: 8px; border-radius: 2px; background: var(--accent);
  opacity: 0.5; vertical-align: middle; }
/* The review order: a lane at a time, a row a pull request on two lines. */
.lane-picker { display: flex; flex-wrap: wrap; gap: 4px; margin: 16px 0 6px; }
.lane-picker button { font: inherit; display: inline-flex; align-items: center; gap: 6px; height: 32px; padding: 0 12px;
  cursor: pointer; color: var(--fg); background: var(--card); border: 1px solid var(--line); border-radius: 8px; }
.lane-picker button[aria-selected=\"true\"] { border-color: var(--accent); box-shadow: inset 0 0 0 1px var(--accent); font-weight: 600; }
.purpose { margin: 4px 0 10px; color: var(--muted); }
.purpose a.term { color: var(--fg); font-weight: 600; }
table.rows { width: 100%; table-layout: fixed; border-collapse: separate; border-spacing: 0; background: var(--card);
  border: 1px solid var(--line); border-radius: 12px; }
table.rows col.c-place { width: 64px; }
table.rows col.c-time { width: 84px; }
table.rows col.c-radius { width: 96px; }
table.rows col.c-votes { width: 76px; }
table.rows th { position: sticky; top: 44px; z-index: 5; text-align: left; vertical-align: bottom; padding: 8px 10px 6px;
  font-weight: 600; font-size: 12.5px; background: var(--head); border-bottom: 1px solid var(--line); }
table.rows thead th:first-child { border-top-left-radius: 12px; }
table.rows thead th:last-child { border-top-right-radius: 12px; }
table.rows th small { font-weight: 400; font-size: 11.5px; }
table.rows th.num, table.rows td.num { text-align: right; }
button.sort { font: inherit; font-weight: 600; padding: 0; color: var(--fg); background: none; border: none; cursor: pointer;
  white-space: nowrap; }
button.sort:hover { color: var(--link); }
table.rows td { padding: 8px 10px; vertical-align: top; border-top: 1px solid var(--line); }
table.rows tbody tr:first-child td { border-top: none; }
tr.row { cursor: pointer; }
tr.row:hover td { background: var(--hover); }
tr.row.chosen td { background: var(--chosen); }
tr.row td.num { color: var(--muted); font-variant-numeric: tabular-nums; white-space: nowrap; }
button.expand { font: inherit; font-weight: 600; display: inline-flex; align-items: center; gap: 4px; padding: 0; color: var(--fg);
  background: none; border: none; cursor: pointer; font-variant-numeric: tabular-nums; }
button.expand::before { content: \"\"; border: 4px solid transparent; border-left: 5px solid var(--faint); margin-right: 1px; }
tr.open button.expand::before { border: 4px solid transparent; border-top: 5px solid var(--faint); margin: 3px 2px 0 0; }
td.pr { min-width: 0; }
td.pr .line, td.pr .why { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
td.pr .line .title { font-weight: 500; }
td.pr .why { color: var(--muted); font-size: 12.5px; margin-top: 1px; }
.tag { display: inline-block; padding: 0 6px; font-size: 11.5px; line-height: 17px; color: var(--muted);
  border: 1px solid var(--line); border-radius: 8px; }
tr.detail td { padding: 0 16px 0 74px; background: var(--hover); border-top: none; }
tr.detail .z-facts { padding: 4px 0 14px; }
tr.chosen + tr.detail td { background: var(--chosen); }
/* The zoom (see the script). While a rung morphs, it holds one box per word, each opening and
   fading on its own. At the tags level a rung is a chip, which fades as its line grows. */
main { overflow-anchor: none; }
table.rows, table.issues, table.fixes, .todo-list { touch-action: pan-x pan-y; }
td.pr .line.z-wrap, .todo-list .title.z-wrap { white-space: normal; text-overflow: clip; }
.z-grow { display: block; overflow: hidden; box-sizing: border-box; }
.z-hidden { display: none !important; }
.z-word { display: inline-block; white-space: nowrap; overflow: hidden; vertical-align: top; }
small.z-titled, .as-written small { color: var(--muted); font-size: 12.5px; }
[data-unwritten]::after { content: '*'; color: var(--muted); margin-left: 1px; }
.as-written { margin: 0 0 6px; }
#zoom { flex: none; }
.rung.z-tag { display: inline-block; padding: 0 8px; border-radius: 10px; line-height: 20px;
  background: color-mix(in srgb, var(--chosen) calc(var(--chip, 1) * 100%), transparent);
  box-shadow: inset 0 0 0 1px color-mix(in srgb, var(--line) calc(var(--chip, 1) * 100%), transparent); }
dl.facts { display: grid; grid-template-columns: 84px minmax(0, 1fr); gap: 6px 14px; margin: 4px 0 0; }
dl.facts dt { color: var(--muted); font-size: 12.5px; padding-top: 1px; }
dl.facts dd { margin: 0; min-width: 0; overflow-wrap: anywhere; }
dl.facts small { font-size: 12.5px; }
dl.facts dd > div { margin-bottom: 2px; }
p.shown-rows { color: var(--muted); font-size: 12.5px; }
p.shown-rows button { margin-left: 4px; }
.sentinel { height: 1px; }
@media (max-width: 760px) {
  table.rows col.c-radius, table.rows col.c-votes { width: 0; }
  table.rows .radius, table.rows .votes { display: none; }
  table.rows col.c-place { width: 62px; }
  table.rows th small { display: none; }
  table.rows col.c-time { width: 66px; }
  tr.detail td { padding-left: 12px; }
  dl.facts { grid-template-columns: minmax(0, 1fr); gap: 0; }
  dl.facts dt { margin-top: 8px; }
}
.tier { white-space: nowrap; font-weight: 600; }
.tier b { display: inline-block; min-width: 18px; font-size: 11px; line-height: 17px; text-align: center; border-radius: 4px;
  color: var(--card); }
.tier.low { color: var(--low); } .tier.low b { background: var(--low); }
.tier.medium { color: var(--medium); } .tier.medium b { background: var(--medium); }
.tier.high { color: var(--high); } .tier.high b { background: var(--high); }
/* Merge together: a card for each set. */
article.plan { margin: 16px 0; padding: 4px 20px 10px; background: var(--card); border: 1px solid var(--line); border-radius: 12px; }
article.plan h3 { font-size: 17px; margin: 14px 0 2px; }
article.plan h4 { font-size: 13px; margin: 14px 0 4px; color: var(--muted); font-weight: 600; }
p.verdict { margin: 0 0 10px; }
p.verdict b { font-weight: 650; }
ol.suite, ul.out { margin: 0; padding: 0; list-style: none; }
ol.suite { counter-reset: suite; }
ol.suite li, ul.out li { position: relative; padding: 6px 0 6px 30px; border-top: 1px solid var(--line); }
ol.suite li:first-child, ul.out li:first-child { border-top: none; }
ol.suite li::before { counter-increment: suite; content: counter(suite); position: absolute; left: 0; top: 6px;
  width: 22px; text-align: right; color: var(--faint); font-variant-numeric: tabular-nums; }
ul.out li { padding-left: 0; }
ol.suite li, ul.out li, p.built { overflow-wrap: anywhere; }
ol.suite small, ul.out small { font-size: 12.5px; }
p.built { margin: 10px 0 0; padding: 8px 12px; border-radius: 8px; background: var(--head); font-size: 13px; }
details.diagram .app { overflow-x: auto; }
.entry { border-top: 1px solid var(--line); }
/* Issues on the left and their fixes on the right, each shaded. */
table.fixes td { width: 50%; padding: 8px 10px; }
table.repeats td:first-child { width: 45%; }
table.repeats details ul { margin: 4px 0; padding-left: 1.2em; }
table.fixes td.issue { background: var(--issue-bg); }
table.fixes .fix { background: var(--fix-bg); text-align: right; }
table.fixes td p { margin: 0 0 6px; }
table.fixes tbody.problem { border-top: 2px solid var(--bg); }
/* The unclaimed issues: the review order's table (class rows, above), whose columns sort. Its own
   columns have their own names, so the review table's phone rules leave them alone. */
table.issues col.c-count { width: 96px; }
table.issues col.c-opened { width: 112px; }
table.issues th small { display: block; color: var(--muted); }
table.issues td.issue { overflow: hidden; text-overflow: ellipsis; }
table.issues td.issue small { color: var(--muted); }
table.issues td.num time { color: var(--muted); font-variant-numeric: tabular-nums; }
table.issues.close-only tbody tr:not([data-close]) { display: none; }
.off-class { display: none; }
p.only-close, p.pick-class { margin: 0 0 8px; color: var(--muted); font-size: 13px; }
@media (max-width: 760px) {
  /* The two dates go, as the review table's radius and votes do, so the title keeps its room. */
  table.issues col.c-opened { width: 0; }
  table.issues .date { display: none; }
  table.issues col.c-count { width: 64px; }
  table.issues th, table.issues td { padding: 6px 6px; }
}
td.bump p { margin: 0 0 4px; }
pre.printed { font: 12px ui-monospace, SFMono-Regular, Menlo, monospace; overflow: auto; max-height: 24em; margin: 4px 0 8px;
  padding: 8px 10px; background: var(--head); border-radius: 6px; }
small.note { margin-top: 2px; }
ul.checks { margin: 0; padding-left: 18px; }
ul.checks li::marker { color: var(--medium); }
ul.checked li { margin-bottom: 4px; }
/* The other tables scroll sideways in their own box, never the page. */
.scroll { overflow-x: auto; max-width: 100%; }
table { border-collapse: collapse; }
.tab table:not(.rows) { width: 100%; }
.tab table:not(.rows) th, .tab table:not(.rows) td { text-align: left; vertical-align: top; padding: 6px 8px;
  border-bottom: 1px solid var(--line); }
.tab table:not(.rows) thead th { background: var(--head); font-weight: 600; }
details summary { cursor: pointer; }
details ul, .evidence { margin: 4px 0; padding-left: 18px; }
[id] { scroll-margin-top: 60px; }
/* The views. */
small.inline { display: inline; }
.scrollbox { overflow: auto; max-height: 78vh; position: relative; background: var(--card); border: 1px solid var(--line);
  border-radius: 12px; padding: 8px; }
p.summary-line { font-size: 15px; margin: 8px 0 4px; }
button.fold, button.link { font: inherit; color: var(--link); background: none; border: none;
  padding: 0; cursor: pointer; text-align: left; }
button.fold { font-style: italic; }
svg text { fill: var(--fg); font-size: 12px; }
svg .muted { fill: var(--muted); font-size: 11px; }
svg .strong, .strong { font-weight: 600; }
svg .group { fill: none; stroke: var(--line); }
.node { cursor: pointer; }
.node .box { fill: var(--bg); stroke: var(--muted); }
.node.issue .box, .node.fold .box { fill: var(--head); }
.node.fold .box { stroke-dasharray: 4 3; }
.node.fold text { fill: var(--link); font-style: italic; }
.node.selected .box { stroke: var(--link); stroke-width: 3; }
.node:focus { outline: none; }
.node:focus .box { stroke: var(--link); stroke-width: 2; }
.badge.low { fill: var(--low); } .badge.medium { fill: var(--medium); } .badge.high { fill: var(--high); }
svg .badge-letter { fill: var(--bg); font-size: 11px; font-weight: 700; }
svg .votes { fill: var(--link); font-size: 11px; font-weight: 600; }
.edge { fill: none; stroke: var(--muted); stroke-width: 1.5; }
.tedge { fill: none; stroke-width: 1.5; }
.tedge.conflicts { stroke: var(--high); }
.tedge.duplicates { stroke: var(--medium); stroke-dasharray: 6 4; }
.tedge.change-same-items { stroke: var(--muted); stroke-dasharray: 2 3; }
.tedge.stacked-on { stroke: var(--link); }
.tedge.faint { opacity: 0.15; }
.stack-head { fill: var(--link); }
.tnode { cursor: pointer; }
.tnode .dot { stroke-width: 1.5; }
.tnode.merge .dot { fill: var(--low); fill-opacity: 0.3; stroke: var(--low); }
.tnode.out .dot { fill: var(--head); stroke: var(--muted); }
.tnode.selected .dot { stroke: var(--link); stroke-width: 3; }
.tnode:focus { outline: none; }
.tnode:focus .dot { stroke: var(--link); stroke-width: 2; }
.legend svg.sample { vertical-align: middle; }
.edge.fixes { stroke-dasharray: 5 4; }
.arrowhead { fill: var(--muted); }
svg .edge-label { fill: var(--muted); font-size: 11px; paint-order: stroke; stroke: var(--bg);
  stroke-width: 4px; stroke-linejoin: round; }
.cluster { fill: none; stroke: var(--medium); stroke-width: 1.5; stroke-dasharray: 2 3; }
.pick select { font: inherit; max-width: 100%; }
.members { padding-left: 0; list-style: none; }
.set-key::before { content: \"\"; display: inline-block; width: 10px; height: 10px; margin-right: 6px;
  border-radius: 50%; background: var(--line); }
.set-key.set-0::before { background: var(--set0); } .set-key.set-1::before { background: var(--set1); }
.set-key.set-2::before { background: var(--set2); }
.set { fill-opacity: 0.18; stroke-width: 2; }
.set-0 { fill: var(--set0); stroke: var(--set0); } .set-1 { fill: var(--set1); stroke: var(--set1); }
.set-2 { fill: var(--set2); stroke: var(--set2); }
svg .region { font-weight: 600; cursor: pointer; }
svg .region.chosen { fill: var(--link); text-decoration: underline; }
.upset .row-bg { fill: var(--head); }
.upset .hit { fill: transparent; cursor: pointer; }
.upset .bar { fill: var(--muted); } .upset .bar.chosen { fill: var(--link); }
.upset .dot { fill: var(--line); } .upset .dot.on { fill: var(--fg); }
.upset .dot-line { stroke: var(--fg); stroke-width: 2; }
.regions { padding-left: 18px; }
.regions li.chosen > button { font-weight: 600; }
ul.tree, ul.tree ul { list-style: none; margin: 0; padding: 0; }
ul.tree ul { margin-left: 9px; padding-left: 12px; border-left: 1px solid var(--line); }
.tree .row { display: flex; gap: 6px; align-items: baseline; width: 100%; padding: 2px 4px; font: inherit;
  color: var(--fg); background: none; border: none; border-radius: 4px; text-align: left; cursor: pointer; }
.tree .row:hover { background: var(--head); }
.tree .row.selected { outline: 2px solid var(--link); }
.tree .row .title { flex: 1; min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
.tree .row .meta { color: var(--muted); font-size: 12px; white-space: nowrap; }
.tree .fold { padding: 2px 4px; }
.tree-box h3 { margin-top: 12px; }
.code li { padding: 1px 0; }
.code .dir { font-weight: 600; }
.code .mark { display: inline-block; width: 1em; font-weight: 700; color: var(--link); }
.code li.marked { color: var(--link); }
";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_is_escaped_into_ascii() {
        assert_eq!(
            esc("<b>\"x\" & 'y'</b> \u{2014} \u{2060}caf\u{e9}\u{7}"),
            "&lt;b&gt;&quot;x&quot; &amp; &#39;y&#39;&lt;/b&gt; &#x2014; &#x2060;caf&#xe9;&#xfffd;"
        );
    }

    #[test]
    fn the_unclaimed_count_agrees_with_its_verb() {
        assert_eq!(
            no_fix_waiting(3, 9),
            "In all, 3 of the 9 open issues have no fix waiting"
        );
        assert_eq!(
            no_fix_waiting(1, 9),
            "In all, 1 of the 9 open issues has no fix waiting"
        );
        assert_eq!(
            no_fix_waiting(1, 1),
            "In all, 1 of the 1 open issue has no fix waiting"
        );
        assert_eq!(
            no_fix_waiting(0, 1),
            "In all, 0 of the 1 open issue have no fix waiting"
        );
    }

    #[test]
    fn ago_never_says_twelve_months() {
        assert_eq!(ago(0), "today");
        assert_eq!(ago(1), "yesterday");
        assert_eq!(ago(30), "30 days ago");
        assert_eq!(ago(31), "1 month ago");
        assert_eq!(ago(359), "11 months ago");
        assert_eq!(ago(360), "11 months ago");
        assert_eq!(ago(364), "11 months ago");
        assert_eq!(ago(365), "1 year ago");
        assert_eq!(ago(730), "2 years ago");
    }

    #[test]
    fn a_small_score_is_not_shown_as_zero() {
        assert_eq!(format_score(0.0), "0");
        assert_eq!(format_score(f64::INFINITY), "inf");
        assert_eq!(format_score(1e-25), "0.00000000000000000000000010");
        for (score, shown) in [
            (39.4, "39"),
            (9.96, "10"),
            (3.66, "3.7"),
            (0.1, "0.1"),
            (0.022, "0.022"),
            (0.0012, "0.0012"),
        ] {
            assert_eq!(format_score(score), shown, "{score}");
        }
    }

    #[test]
    fn effective_lines_are_rounded_but_a_fraction_is_under_one_line() {
        assert_eq!(effective_lines(0.0), "0 effective lines");
        // One docs line, weighted 0.25, is still something to read.
        assert_eq!(effective_lines(0.25), "under 1 effective line");
        assert_eq!(effective_lines(1.2), "1 effective line");
        assert_eq!(effective_lines(59.4), "59 effective lines");
    }

    #[test]
    fn stacked_links_each_base() {
        let stack = Stack {
            number: 30,
            bases: vec![2, 20],
            new_commits: 1,
            new_merges: 0,
            additions: 3,
            deletions: 1,
            files: BTreeMap::new(),
        };
        assert_eq!(
            stacked(&stack),
            "stacked on <a href=\"#pr-2\">#2</a>, <a href=\"#pr-20\">#20</a>: \
             1 commit of its own, +3 -1"
        );
    }

    #[test]
    fn a_bump_note_says_whether_the_revision_still_needs_it() {
        let bump = |from: &str, to: &str| BumpReport {
            name: "x".into(),
            from: from.into(),
            to: to.into(),
            now: None,
            manifests: Vec::new(),
        };
        assert_eq!(describe_now(&bump("2", "3"), "2"), "");
        assert_eq!(describe_now(&bump("2", "3"), "3"), ", already applied");
        assert_eq!(
            describe_now(&bump("=0.3.104", "=0.3.107"), "=0.3.110"),
            ", already past this"
        );
        assert_eq!(
            describe_now(&bump("0.19.8", "0.19.9"), "0.19.10"),
            ", already past this"
        );
        assert_eq!(
            describe_now(&bump("1", "2"), "1.5"),
            ", changed since the bump"
        );
        assert_eq!(
            describe_now(&bump("1", "2"), ">=1, <3"),
            ", changed since the bump"
        );
        // A downgrade is past when the revision requires an older version
        // still. A newer one is further from the downgrade, not past it.
        assert_eq!(
            describe_now(&bump("0.6.0", "0.5.4"), "0.6.1"),
            ", changed since the bump"
        );
        assert_eq!(
            describe_now(&bump("0.6.0", "0.5.4"), "0.5.0"),
            ", already past this"
        );
        // The same version written another way.
        assert_eq!(describe_now(&bump("2", "3"), "^3"), ", already applied");
        assert_eq!(describe_now(&bump("2", "3"), "3.0"), ", already applied");
        assert_eq!(describe_now(&bump("2", "3"), "=2"), "");
        assert_eq!(
            describe_now(&bump("1", "2"), ">=1, <3"),
            ", changed since the bump"
        );
        assert_eq!(version("3.0.0"), Some(vec![3]));
        assert_eq!(version("0"), Some(vec![]));
        assert!(is_downgrade(&bump("0.6.0", "0.5.4")));
        assert!(!is_downgrade(&bump("0.5.4", "0.6.0")));
        assert!(!is_downgrade(&bump("1", ">=1, <3")));
        assert_eq!(version("^0.3.104"), Some(vec![0, 3, 104]));
        assert_eq!(version("1.*"), None);
    }
}
