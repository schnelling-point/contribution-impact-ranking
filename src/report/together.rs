//! What `together` prints: for each plan, the pull requests to merge in
//! order, those left out and why, and those that would then need a rebase;
//! and for a branch made from a plan, its commit messages and how it built.

use super::text::describe_hours;
use super::{Report, ascii};
use crate::fork::{BuildBreak, BuildResult, StepRun};
use crate::together::Plan;

/// `together` as text: a block per plan, a line per pull request.
pub fn together_text(plans: &[Plan], report: &Report) -> String {
    let mut out = String::new();
    for (i, plan) in plans.iter().enumerate() {
        if i > 0 {
            out.push('\n');
        }
        describe_plan(&mut out, plan, report);
    }
    // Titles and paths come from the target's repository; spell them in
    // ASCII.
    ascii(&out)
}

/// The message of the commit that merges `number` into a branch made from
/// a plan: the pull request's number and title, in ASCII. Nothing in it
/// changes with the backlog, as a place or a score would, so the same set
/// makes the same branch. It also never refers to an issue or pull request
/// in a form GitHub turns into a link (a URL, or `#` and a number), because
/// once the branch is pushed to a fork, such a commit appears on that
/// issue's timeline, and again every time the branch is remade.
pub fn merge_message(report: &Report, number: u64) -> String {
    match report.change(number) {
        Some(change) => format!(
            "Merge pull request {number}: {}\n",
            unlinked(&ascii(&change.title))
        ),
        None => format!("Merge pull request {number}\n"),
    }
}

/// `text` without anything GitHub would turn into a link to an issue or
/// pull request: `#` before a digit (as in `#12` or `owner/name#12`)
/// becomes `number `, `GH-12` becomes `GH 12`, and URLs lose their
/// `http://` or `https://`.
fn unlinked(text: &str) -> String {
    let text = text.replace("https://", "").replace("http://", "");
    let mut out = String::new();
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        let digit = chars.peek().is_some_and(char::is_ascii_digit);
        match c {
            '#' if digit => out.push_str("number "),
            '-' if digit && out.ends_with("GH") => out.push(' '),
            _ => out.push(c),
        }
    }
    out
}

fn describe_plan(out: &mut String, plan: &Plan, report: &Report) {
    let mut line = |indent: usize, text: &str| {
        out.push_str(&" ".repeat(indent));
        out.push_str(text);
        out.push('\n');
    };
    let of = |numbers: &[u64]| {
        let (score, hours) = numbers
            .iter()
            .filter_map(|&n| report.change(n))
            .fold((0.0, 0.0), |(s, h), c| (s + c.score, h + c.size.hours));
        format!("score {score:.2}, {} of review", describe_hours(hours))
    };
    let considered = match plan.scope.as_str() {
        "chosen" => format!("the {} chosen", plan.considered.len()),
        scope => format!("{scope}, its first {}", plan.considered.len()),
    };
    if plan.merge.is_empty() {
        line(0, &format!("{}: none to merge", capitalized(&considered)));
    } else {
        line(
            0,
            &format!(
                "{}: merge {}, in this order ({})",
                capitalized(&considered),
                plan.merge.len(),
                of(&plan.merge)
            ),
        );
    }
    let place = |n: u64| {
        report.change(n).map_or_else(
            || format!("#{n}"),
            |c| format!("#{n} ({} lane, place {})", c.lane.name(), c.rank),
        )
    };
    for (i, &n) in plan.merge.iter().enumerate() {
        let Some(change) = report.change(n) else {
            continue;
        };
        line(
            2,
            &format!(
                "{:>2}. {}, score {:.2}: {}",
                i + 1,
                place(n),
                change.score,
                change.title
            ),
        );
    }
    let link = |n: u64| format!("#{n}");
    let file = |f: &str| f.to_string();
    if !plan.left_out.is_empty() {
        line(2, &format!("Left out, {}:", plan.left_out.len()));
        for left in &plan.left_out {
            line(
                4,
                &format!(
                    "{}: {}",
                    place(left.number),
                    left.why.describe(&link, &file)
                ),
            );
        }
    }
    if !plan.rebase.is_empty() {
        line(2, &format!("Then needing a rebase, {}:", plan.rebase.len()));
        for rebase in &plan.rebase {
            let with: Vec<String> = rebase
                .with
                .iter()
                .map(|w| {
                    format!(
                        "#{} in {}",
                        w.number,
                        crate::together::some(&w.files, &file)
                    )
                })
                .collect();
            line(
                4,
                &format!(
                    "{}: conflicts with {}",
                    place(rebase.number),
                    with.join("; ")
                ),
            );
        }
    }
    line(
        2,
        &match plan.merged {
            true => format!(
                "Merged with git onto {} ({}), one at a time in this order.",
                report.rev,
                report.short_commit()
            ),
            false => "Not merged with git: chosen from pairwise conflicts only.".to_string(),
        },
    );
}

/// How a branch made from a plan built (see [`crate::fork`]), in ASCII:
/// each pull request the build left out and why; then the steps the branch
/// passes, or the step it fails and whether the revision itself already
/// fails; and whether the build ran out of time.
pub fn built_text(built: &BuildResult, report: &Report) -> String {
    let mut out = String::new();
    let place = |n: u64| {
        report.change(n).map_or_else(
            || format!("#{n}"),
            |c| format!("#{n} ({} lane, place {})", c.lane.name(), c.rank),
        )
    };
    let printed = |out: &mut String, step: &StepRun| {
        out.push_str(&format!("{}:\n", step_summary(step)));
        for line in step.output.lines() {
            out.push_str(&format!("      | {line}\n"));
        }
    };
    if !built.left_out.is_empty() {
        out.push_str(&format!(
            "Left out after building, {}:\n",
            built.left_out.len()
        ));
        for broken in &built.left_out {
            match &broken.why {
                BuildBreak::Fails { step } => {
                    out.push_str(&format!(
                        "  {}: fails {} on both runs when merged after the pull requests above \
                         it, though those pass; ",
                        place(broken.number),
                        step.name
                    ));
                    printed(&mut out, step);
                }
                BuildBreak::Conflicts => out.push_str(&format!(
                    "  {}: its merge conflicts with the pull requests before it\n",
                    place(broken.number)
                )),
                BuildBreak::StackedOn { on } => out.push_str(&format!(
                    "  {}: stacked on #{on}, which was left out\n",
                    place(broken.number)
                )),
            }
        }
    }
    match (&built.revision, built.run.failed()) {
        (Some(revision), Some(failed)) => {
            let step = revision.failed().unwrap_or(failed);
            let rev = format!("{} ({})", report.rev, report.short_commit());
            out.push_str(&format!(
                "{}; ",
                revision_fails(&failed.name, &step.name, &rev)
            ));
            printed(&mut out, step);
        }
        // The branch fails, and the build stopped before it found which
        // merge fails it.
        (None, Some(failed)) => {
            out.push_str(&format!("The branch fails {}; ", failed.name));
            printed(&mut out, failed);
        }
        // The build stopped before the branch was run.
        (_, None) if built.run.steps.is_empty() => {}
        (_, None) => {
            let steps: Vec<String> = (built.run.steps.iter())
                .map(|step| format!("{} in {}", step.name, describe_seconds(step.seconds)))
                .collect();
            out.push_str(&format!("Built: it passes {}.\n", steps.join(", ")));
        }
    }
    if built.stopped {
        out.push_str(&format!("{}\n", stopped(built)));
    }
    ascii(&out)
}

/// The sentence for a branch that fails a step when the revision itself
/// already fails that step or an earlier one (`revision_step`), so the
/// failure can't be traced to any one merge.
pub(super) fn revision_fails(failed: &str, revision_step: &str, rev: &str) -> String {
    let also = match revision_step == failed {
        true => format!("{rev} itself fails it too"),
        false => format!("{rev} itself already fails {revision_step}, an earlier step"),
    };
    format!(
        "The branch fails {failed}, but {also}, so the failure can't be traced to any merge \
         and no pull request is left out for it"
    )
}

/// What a build that hit its time limit didn't get to finish.
pub(super) fn stopped(built: &BuildResult) -> &'static str {
    match built.run.steps.is_empty() {
        true => "The build hit its time limit before the branch finished its steps.",
        false => "The build hit its time limit before the failing merge was found.",
    }
}

/// How long a failed step ran, and how many lines of its output are quoted
/// (from the line its `quote_from` pattern matches, or else its last
/// lines).
pub(super) fn step_summary(step: &StepRun) -> String {
    let lines = step.output.lines().count();
    format!(
        "after {}, {lines} line{} of output shown",
        describe_seconds(step.seconds),
        if lines == 1 { "" } else { "s" }
    )
}

/// `seconds` in words: in seconds under two minutes, else in minutes
/// (rounded to the nearest) under two hours, else in hours and minutes.
pub(super) fn describe_seconds(seconds: u64) -> String {
    let minutes = (seconds + 30) / 60;
    match (seconds, minutes) {
        (0..120, _) => format!("{seconds} s"),
        (_, 0..120) => format!("{minutes} min"),
        _ => format!("{} h {} min", minutes / 60, minutes % 60),
    }
}

fn capitalized(text: &str) -> String {
    let mut chars = text.chars();
    chars.next().map_or_else(String::new, |first| {
        first.to_ascii_uppercase().to_string() + chars.as_str()
    })
}
