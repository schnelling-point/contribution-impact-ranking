//! Cargo manifests: the version of each dependency that a manifest
//! requires, and the dependencies a change bumps. A bump is found from the
//! change's diff, whether Dependabot made it or a person bumped the
//! dependency along with the code changes the new version needs.

use std::collections::BTreeMap;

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
/// a target's tables. Returns `None` if either side isn't valid TOML.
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
    // The same bump in several tables counts once, and keeps the
    // revision's current version from the first of those tables.
    let same = |a: &Bump, b: &Bump| (&a.name, &a.from, &a.to) == (&b.name, &b.from, &b.to);
    found.sort_by(|(at, a), (bt, b)| {
        (&a.name, &a.from, &a.to, at).cmp(&(&b.name, &b.from, &b.to, bt))
    });
    found.dedup_by(|(_, a), (_, b)| same(a, b));
    Some(found.into_iter().map(|(_, bump)| bump).collect())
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
    fn a_bump_in_two_tables_has_what_main_has_in_the_first() {
        // Main requires a different version in each table. `0.8` sorts
        // first, but `[dependencies]` represents the crate.
        let before = "[dependencies]\nrand = \"0.8\"\n[dev-dependencies]\nrand = \"0.8\"\n";
        let after = "[dependencies]\nrand = \"0.9\"\n[dev-dependencies]\nrand = \"0.9\"\n";
        let now = "[dependencies]\nrand = \"0.8.5\"\n[dev-dependencies]\nrand = \"0.8\"\n";
        assert_eq!(
            bumps(before, after, Some(now)).unwrap(),
            [Bump {
                name: "rand".into(),
                from: "0.8".into(),
                to: "0.9".into(),
                now: Some("0.8.5".into()),
            }]
        );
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
}
