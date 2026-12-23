//! Cargo manifests: the version of each dependency that a manifest
//! requires, and the dependencies a change bumps. A bump is found from the
//! change's diff, whether Dependabot made it or a person bumped the
//! dependency along with the code changes the new version needs. The
//! revision may have the bump already, requiring that version or a newer
//! one (see [`landed`]); the commit that gave it the version is a
//! [`Landing`].

use std::collections::BTreeMap;

use jiff::Timestamp;
use semver::{Op, Prerelease, Version, VersionReq};
use serde::{Deserialize, Serialize};

/// The tables that list dependencies, both at the top level of a manifest
/// and under each `[target.<cfg>]`.
const TABLES: [&str; 3] = ["dependencies", "dev-dependencies", "build-dependencies"];

/// A change to the version of a dependency that one manifest requires.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Bump {
    /// The crate's name: its key, or `package` when the key renames the
    /// crate.
    pub name: String,
    pub from: String,
    pub to: String,
    /// The version the revision requires now, if its manifest lists the
    /// dependency. This shows a bump that the revision has since caught up
    /// with or moved past.
    pub now: Option<String>,
}

/// A dependency's crate name and the version required of it.
type Requirement = (String, String);

/// Returns the version of each dependency that the manifest `text`
/// requires, or `None` if `text` isn't valid TOML.
///
/// Entries are keyed by the table the dependency is listed in and its key
/// there, and give its crate name (from `package` when the key renames the
/// crate) and the version: `("dependencies", "rand")` maps to
/// `("rand", "0.9")`, and `("dependencies", "rand08")` can map to
/// `("rand", "0.8")`. A dependency without a `version` (only a path, a git
/// repository or `workspace = true`) has no entry.
pub fn requirements(text: &str) -> Option<BTreeMap<(String, String), Requirement>> {
    let manifest: toml::Table = text.parse().ok()?;
    let mut out = BTreeMap::new();
    let mut read = |table: Option<&toml::Value>, at: String| {
        let Some(table) = table.and_then(toml::Value::as_table) else {
            return;
        };
        for (key, spec) in table {
            let (name, version) = match spec {
                toml::Value::String(version) => (key.as_str(), Some(version.as_str())),
                toml::Value::Table(spec) => (
                    spec.get("package")
                        .and_then(toml::Value::as_str)
                        .unwrap_or(key),
                    spec.get("version").and_then(toml::Value::as_str),
                ),
                _ => (key.as_str(), None),
            };
            if let Some(version) = version {
                out.insert(
                    (at.clone(), key.clone()),
                    (name.to_string(), version.to_string()),
                );
            }
        }
    };
    for table in TABLES {
        read(manifest.get(table), table.to_string());
    }
    if let Some(workspace) = manifest.get("workspace").and_then(toml::Value::as_table) {
        read(
            workspace.get("dependencies"),
            "workspace.dependencies".to_string(),
        );
    }
    if let Some(targets) = manifest.get("target").and_then(toml::Value::as_table) {
        for (target, tables) in targets {
            for table in TABLES {
                read(tables.get(table), format!("target.{target}.{table}"));
            }
        }
    }
    Some(out)
}

/// Returns the dependencies that a change from `before` to `after` bumps:
/// those listed with a version on both sides, under the same key and crate,
/// with different versions. Adding or removing a dependency isn't a bump.
/// `now` is the manifest at the revision, if the revision has one. If it
/// doesn't list the crate under the bump's own table and key, the current
/// version comes from the first table that lists the crate:
/// `dependencies`, then `dev-dependencies` and `build-dependencies`, then
/// a target's tables. A bump made in several tables is one bump when the
/// revision requires the same version in each, and one per version
/// otherwise. Returns `None` if either side isn't valid TOML.
pub fn bumps(before: &str, after: &str, now: Option<&str>) -> Option<Vec<Bump>> {
    let (before, after) = (requirements(before)?, requirements(after)?);
    let now = now.and_then(requirements).unwrap_or_default();
    let mut found: Vec<((bool, usize), Bump)> = after
        .iter()
        .filter_map(|(key, (name, to))| {
            let (_, from) = before
                .get(key)
                .filter(|(was, from)| was == name && from != to)?;
            let bump = Bump {
                name: name.clone(),
                from: from.clone(),
                to: to.clone(),
                now: now
                    .get(key)
                    .filter(|(listed, _)| listed == name)
                    .or_else(|| {
                        now.iter()
                            .filter(|(_, (listed, _))| listed == name)
                            .min_by_key(|((at, _), _)| table_order(at))
                            .map(|(_, requirement)| requirement)
                    })
                    .map(|(_, version)| version.clone()),
            };
            Some((table_order(&key.0), bump))
        })
        .collect();
    // The same bump in several tables counts once when the revision has
    // the same version in each. When it doesn't, the revision has caught
    // up in one table and not another, and each version is kept, in table
    // order.
    found.sort_by(|(at, a), (bt, b)| {
        (&a.name, &a.from, &a.to, at).cmp(&(&b.name, &b.from, &b.to, bt))
    });
    found.dedup_by(|(_, a), (_, b)| a == b);
    Some(found.into_iter().map(|(_, bump)| bump).collect())
}

/// Whether the change from `before` to `after` changes nothing in the
/// manifest but the versions of the dependencies it bumps: with each
/// bumped version put back, the two documents are equal. False when it
/// also changes a dependency's features, adds or removes a dependency, or
/// edits anything else, such as the package's own version. `None` if
/// either side isn't valid TOML.
pub fn only_bumps(before: &str, after: &str) -> Option<bool> {
    let before: toml::Table = before.parse().ok()?;
    let mut after: toml::Table = after.parse().ok()?;
    let mut paths: Vec<Vec<String>> = TABLES.iter().map(|table| vec![table.to_string()]).collect();
    paths.push(vec!["workspace".to_string(), "dependencies".to_string()]);
    if let Some(targets) = before.get("target").and_then(toml::Value::as_table) {
        for target in targets.keys() {
            for table in TABLES {
                paths.push(vec![
                    "target".to_string(),
                    target.clone(),
                    table.to_string(),
                ]);
            }
        }
    }
    for path in paths {
        let Some(was) = lookup(&before, &path).and_then(toml::Value::as_table) else {
            continue;
        };
        let Some(now) = lookup_mut(&mut after, &path).and_then(toml::Value::as_table_mut) else {
            continue;
        };
        for (key, spec) in now.iter_mut() {
            match (was.get(key), spec) {
                (Some(toml::Value::String(old)), toml::Value::String(new)) => *new = old.clone(),
                (Some(toml::Value::Table(old)), toml::Value::Table(new)) => {
                    if let (Some(toml::Value::String(old)), Some(toml::Value::String(new))) =
                        (old.get("version"), new.get_mut("version"))
                    {
                        *new = old.clone();
                    }
                }
                _ => {}
            }
        }
    }
    Some(before == after)
}

fn lookup<'a>(table: &'a toml::Table, path: &[String]) -> Option<&'a toml::Value> {
    let (first, rest) = path.split_first()?;
    let mut value = table.get(first)?;
    for part in rest {
        value = value.as_table()?.get(part)?;
    }
    Some(value)
}

fn lookup_mut<'a>(table: &'a mut toml::Table, path: &[String]) -> Option<&'a mut toml::Value> {
    let (first, rest) = path.split_first()?;
    let mut value = table.get_mut(first)?;
    for part in rest {
        value = value.as_table_mut()?.get_mut(part)?;
    }
    Some(value)
}

/// Whether `path` is a Cargo manifest or lock file.
pub fn is_manifest(path: &str) -> bool {
    matches!(path.rsplit('/').next(), Some("Cargo.toml" | "Cargo.lock"))
}

/// Whether the requirement `now` has a bump to `to` already: it admits the
/// lowest version `to` names, or every version it admits is newer. Both
/// are requirements as a manifest writes them (`3`, `0.29`, `=0.3.104`,
/// `>=1, <2`), each taken at the lowest version its first comparator
/// admits (see `lowest_of`). False when either doesn't parse or has no
/// lowest version, as `*` and `<2` don't.
pub fn landed(now: &str, to: &str) -> bool {
    let (Ok(now), Some(to)) = (VersionReq::parse(now), lowest(to)) else {
        return false;
    };
    if now.comparators.is_empty() {
        return false;
    }
    now.matches(&to) || lowest_of(&now).is_some_and(|lowest| lowest > to)
}

/// Whether a bump from `from` to `to` has landed on a revision requiring
/// `now`: it moves up, and `now` has `to` (see [`landed`]). A change that
/// moves a requirement down asks for something the revision doesn't have,
/// whatever it requires. `None` for `now` is a crate the revision's
/// manifest doesn't list, which hasn't landed.
pub fn landed_bump(from: &str, to: &str, now: Option<&str>) -> bool {
    let upward = match (lowest(from), lowest(to)) {
        (Some(from), Some(to)) => from < to,
        _ => false,
    };
    upward && now.is_some_and(|now| landed(now, to))
}

/// Whether `bumps` have all landed (see [`landed_bump`]), and there is at
/// least one.
pub fn all_landed(bumps: &[&Bump]) -> bool {
    !bumps.is_empty()
        && bumps
            .iter()
            .all(|bump| landed_bump(&bump.from, &bump.to, bump.now.as_deref()))
}

fn lowest(req: &str) -> Option<Version> {
    lowest_of(&VersionReq::parse(req).ok()?)
}

/// The lowest version a requirement's first comparator admits: the version
/// it names, with a missing minor or patch read as 0 and a prerelease
/// kept, or, for `>`, the version after the one it names (`>1.0.0` admits
/// 1.0.1 first, `>1.0` 1.1.0, `>1` 2.0.0, and `>1.0.0-rc.1` the release).
/// `None` for a comparator that only bounds versions from above.
fn lowest_of(req: &VersionReq) -> Option<Version> {
    let first = req.comparators.first()?;
    let mut version = Version::new(
        first.major,
        first.minor.unwrap_or(0),
        first.patch.unwrap_or(0),
    );
    version.pre = first.pre.clone();
    match first.op {
        Op::Less | Op::LessEq => return None,
        Op::Greater if !version.pre.is_empty() => version.pre = Prerelease::EMPTY,
        Op::Greater if first.patch.is_some() => version.patch += 1,
        Op::Greater if first.minor.is_some() => version.minor += 1,
        Op::Greater => version.major += 1,
        _ => {}
    }
    Some(version)
}

/// The table and key that list the crate `name` in the manifest `text`,
/// as [`bumps`] picks the current version of a bump: from the first table
/// listing the crate, in [`table_order`]. `None` when no table lists it
/// with a version, or `text` isn't valid TOML.
pub fn listing(text: &str, name: &str) -> Option<(String, String)> {
    requirements(text)?
        .into_iter()
        .filter(|(_, (listed, _))| listed == name)
        .min_by_key(|((at, _), _)| table_order(at))
        .map(|(key, _)| key)
}

/// The line of the manifest `text`, counted from 1, that gives the
/// version of the dependency under `key` in table `at`: the line `key =
/// ...` under the header `[at]`, or the line `version = ...` under the
/// header `[at.key]`. Headers are compared without quotes or spaces, so
/// `target.cfg(unix).dependencies` matches
/// `[target.'cfg(unix)'.dependencies]`. `None` when there is no such line.
pub fn line_of(text: &str, at: &str, key: &str) -> Option<usize> {
    let plain = |s: &str| -> String {
        s.chars()
            .filter(|c| !matches!(c, '\'' | '"' | ' ' | '\t'))
            .collect()
    };
    let (table, own) = (plain(at), plain(&format!("{at}.{key}")));
    let mut header = String::new();
    for (i, line) in text.lines().enumerate() {
        let trimmed = line.trim_start();
        if let Some(rest) = trimmed.strip_prefix('[')
            && let Some(name) = rest.trim_start_matches('[').split(']').next()
        {
            header = plain(name);
            continue;
        }
        let wanted = if header == table {
            key
        } else if header == own {
            "version"
        } else {
            continue;
        };
        let assigns = trimmed
            .strip_prefix(wanted)
            .or_else(|| trimmed.strip_prefix(&format!("\"{wanted}\"")))
            .is_some_and(|rest| rest.trim_start().starts_with('='));
        if assigns {
            return Some(i + 1);
        }
    }
    None
}

/// Where a revision got its requirement for a dependency: the last commit
/// to the dependency's line in a manifest (see
/// [`WorkClone::landing`](crate::repo::WorkClone::landing)).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Landing {
    pub manifest: String,
    /// The crate's name.
    pub name: String,
    pub commit: String,
    pub at: Timestamp,
    /// The commit's subject line.
    pub subject: String,
    /// The pull request the subject ends with, as GitHub's squash merges
    /// write it: `(#4137)`.
    pub by: Option<u64>,
}

/// The pull request number a squash merge's subject ends with, `(#N)`.
pub fn squashed_from(subject: &str) -> Option<u64> {
    let (_, number) = subject.trim_end().strip_suffix(')')?.rsplit_once("(#")?;
    number.parse().ok()
}

/// The sort key that picks which of the tables listing a dependency
/// represents it: top-level tables come before a target's, and
/// `dependencies` comes before `dev-dependencies` and
/// `build-dependencies`.
fn table_order(at: &str) -> (bool, usize) {
    let table = at.rsplit('.').next().unwrap_or(at);
    let position = TABLES.iter().position(|t| *t == table);
    (at.starts_with("target."), position.unwrap_or(TABLES.len()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requirements_are_read_from_every_dependency_table() {
        let found = requirements(
            r#"
            [package]
            name = "x"
            version = "0.1.0"
            [dependencies]
            rand = "0.9"
            half = { version = "2.5", features = ["num-traits"] }
            core = { package = "candle-core", version = "0.9" }
            local = { path = "../local" }
            shared = { workspace = true }
            [dependencies.serde]
            version = "1"
            [dev-dependencies]
            criterion = "0.5"
            [target.'cfg(unix)'.dependencies]
            libc = "0.2"
            [workspace.dependencies]
            cudarc = "0.19.8"
            "#,
        )
        .unwrap();
        let found: Vec<(&str, &str, &str, &str)> = found
            .iter()
            .map(|((at, key), (name, version))| {
                (at.as_str(), key.as_str(), name.as_str(), version.as_str())
            })
            .collect();
        assert_eq!(
            found,
            [
                ("dependencies", "core", "candle-core", "0.9"),
                ("dependencies", "half", "half", "2.5"),
                ("dependencies", "rand", "rand", "0.9"),
                ("dependencies", "serde", "serde", "1"),
                ("dev-dependencies", "criterion", "criterion", "0.5"),
                ("target.cfg(unix).dependencies", "libc", "libc", "0.2"),
                ("workspace.dependencies", "cudarc", "cudarc", "0.19.8"),
            ]
        );
        assert!(requirements("[dependencies\nrand = 1").is_none());
    }

    #[test]
    fn a_bump_changes_a_listed_version() {
        let before = "[dependencies]\nrand = \"0.8\"\nzip = \"1\"\nold = \"1\"\n\
                      [dev-dependencies]\nrand = \"0.8\"\n";
        let after = "[dependencies]\nrand = \"0.9\"\nzip = \"1\"\nnew = \"1\"\n\
                     [dev-dependencies]\nrand = \"0.9\"\n";
        let now = "[dependencies]\nrand = \"0.8.5\"\n";
        // The same bump in two tables counts once, adding or removing a
        // dependency isn't a bump, and the bump carries the version the
        // revision has now, taken from another table if necessary.
        assert_eq!(
            bumps(before, after, Some(now)).unwrap(),
            [Bump {
                name: "rand".into(),
                from: "0.8".into(),
                to: "0.9".into(),
                now: Some("0.8.5".into()),
            }]
        );
        assert_eq!(bumps(before, after, None).unwrap()[0].now, None);
        assert_eq!(bumps(before, before, None).unwrap(), []);
        assert!(bumps(before, "not toml [", None).is_none());
    }

    #[test]
    fn a_bump_in_two_tables_is_one_per_version_main_has() {
        // Main requires a different version in each table, so the bump is
        // kept once per version, `[dependencies]` first: main may have
        // caught up with the bump in one table and not the other.
        let before = "[dependencies]\nrand = \"0.8\"\n[dev-dependencies]\nrand = \"0.8\"\n";
        let after = "[dependencies]\nrand = \"0.9\"\n[dev-dependencies]\nrand = \"0.9\"\n";
        let now = "[dependencies]\nrand = \"0.9\"\n[dev-dependencies]\nrand = \"0.8\"\n";
        let bump = |now: &str| Bump {
            name: "rand".into(),
            from: "0.8".into(),
            to: "0.9".into(),
            now: Some(now.into()),
        };
        let found = bumps(before, after, Some(now)).unwrap();
        assert_eq!(found, [bump("0.9"), bump("0.8")]);
        assert!(!all_landed(&found.iter().collect::<Vec<_>>()));
        // Once main has it in both tables, it is one landed bump.
        let caught_up = "[dependencies]\nrand = \"0.9\"\n[dev-dependencies]\nrand = \"0.9\"\n";
        let found = bumps(before, after, Some(caught_up)).unwrap();
        assert_eq!(found, [bump("0.9")]);
        assert!(all_landed(&found.iter().collect::<Vec<_>>()));
    }

    #[test]
    fn a_bump_main_lists_elsewhere_has_its_version_from_the_first_table() {
        // `build-dependencies` sorts first, but `[dependencies]` represents
        // the crate.
        let before = "[dev-dependencies]\nrand = \"0.8\"\n";
        let after = "[dev-dependencies]\nrand = \"0.9\"\n";
        let now = "[build-dependencies]\nrand = \"1.0\"\n[dependencies]\nrand = \"2.0\"\n";
        let found = bumps(before, after, Some(now)).unwrap();
        assert_eq!(found[0].now.as_deref(), Some("2.0"));
    }

    #[test]
    fn a_crate_listed_twice_under_two_keys_has_each_bump() {
        // rand 0.8 under its own name, and 0.9 under a renamed key.
        // Bumping the first is a bump, even though the renamed key sorts
        // after it.
        let before = "[dependencies]\nrand = \"0.8\"\n\
                      rand09 = { package = \"rand\", version = \"0.9\" }\n";
        let after = "[dependencies]\nrand = \"0.8.5\"\n\
                     rand09 = { package = \"rand\", version = \"0.9\" }\n";
        let found = bumps(before, after, Some(before)).unwrap();
        assert_eq!(
            found,
            [Bump {
                name: "rand".into(),
                from: "0.8".into(),
                to: "0.8.5".into(),
                now: Some("0.8".into()),
            }]
        );
        // Main's version is the one for this crate, not for another crate
        // under the same key.
        let now = "[dependencies]\nrand = { package = \"fastrand\", version = \"2\" }\n\
                   rand09 = { package = \"rand\", version = \"0.9\" }\n";
        assert_eq!(
            bumps(before, after, Some(now)).unwrap()[0].now.as_deref(),
            Some("0.9")
        );
        // A key changed to refer to another crate isn't a bump of either
        // crate.
        let moved = "[dependencies]\nrand = { package = \"fastrand\", version = \"2\" }\n\
                     rand09 = { package = \"rand\", version = \"0.9\" }\n";
        assert_eq!(bumps(before, moved, None).unwrap(), []);
    }

    #[test]
    fn a_requirement_has_landed_a_bump_it_admits_or_exceeds() {
        // Candle's revision against the bumps open on 2026-12-23.
        assert!(landed("3", "3"));
        assert!(!landed("0.29", "0.30"));
        assert!(!landed("=0.3.104", "=0.3.107"));
        assert!(!landed("0.12.5", "0.13.0"));
        // The revision moved past these bumps.
        assert!(landed("0.19.0", "0.14.0"));
        assert!(landed("2", "2.0.12"));
        assert!(landed("60", "54.3.0"));
        assert!(landed("1.48.0", "1.44.1"));
        assert!(landed("0.9.2", "0.9.0"));
        assert!(landed(">=1, <2", "1.2"));
        // A prerelease keeps its identifier on both sides.
        assert!(landed("=1.0.0-rc.1", "=1.0.0-rc.1"));
        assert!(landed("1.0.0", "1.0.0-rc.1"));
        assert!(!landed("=1.0.0-rc.1", "1.0.0"));
        // An exclusive lower bound starts after the version it names.
        assert!(!landed("=1.0.0", ">1.0.0"));
        assert!(landed("1.0.1", ">1.0.0"));
        assert!(landed(">1.0.0", "1.0.1"));
        assert!(!landed("=1.0.0", ">1.0"));
        assert!(landed("1.1", ">1.0"));
        assert!(landed("2", ">1"));
        assert!(landed("1.0.0", ">1.0.0-rc.1"));
        // A bump that only bounds from above has no lowest version.
        assert!(!landed("1", "<2"));
        // A bump lands only upward: a rollback asks for what the revision
        // doesn't have, even when the revision requires more.
        assert!(landed_bump("2", "3", Some("3")));
        assert!(landed_bump("0.8", "0.9", Some("0.9.2")));
        assert!(!landed_bump("3", "2", Some("3")));
        assert!(!landed_bump("3", "2", Some("2")));
        assert!(!landed_bump("0.8", "0.8.0", Some("0.8")));
        assert!(!landed_bump("2", "3", None));
        // Nothing to compare.
        assert!(!landed("*", "1"));
        assert!(!landed("1", "not a version"));
        let bump = |to: &str, now: Option<&str>| Bump {
            name: "x".into(),
            from: "0.1".into(),
            to: to.into(),
            now: now.map(String::from),
        };
        assert!(all_landed(&[
            &bump("3", Some("3")),
            &bump("0.9.0", Some("0.9.2"))
        ]));
        assert!(!all_landed(&[
            &bump("3", Some("3")),
            &bump("0.30", Some("0.29"))
        ]));
        assert!(!all_landed(&[&bump("3", None)]));
        assert!(!all_landed(&[]));
    }

    #[test]
    fn the_line_of_a_requirement_is_found_under_its_table() {
        let text = "[package]\nname = \"x\"\n\n[dev-dependencies]\nminijinja = \"2\"\n\n\
                    [dependencies]\nserde = \"1\"\nminijinja = { version = \"3\" }\n\
                    rand08 = { package = \"rand\", version = \"0.8\" }\n\n\
                    [target.'cfg(unix)'.dependencies]\nlibc = \"0.2\"\n\n\
                    [dependencies.half]\nversion = \"2\"\nfeatures = [\"serde\"]\n";
        // The crate's listing follows the table order bumps use, so a
        // runtime dependency wins over a dev dependency listed earlier.
        assert_eq!(
            listing(text, "minijinja"),
            Some(("dependencies".to_string(), "minijinja".to_string()))
        );
        assert_eq!(
            listing(text, "rand"),
            Some(("dependencies".to_string(), "rand08".to_string()))
        );
        assert_eq!(listing(text, "tokio"), None);
        assert_eq!(line_of(text, "dependencies", "minijinja"), Some(9));
        assert_eq!(line_of(text, "dev-dependencies", "minijinja"), Some(5));
        assert_eq!(line_of(text, "dependencies", "rand08"), Some(10));
        assert_eq!(
            line_of(text, "target.cfg(unix).dependencies", "libc"),
            Some(13)
        );
        // A dependency written as its own table gives its version line.
        assert_eq!(line_of(text, "dependencies", "half"), Some(16));
        assert_eq!(line_of(text, "dependencies", "tokio"), None);
        assert_eq!(line_of(text, "build-dependencies", "minijinja"), None);
    }

    #[test]
    fn a_manifest_change_may_be_only_bumps() {
        let before = "[package]\nname = \"x\"\nversion = \"0.1.0\"\n\n[dependencies]\n\
                      minijinja = \"2\"\nrand08 = { package = \"rand\", version = \"0.8\" }\n\n\
                      [target.'cfg(unix)'.dependencies]\nlibc = \"0.2\"\n";
        let bumped = before
            .replace("\"2\"", "\"3\"")
            .replace("version = \"0.8\"", "version = \"0.9\"")
            .replace("\"0.2\"", "\"0.3\"");
        assert_eq!(only_bumps(before, &bumped), Some(true));
        assert_eq!(only_bumps(before, before), Some(true));
        // Features, another dependency, a removed one, or the package
        // itself are more than bumps.
        let features = bumped.replace(
            "version = \"0.9\" }",
            "version = \"0.9\", features = [\"std\"] }",
        );
        assert_eq!(only_bumps(before, &features), Some(false));
        assert_eq!(
            only_bumps(before, &format!("{bumped}serde = \"1\"\n")),
            Some(false)
        );
        assert_eq!(
            only_bumps(before, &bumped.replace("libc = \"0.3\"\n", "")),
            Some(false)
        );
        assert_eq!(
            only_bumps(before, &bumped.replace("0.1.0", "0.2.0")),
            Some(false)
        );
        assert_eq!(only_bumps(before, "not toml ["), None);
    }

    #[test]
    fn a_squash_merge_subject_names_its_pull_request() {
        assert_eq!(squashed_from("Bump minijinja to 3 (#4137)"), Some(4137));
        assert_eq!(squashed_from("Bump minijinja to 3 (#4137)  "), Some(4137));
        assert_eq!(squashed_from("Fix (#12) then more"), None);
        assert_eq!(squashed_from("Merge pull request #4137"), None);
        assert_eq!(squashed_from("(#)"), None);
        assert!(is_manifest("candle-core/Cargo.toml"));
        assert!(is_manifest("Cargo.lock"));
        assert!(!is_manifest("src/lib.rs"));
    }
}
