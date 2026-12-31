//! The backlog's history: a CSV with one row of counts per day, covering
//! the open pull requests and issues, each lane and each check, and a CSV
//! per day of the review order, one row per open pull request with the
//! facts its place comes from. The daily workflow commits both, which also
//! keeps GitHub from disabling the workflow's schedule for inactivity.

use std::fmt::Write;
use std::path::{Path, PathBuf};

use anyhow::{Result, bail};

use crate::checks;
use crate::order::{self, Lane};
use crate::report::Report;

/// Returns one day's row of counts, as (column, value) pairs.
///
/// The columns are the day the snapshot was last updated (UTC), the
/// commit that changes were compared with, the open pull requests and
/// issues, each lane's pull requests, and the pull requests that break
/// each check. Fails if the snapshot isn't known to be up to date, because
/// then the row has no date.
pub fn counts(report: &Report) -> Result<Vec<(String, String)>> {
    let Some(day) = report.synced_at else {
        bail!("the snapshot has never been updated; run `snapshot` first");
    };
    let mut row = vec![
        ("date".to_string(), day.strftime("%Y-%m-%d").to_string()),
        ("commit".to_string(), report.commit.clone()),
        (
            "pull_requests".to_string(),
            report.changes.len().to_string(),
        ),
        ("issues".to_string(), report.open_issues.to_string()),
    ];
    for lane in report.lanes_shown() {
        let count = report.lanes.get(&lane).map_or(0, Vec::len);
        row.push((lane.name().to_string(), count.to_string()));
    }
    for name in checks::NAMES {
        let count = report
            .changes
            .iter()
            .filter(|change| change.checks.iter().any(|check| check.name() == name))
            .count();
        row.push((name.replace('-', "_"), count.to_string()));
    }
    Ok(row)
}

/// The columns of a day's review order.
pub const ORDER_COLUMNS: &[&str] = &[
    "lane",
    "place",
    "number",
    "updated_at",
    "draft",
    "waiting",
    "tier",
    "lowered",
    "fix",
    "votes",
    "own_votes",
    "review_hours",
    "effective_lines",
    "conflicts",
    "replaced",
    "radius",
    "idle_days",
    "checks",
    "score",
];

/// Returns the day's review order as CSV: every open pull request, lane by
/// lane in review order, with the facts its place comes from. Kept one
/// file per day, it is what a later ranking can be scored against: where
/// each pull request stood each day, and what the maintainers then merged
/// or closed. The values are numbers and keywords, so nothing is quoted;
/// checks are separated by spaces. Review hours and the score are kept
/// with their full precision, so that the rows can be scored again with
/// other weights (see [`crate::outcomes`]); the orders of 2026-12-29 and
/// 2026-12-30 have the hours rounded to two decimals, and orders before
/// 2026-12-31 have no idle days. Fails as [`counts`] does when the
/// snapshot has no date.
pub fn order(report: &Report) -> Result<String> {
    let Some(synced_at) = report.synced_at else {
        bail!("the snapshot has never been updated; run `snapshot` first");
    };
    let mut out = ORDER_COLUMNS.join(",");
    out.push('\n');
    let flag = |on: bool| if on { "yes" } else { "no" };
    for lane in Lane::ALL {
        for number in report.lanes.get(&lane).into_iter().flatten() {
            let Some(change) = report.change(*number) else {
                continue;
            };
            let checks: Vec<&str> = change.checks.iter().map(|c| c.name()).collect();
            let _ = writeln!(
                out,
                "{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{}",
                lane.name(),
                change.rank,
                change.number,
                change.updated_at,
                flag(change.draft),
                flag(!change.waiting.is_empty()),
                change.risk.tier.name(),
                flag(change.risk.lowered),
                change.fix.map_or("", |fix| fix.severity.key()),
                change.votes.total(),
                change.votes.own,
                change.size.hours,
                change.size.effective,
                change.conflicts.len(),
                change.replaced,
                change.radius(),
                order::idle_days(change.updated_at, synced_at),
                checks.join(" "),
                change.score,
            );
        }
    }
    Ok(out)
}

/// Where a day's order goes, beside the counts: `history/<slug>.csv` keeps
/// its orders in `history/<slug>/<date>.csv`. The date is the row's.
pub fn order_path(history: &Path, row: &[(String, String)]) -> Result<PathBuf> {
    let Some((_, day)) = row.iter().find(|(column, _)| column == "date") else {
        bail!("the row has no date");
    };
    Ok(orders_dir(history)?.join(format!("{day}.csv")))
}

/// The directory a history's orders are in: the history's path without
/// its extension.
pub fn orders_dir(history: &Path) -> Result<PathBuf> {
    let dir = history.with_extension("");
    if dir == history {
        bail!("{} has no extension to replace", history.display());
    }
    Ok(dir)
}

/// Summarizes a row in one line, such as
/// `2026-12-04: 493 pull requests, 550 issues; fast 106, ...`.
pub fn describe(row: &[(String, String)]) -> String {
    let value = |name: &str| {
        row.iter()
            .find(|(column, _)| column == name)
            .map_or("", |(_, value)| value.as_str())
    };
    let rest: Vec<String> = row
        .iter()
        .skip(4)
        .map(|(column, value)| format!("{} {value}", column.replace('_', "-")))
        .collect();
    format!(
        "{}: {} pull requests, {} issues; {}",
        value("date"),
        value("pull_requests"),
        value("issues"),
        rest.join(", ")
    )
}

/// Returns `history`, a CSV in the format this module writes, with `row`
/// merged in. `row` replaces the row with the same date if there is one,
/// and is added otherwise; the rows are sorted by date. A column that the
/// history lacks is added, and left empty in the earlier rows. A column
/// that `row` lacks is kept, after `row`'s columns, and left empty in the
/// new row.
pub fn merge(history: &str, row: &[(String, String)]) -> Result<String> {
    let mut lines = history.lines().filter(|line| !line.trim().is_empty());
    let old_columns: Vec<&str> = lines
        .next()
        .map_or(Vec::new(), |line| line.split(',').collect());
    let mut rows: Vec<Vec<(&str, &str)>> = Vec::new();
    for (i, line) in lines.enumerate() {
        let values: Vec<&str> = line.split(',').collect();
        if values.len() != old_columns.len() {
            bail!(
                "row {} of the history has {} values for {} columns",
                i + 2,
                values.len(),
                old_columns.len()
            );
        }
        rows.push(old_columns.iter().copied().zip(values).collect());
    }
    if !old_columns.is_empty() && old_columns[0] != "date" {
        bail!(
            "the history's first column is {:?}, not date",
            old_columns[0]
        );
    }
    for (column, value) in row {
        if value.contains([',', '"', '\n', '\r']) {
            bail!("{column} {value:?} can't be a CSV value as the history writes them");
        }
    }

    let mut columns: Vec<&str> = row.iter().map(|(column, _)| column.as_str()).collect();
    for column in &old_columns {
        if !columns.contains(column) {
            columns.push(column);
        }
    }
    let date = |values: &[(&str, &str)]| {
        values
            .iter()
            .find(|(column, _)| *column == "date")
            .map_or("", |(_, value)| *value)
            .to_string()
    };
    let new: Vec<(&str, &str)> = row
        .iter()
        .map(|(column, value)| (column.as_str(), value.as_str()))
        .collect();
    let day = date(&new);
    rows.retain(|values| date(values) != day);
    rows.push(new);
    rows.sort_by_key(|values| date(values));

    let mut out = columns.join(",");
    out.push('\n');
    for values in &rows {
        let line: Vec<&str> = columns
            .iter()
            .map(|column| {
                values
                    .iter()
                    .find(|(name, _)| name == column)
                    .map_or("", |(_, value)| *value)
            })
            .collect();
        out.push_str(&line.join(","));
        out.push('\n');
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(values: &[(&str, &str)]) -> Vec<(String, String)> {
        values
            .iter()
            .map(|(column, value)| (column.to_string(), value.to_string()))
            .collect()
    }

    #[test]
    fn a_first_row_starts_the_history() {
        let day = row(&[("date", "2026-12-04"), ("pull_requests", "493")]);
        assert_eq!(
            merge("", &day).unwrap(),
            "date,pull_requests\n2026-12-04,493\n"
        );
    }

    #[test]
    fn a_day_has_one_row_and_the_days_are_in_order() {
        let history = "date,pull_requests\n2026-12-02,490\n2026-12-04,493\n";
        let again = row(&[("date", "2026-12-04"), ("pull_requests", "495")]);
        assert_eq!(
            merge(history, &again).unwrap(),
            "date,pull_requests\n2026-12-02,490\n2026-12-04,495\n"
        );
        let between = row(&[("date", "2026-12-03"), ("pull_requests", "491")]);
        assert_eq!(
            merge(history, &between).unwrap(),
            "date,pull_requests\n2026-12-02,490\n2026-12-03,491\n2026-12-04,493\n"
        );
    }

    #[test]
    fn a_new_column_is_empty_before_and_an_old_one_is_kept() {
        let history = "date,pull_requests,stale\n2026-12-03,490,7\n";
        let day = row(&[
            ("date", "2026-12-04"),
            ("pull_requests", "493"),
            ("new", "2"),
        ]);
        assert_eq!(
            merge(history, &day).unwrap(),
            "date,pull_requests,new,stale\n2026-12-03,490,,7\n2026-12-04,493,2,\n"
        );
    }

    #[test]
    fn a_days_order_goes_beside_the_counts() {
        let day = row(&[("date", "2026-12-29"), ("pull_requests", "493")]);
        assert_eq!(
            order_path(Path::new("history/o-candle.csv"), &day).unwrap(),
            Path::new("history/o-candle/2026-12-29.csv")
        );
        assert!(order_path(Path::new("history/o-candle"), &day).is_err());
        assert!(order_path(Path::new("history/o-candle.csv"), &row(&[])).is_err());
    }

    #[test]
    fn an_unreadable_history_is_left_alone() {
        let day = row(&[("date", "2026-12-04"), ("pull_requests", "493")]);
        assert!(merge("date,pull_requests\n2026-12-03,490,1\n", &day).is_err());
        assert!(merge("pull_requests,date\n490,2026-12-03\n", &day).is_err());
        let comma = row(&[("date", "2026-12-04"), ("commit", "a,b")]);
        assert!(merge("", &comma).is_err());
    }

    #[test]
    fn the_counts_say_what_they_count() {
        let day = row(&[
            ("date", "2026-12-04"),
            ("commit", "27c71477232e"),
            ("pull_requests", "493"),
            ("issues", "550"),
            ("fast", "106"),
            ("too_large", "61"),
        ]);
        assert_eq!(
            describe(&day),
            "2026-12-04: 493 pull requests, 550 issues; fast 106, too-large 61"
        );
    }
}
