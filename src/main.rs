use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use clap::{Parser, Subcommand};
use contribution_impact_ranking::claims;
use contribution_impact_ranking::classify::Classifier;
use contribution_impact_ranking::codegraph;
use contribution_impact_ranking::config::{Config, Rank, Repository};
use contribution_impact_ranking::fixtures::{Fixture, GitFixture, to_ascii_json};
use contribution_impact_ranking::fork;
use contribution_impact_ranking::github::{self, GitHub, Http};
use contribution_impact_ranking::history;
use contribution_impact_ranking::local;
use contribution_impact_ranking::model::{Item, ItemKind};
use contribution_impact_ranking::order::Lane;
use contribution_impact_ranking::outcomes;
use contribution_impact_ranking::project::{self, BoardRef, Sync};
use contribution_impact_ranking::proposed::{self, Base, Proposal, ProposedBranch};
use contribution_impact_ranking::relations::{self, Related, Relations};
use contribution_impact_ranking::repeats;
use contribution_impact_ranking::repo::{self, WorkClone};
use contribution_impact_ranking::report::{self, Inputs, Report};
use contribution_impact_ranking::scores::Scorer;
use contribution_impact_ranking::site;
use contribution_impact_ranking::snapshot;
use contribution_impact_ranking::store::Store;
use contribution_impact_ranking::summaries;
use contribution_impact_ranking::together::{self, Scope};
use contribution_impact_ranking::topics::{self, Topics};
use contribution_impact_ranking::views::Views;
use jiff::Timestamp;

#[derive(Parser)]
#[command(version, about)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Validate a target config against a revision of a local clone.
    ///
    /// Every path pattern must match something at that revision. Prints the
    /// number of end points of each kind.
    CheckConfig {
        /// The target's TOML file, e.g. targets/huggingface-candle.toml.
        config: PathBuf,
        /// A local clone of the target repository.
        #[arg(long)]
        repo: PathBuf,
        /// The revision to check against: a branch, tag or commit, normally
        /// the target's default branch, e.g. upstream/main.
        #[arg(long, default_value = "HEAD")]
        rev: String,
        /// Also list every end point.
        #[arg(long)]
        list: bool,
    },
    /// Record issues and pull requests from GitHub as a frozen test fixture.
    ///
    /// Fetches each item with all of its files and commits and writes them
    /// as ASCII-only JSON. With no numbers, re-records the numbers already in
    /// the output file. Reads the token from GITHUB_TOKEN, or else from
    /// `gh auth token`.
    RecordFixtures {
        /// The target's TOML file; its [repository] says where to fetch from.
        #[arg(long)]
        target: PathBuf,
        /// The fixture file to write, e.g. tests/fixtures/huggingface-candle.json.
        #[arg(long)]
        out: PathBuf,
        /// Issue and pull request numbers.
        numbers: Vec<u64>,
    },
    /// Record git facts (commits and diffs) for the pull requests in an item
    /// fixture.
    ///
    /// The facts are read at the heads the item fixture records, and written
    /// as a test fixture. Fetches the heads into the work clone as `analyze`
    /// does. Fails if a head on GitHub has moved since the fixture was
    /// recorded; re-record the fixture first.
    RecordFacts {
        /// The target's TOML file; its [repository] says where to fetch from.
        #[arg(long)]
        target: PathBuf,
        /// A local clone of the target repository.
        #[arg(long)]
        repo: PathBuf,
        /// The revision to compare with, as for `analyze`.
        #[arg(long)]
        rev: String,
        /// The item fixture whose pull requests to record.
        #[arg(long)]
        fixture: PathBuf,
        /// The file to write, e.g. tests/fixtures/huggingface-candle-git.json.
        #[arg(long)]
        out: PathBuf,
    },
    /// Create or update a local SQLite snapshot of a target's open issues and
    /// pull requests.
    ///
    /// The first run fetches every open item. Later runs fetch only items
    /// updated since the last run, including ones that have since closed or
    /// merged. --full fetches every open item again, rechecks tracked items
    /// that are no longer open, and drops items GitHub no longer has; run it
    /// occasionally. Closed issues that GitHub lists as closed by open pull
    /// requests are fetched too, for the report's checks. The token is read
    /// as for record-fixtures.
    Snapshot {
        /// The target's TOML file; its [repository] says where to fetch from.
        #[arg(long)]
        target: PathBuf,
        /// The snapshot file. Defaults to data/<owner>-<name>.sqlite.
        #[arg(long)]
        db: Option<PathBuf>,
        /// Fetch every open item, not just what changed.
        #[arg(long)]
        full: bool,
    },
    /// Write the line and gist of each open item, for the page's zoom.
    ///
    /// Each open issue and pull request gets two short texts written by a
    /// model from its title, labels, description and commit headlines: a
    /// line of at most ten words that stands in for the title, and a gist
    /// of one sentence, the written rungs of the ladder the page zooms
    /// through (docs/semantic-zoom.md). They go
    /// into a JSONL file that is committed beside the history. An item is
    /// asked about only when it has no record, or its text or the prompt
    /// changed. The model is reached through the llm-labeling runner, which
    /// runs `claude -p`.
    Ladders {
        /// The target's TOML file.
        #[arg(long)]
        target: PathBuf,
        /// The snapshot file. Defaults to data/<owner>-<name>.sqlite.
        #[arg(long)]
        db: Option<PathBuf>,
        /// The ladders file. Defaults to ladders/<owner>-<name>.jsonl.
        #[arg(long)]
        ladders: Option<PathBuf>,
        /// The llm-labeling runner. Defaults to $LLM_LABELING_RUNNER, else
        /// `llm-labeling` on the path.
        #[arg(long)]
        runner: Option<PathBuf>,
        /// The model, as `claude -p` names it.
        #[arg(long, default_value = "opus")]
        model: String,
        /// How many questions the runner asks at once.
        #[arg(long, default_value_t = 4)]
        concurrency: usize,
        /// Ask about at most this many items.
        #[arg(long)]
        limit: Option<usize>,
        /// Ask again about items whose record is current.
        #[arg(long)]
        force: bool,
        /// Say what would be asked, and ask nothing.
        #[arg(long)]
        dry_run: bool,
        /// Only compare the file with the snapshot and print the coverage
        /// table.
        #[arg(long)]
        check: bool,
        /// Only these item numbers.
        numbers: Vec<u64>,
    },
    /// Print a summary of each pull request in a snapshot.
    ///
    /// The summary gives each pull request's types, reach and blast radius,
    /// risk tier, lane and place, stacks, overlaps, conflicts and checks,
    /// and ends with totals.
    ///
    /// Each pull request is compared with a revision of a local clone,
    /// normally the target's default branch; an end point the revision lacks
    /// counts as added by the pull request. Run `snapshot` first.
    ///
    /// Pull request heads are fetched from GitHub into a separate work clone
    /// next to the snapshot (data/<owner>-<name>.git), never into the local
    /// clone, and only when the work clone is missing a head the snapshot
    /// records.
    Analyze {
        /// The target's TOML file.
        #[arg(long)]
        target: PathBuf,
        /// A local clone of the target repository.
        #[arg(long)]
        repo: PathBuf,
        /// The revision to compare with: the target's default branch, e.g.
        /// upstream/main. Required, since a clone's checkout is often a
        /// feature branch, which would make additions look like edits.
        #[arg(long)]
        rev: String,
        /// The snapshot file. Defaults to data/<owner>-<name>.sqlite.
        #[arg(long)]
        db: Option<PathBuf>,
        /// Only these pull requests, in any state. Defaults to every open one.
        numbers: Vec<u64>,
    },
    /// Write the analysis of every open pull request as a static HTML page,
    /// CSV and JSON.
    ///
    /// Compares and fetches as `analyze` does. Each lane lists its pull
    /// requests in review order, with the components of every score. The
    /// page works offline, without a server. Text from GitHub is escaped,
    /// so every file is ASCII.
    Report {
        /// The target's TOML file.
        #[arg(long)]
        target: PathBuf,
        /// A local clone of the target repository.
        #[arg(long)]
        repo: PathBuf,
        /// The revision to compare with, as for `analyze`.
        #[arg(long)]
        rev: String,
        /// The snapshot file. Defaults to data/<owner>-<name>.sqlite.
        #[arg(long)]
        db: Option<PathBuf>,
        /// The directory to write index.html, report.csv, unclaimed.csv
        /// and report.json to. Defaults to data/<owner>-<name>-report.
        #[arg(long)]
        out: Option<PathBuf>,
        /// Output of `together --json --branch NAME --build`, one file per
        /// plan. The page shows each plan's build results.
        #[arg(long, num_args = 1..)]
        built: Vec<PathBuf>,
        /// The file of written lines and gists (`ladders`). Defaults to
        /// ladders/<owner>-<name>.jsonl; a missing file means none.
        #[arg(long)]
        ladders: Option<PathBuf>,
    },
    /// List the open pull requests that a branch or pull request relates to.
    ///
    /// These are the pull requests it is stacked on or under, duplicates,
    /// conflicts with, fixes the same issues as, changes the same items as,
    /// or bumps the same dependencies as, each with its evidence, lane and
    /// place.
    ///
    /// A branch is checked as the pull request it would become, so this also
    /// shows where the report would rank it and which checks it fails. Run
    /// it before opening a pull request. With no numbers, it checks the
    /// local clone's HEAD. Builds the report as `report` does, from the same
    /// snapshot.
    Related {
        /// The target's TOML file.
        #[arg(long)]
        target: PathBuf,
        /// A local clone of the target repository; the branch to check must
        /// be one of its branches or commits.
        #[arg(long)]
        repo: PathBuf,
        /// The revision to compare with, as for `analyze`.
        #[arg(long)]
        rev: String,
        /// The snapshot file. Defaults to data/<owner>-<name>.sqlite.
        #[arg(long)]
        db: Option<PathBuf>,
        /// The branch or commit to check. Defaults to HEAD when no numbers
        /// are given.
        #[arg(long)]
        head: Option<String>,
        /// The title the pull request would have. Defaults to the subject
        /// of the branch's first commit.
        #[arg(long)]
        title: Option<String>,
        /// The body it would have, where "Fixes #12" says which issue it
        /// fixes. Defaults to the rest of the branch's commit messages.
        #[arg(long)]
        body: Option<String>,
        /// Check an open pull request's head as if it had not been opened
        /// yet, to see what this command would have reported beforehand. Its
        /// title and body are not used unless --title or --body is given.
        #[arg(long, value_name = "NUMBER")]
        instead_of: Option<u64>,
        /// Print JSON instead of text.
        #[arg(long)]
        json: bool,
        /// Open pull requests to check, too.
        numbers: Vec<u64>,
    },
    /// Choose which open pull requests to merge together, and in what order.
    ///
    /// From a lane's top pull requests, a topic's, or the ones given, it
    /// picks the most valuable set that merges cleanly with git, contains no
    /// duplicate work, and includes everything each member is stacked on.
    /// It then explains why each of the others was left out and lists the
    /// open pull requests that will need a rebase once the set is merged.
    /// With no lane, topic or numbers, it plans each review lane (fast,
    /// standard and careful). Builds the report as `report` does, from the
    /// same snapshot.
    Together {
        /// The target's TOML file.
        #[arg(long)]
        target: PathBuf,
        /// A local clone of the target repository.
        #[arg(long)]
        repo: PathBuf,
        /// The revision to compare with, as for `analyze`.
        #[arg(long)]
        rev: String,
        /// The snapshot file. Defaults to data/<owner>-<name>.sqlite.
        #[arg(long)]
        db: Option<PathBuf>,
        /// Take a lane's top pull requests: fast, standard, careful or
        /// waiting.
        #[arg(long, conflicts_with_all = ["topic", "numbers"])]
        lane: Option<String>,
        /// Take a topic's top pull requests, in review order.
        #[arg(long, conflicts_with = "numbers")]
        topic: Option<String>,
        /// How many of the lane's or topic's top pull requests to consider.
        #[arg(long, default_value_t = together::FIRST, conflicts_with = "numbers")]
        first: usize,
        /// Print JSON instead of text.
        #[arg(long)]
        json: bool,
        /// Create this branch in the clone: the revision with each pull
        /// request in the set merged in by number, after the ones it is
        /// stacked on, one merge commit each. The branch is rebuilt the same
        /// way every time. An existing branch with this name is replaced
        /// only if this tool created it and nobody has moved it since. Needs
        /// a lane, a topic or pull request numbers.
        #[arg(long)]
        branch: Option<String>,
        /// Build the branch: run the target's [fork] steps (its build and
        /// tests) in a worktree of the clone next to the snapshot. A pull
        /// request whose merge breaks a step is dropped, along with anything
        /// stacked on it, and the branch is rebuilt without them. This runs
        /// the pull requests' code; use it only where that is safe.
        #[arg(long, requires = "branch")]
        build: bool,
        /// Run each commit's steps in a fresh Docker container set up by the
        /// target's [fork.sandbox], with no access to this machine beyond
        /// the checkout and nothing left over from earlier commits. Use it
        /// for pull requests whose code isn't trusted.
        #[arg(long, requires = "build")]
        sandbox: bool,
        /// Time limit for the build, in minutes from when the command
        /// starts. When it runs out, the running step is stopped, no further
        /// steps start, and the build reports what it found so far.
        #[arg(long, requires = "build")]
        minutes: Option<u64>,
        /// Open pull requests to consider, instead of a lane's or topic's.
        numbers: Vec<u64>,
    },
    /// Record the day's backlog counts in a history CSV, and its review
    /// order beside it.
    ///
    /// The counts are of open pull requests and issues, each lane and each
    /// check, dated by when the snapshot was last updated (UTC). Builds the
    /// report as `report` does. An existing row for the same day is
    /// replaced, and the file is created if it doesn't exist. The day's
    /// review order, one row per open pull request with the facts its
    /// place comes from, goes to `<history without .csv>/<date>.csv`, so
    /// `history/<slug>.csv` has its orders in `history/<slug>/`.
    Count {
        /// The target's TOML file.
        #[arg(long)]
        target: PathBuf,
        /// A local clone of the target repository.
        #[arg(long)]
        repo: PathBuf,
        /// The revision to compare with, as for `analyze`.
        #[arg(long)]
        rev: String,
        /// The snapshot file. Defaults to data/<owner>-<name>.sqlite.
        #[arg(long)]
        db: Option<PathBuf>,
        /// The history CSV file.
        #[arg(long)]
        history: PathBuf,
    },
    /// Score the kept review orders against what was then merged or
    /// closed.
    ///
    /// Reads every day's order beside the history CSV
    /// (`<history without .csv>/<date>.csv`), looks up what became of
    /// each pull request in the snapshot, and prints where the merged
    /// ones stood each day and how the kept order compares with simple
    /// ones (oldest first, most votes first, smallest first) and with the
    /// score under other exponents. Needs no clone: update the snapshot
    /// first so that the outcomes are current.
    Outcomes {
        /// The target's TOML file.
        #[arg(long)]
        target: PathBuf,
        /// The snapshot file. Defaults to data/<owner>-<name>.sqlite.
        #[arg(long)]
        db: Option<PathBuf>,
        /// The history CSV file; the orders are in the directory beside it.
        #[arg(long)]
        history: PathBuf,
        /// Other exponents to score the kept rows with, as
        /// `votes=2,hours=0.5` (keys: votes, conflicts, replaced, hours,
        /// radius, idle, fixes_first), starting from the target's [rank].
        /// Repeatable.
        #[arg(long = "rank")]
        ranks: Vec<String>,
        /// Only orders from this day on (YYYY-MM-DD).
        #[arg(long)]
        since: Option<String>,
    },
    /// Mirror every open pull request onto a GitHub project board.
    ///
    /// Each pull request's item gets its lane, place, risk tier, votes,
    /// review hours, types, topics, checks, cluster, stack and machines as
    /// fields. Builds the report as `report` does. Creates any fields the
    /// board lacks, adds missing pull requests, writes only fields whose
    /// value changed, and archives items for pull requests that are no
    /// longer open; other items and fields are left alone. Needs a token
    /// with the project scope, read as for record-fixtures; `gh auth
    /// refresh -s project` adds the scope to the GitHub CLI's token.
    SyncProject {
        /// The target's TOML file.
        #[arg(long)]
        target: PathBuf,
        /// A local clone of the target repository.
        #[arg(long)]
        repo: PathBuf,
        /// The revision to compare with, as for `analyze`.
        #[arg(long)]
        rev: String,
        /// The snapshot file. Defaults to data/<owner>-<name>.sqlite.
        #[arg(long)]
        db: Option<PathBuf>,
        /// The board's URL, e.g. https://github.com/users/<login>/projects/<number>.
        /// Defaults to the target's `[board]`.
        #[arg(long)]
        project: Option<BoardRef>,
        /// Read the board and say what would change, without changing it.
        #[arg(long)]
        dry_run: bool,
        /// Stop sending changes after this many minutes; the next sync picks
        /// up where this one stopped. A first sync of a large backlog can
        /// take close to an hour.
        #[arg(long)]
        minutes: Option<u64>,
        /// URL of the report page as served by GitHub Pages. Each item's
        /// Report field then links to its pull request's row. Without it,
        /// that field is not changed.
        #[arg(long, value_parser = project::page_url)]
        page: Option<String>,
        /// Allow archiving most of the board's items. Without this, a sync
        /// that would archive more than half of the open items (and more
        /// than 10) is refused, since that more likely means the report is
        /// broken.
        #[arg(long)]
        allow_archive: bool,
    },
    /// List targets as JSON for the daily workflow's matrix.
    ///
    /// Each entry gives the target's TOML file, slug (`owner-name`),
    /// repository, branch and board, and the lanes whose plans the workflow
    /// builds.
    Targets {
        /// The targets' TOML files.
        #[arg(required = true)]
        targets: Vec<PathBuf>,
    },
    /// Assemble the site from each target's report.
    ///
    /// Copies each target's report from `<reports>/<slug>/` to
    /// `<out>/<slug>/` and writes an index page at `<out>/index.html`. Fails
    /// if any target has no report.
    Site {
        /// Directory holding one folder per target's report, as the
        /// workflow downloads them.
        #[arg(long)]
        reports: PathBuf,
        /// Output directory for the site.
        #[arg(long)]
        out: PathBuf,
        /// The targets' TOML files.
        #[arg(required = true)]
        targets: Vec<PathBuf>,
    },
}

fn main() -> Result<ExitCode> {
    match Cli::parse().command {
        Command::CheckConfig {
            config,
            repo,
            rev,
            list,
        } => check_config(&config, &repo, &rev, list),
        Command::RecordFixtures {
            target,
            out,
            numbers,
        } => record_fixtures(&target, &out, numbers),
        Command::RecordFacts {
            target,
            repo,
            rev,
            fixture,
            out,
        } => record_facts(&target, &repo, &rev, &fixture, &out),
        Command::Snapshot { target, db, full } => snapshot(&target, db, full),
        Command::Analyze {
            target,
            repo,
            rev,
            db,
            numbers,
        } => analyze(&target, &repo, &rev, db, &numbers),
        Command::Report {
            target,
            repo,
            rev,
            db,
            out,
            built,
            ladders,
        } => write_report(&target, &repo, &rev, db, out, &built, ladders),
        Command::Related {
            target,
            repo,
            rev,
            db,
            head,
            title,
            body,
            instead_of,
            json,
            numbers,
        } => {
            let given = head.is_some() || title.is_some() || body.is_some() || instead_of.is_some();
            let proposing = (given || numbers.is_empty()).then_some(ProposedBranch {
                head,
                instead_of,
                proposal: Proposal { title, body },
            });
            related(&target, &repo, &rev, db, &numbers, proposing, json)
        }
        Command::Together {
            target,
            repo,
            rev,
            db,
            lane,
            topic,
            first,
            json,
            branch,
            build,
            sandbox,
            minutes,
            numbers,
        } => {
            let scopes = match (lane, topic) {
                (Some(name), _) => {
                    let Some(lane) = Lane::ALL.into_iter().find(|l| l.name() == name) else {
                        let names: Vec<&str> = Lane::ALL.iter().map(|l| l.name()).collect();
                        bail!("no lane {name}: the lanes are {}", names.join(", "));
                    };
                    vec![Scope::Lane(lane, first)]
                }
                (None, Some(topic)) => vec![Scope::Topic(topic, first)],
                (None, None) if !numbers.is_empty() => vec![Scope::Chosen(numbers)],
                (None, None) => Vec::new(),
            };
            if branch.is_some() && scopes.is_empty() {
                bail!(
                    "--branch needs a lane, a topic or pull request numbers to choose the set from"
                );
            }
            let run = TogetherRun {
                scopes,
                first,
                json,
                branch,
                build,
                sandbox,
                minutes,
            };
            merge_together(&target, &repo, &rev, db, run)
        }
        Command::Ladders {
            target,
            db,
            ladders,
            runner,
            model,
            concurrency,
            limit,
            force,
            dry_run,
            check,
            numbers,
        } => write_ladders(
            &target,
            db,
            ladders,
            runner,
            model,
            concurrency,
            summaries::Options {
                numbers,
                limit,
                force,
                dry_run,
            },
            check,
        ),
        Command::Count {
            target,
            repo,
            rev,
            db,
            history,
        } => count(&target, &repo, &rev, db, &history),
        Command::Outcomes {
            target,
            db,
            history,
            ranks,
            since,
        } => outcomes(&target, db, &history, &ranks, since.as_deref()),
        Command::SyncProject {
            target,
            repo,
            rev,
            db,
            project,
            dry_run,
            minutes,
            page,
            allow_archive,
        } => sync_project(
            &target,
            &repo,
            &rev,
            db,
            match project {
                Some(project) => project,
                None => Config::load(&target)?.board()?.with_context(|| {
                    format!("no --project, and {} has no [board]", target.display())
                })?,
            },
            SyncRun {
                dry_run,
                minutes,
                page,
                allow_archive,
            },
        ),
        Command::Targets { targets } => {
            println!("{}", serde_json::to_string(&site::targets(&targets)?)?);
            Ok(ExitCode::SUCCESS)
        }
        Command::Site {
            reports,
            out,
            targets,
        } => {
            let targets = site::targets(&targets)?;
            site::build(&targets, &reports, &out)?;
            println!(
                "{}: {}",
                out.join("index.html").display(),
                (targets.iter().map(|t| t.slug.as_str()))
                    .collect::<Vec<_>>()
                    .join(", ")
            );
            Ok(ExitCode::SUCCESS)
        }
    }
}

fn default_db(repository: &Repository) -> PathBuf {
    PathBuf::from(format!("data/{}.sqlite", repository.slug()))
}

/// `ladders`: the line and gist of each open item, written by a model
/// through the llm-labeling runner, into the target's ladders file.
#[allow(clippy::too_many_arguments)]
fn write_ladders(
    target: &Path,
    db: Option<PathBuf>,
    ladders: Option<PathBuf>,
    runner: Option<PathBuf>,
    model: String,
    concurrency: usize,
    options: summaries::Options,
    check: bool,
) -> Result<ExitCode> {
    let config = Config::load(target)?;
    let Repository { owner, name, .. } = &config.repository;
    let repo = format!("{owner}/{name}");
    let db = db.unwrap_or_else(|| default_db(&config.repository));
    if !db.exists() {
        bail!("{} does not exist; run `snapshot` first", db.display());
    }
    let store = Store::open(&db)?;
    let items = store.items(&repo)?;
    let path = ladders
        .unwrap_or_else(|| PathBuf::from(format!("ladders/{}.jsonl", config.repository.slug())));
    let mut ladders = summaries::Ladders::load(&path)?;
    if check {
        print!("{}", summaries::table(&items, &ladders));
        return Ok(ExitCode::SUCCESS);
    }
    let work_dir = db.with_extension("ladders").join(summaries::PROMPT_VERSION);
    let found;
    let generator: &dyn summaries::Generator = if options.dry_run {
        &summaries::Dry
    } else {
        found = summaries::Runner::find(runner, model, concurrency, work_dir, options.force)?;
        &found
    };
    let outcome = summaries::run(
        &items,
        config.repository.about.as_deref(),
        generator,
        &mut ladders,
        &options,
        &mut std::io::stdout(),
    )?;
    if outcome.written > 0 {
        ladders.save(&path)?;
        println!("{}: {} records", path.display(), ladders.records.len());
    }
    print!("{}", summaries::table(&items, &ladders));
    Ok(if outcome.failed.is_empty() {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    })
}

/// Builds the report that `analyze` prints and `report` writes. With
/// `proposing`, the branch it names is added as the pull request it would
/// open.
fn build_report(
    target: &Path,
    repo_path: &Path,
    rev: &str,
    db: Option<PathBuf>,
    numbers: &[u64],
    proposing: Option<&ProposedBranch>,
    ladders: Option<&Path>,
) -> Result<BuiltReport> {
    let config = Config::load(target)?;
    // Only the page needs the written rungs; the other commands pass None
    // and read no file.
    let ladders = match ladders {
        Some(path) => summaries::Ladders::load(path)?,
        None => summaries::Ladders::default(),
    };
    let Repository { owner, name, .. } = &config.repository;
    let repo = format!("{owner}/{name}");
    let db = db.unwrap_or_else(|| default_db(&config.repository));
    if !db.exists() {
        bail!("{} does not exist; run `snapshot` first", db.display());
    }
    let mut store = Store::open(&db)?;
    let commit = repo::resolve_commit(repo_path, rev)?;
    let classifier = Classifier::new(&config, repo::tree_at(repo_path, &commit)?)?;
    let scorer = Scorer::new(&config)?;
    let topics = Topics::new(&config, &classifier)?;
    let claims = claims::Reader::new(config.claims.as_ref())?;
    let mut items = store.items(&repo)?;
    for number in numbers {
        if !items
            .iter()
            .any(|item| item.kind == ItemKind::Change && item.number == *number)
        {
            eprintln!(
                "warning: #{number} is not a pull request in {}",
                db.display()
            );
        }
    }

    // Facts are gathered for every open pull request, not only the ones
    // reported, because edges are found among all of them.
    let work = WorkClone::open(&db.with_extension("git"), repo_path)?;
    if work.commit_of(&commit)?.is_none() {
        bail!(
            "{rev} ({commit}) is not reachable from any ref of {}",
            repo_path.display()
        );
    }
    let url = format!("https://github.com/{repo}");
    // Changes that have closed since the last run no longer need their
    // cached merges or fetched heads, which are dropped below. `keep` is
    // taken before the proposal is added, so it still includes an open
    // pull request that the proposal is checked in place of.
    let keep: HashSet<u64> = (report::related(&items, numbers).iter())
        .map(|item| item.number)
        .collect();
    let (asked, branch) = match proposing {
        Some(proposing) => {
            let base = Base {
                repo: &repo,
                rev,
                commit: &commit,
                url: &url,
            };
            let (number, branch) = proposed::propose(
                &work,
                repo_path,
                &base,
                &mut items,
                proposing,
                Timestamp::now(),
            )?;
            (Some(number), branch)
        }
        None => (None, None),
    };
    let related = report::related(&items, numbers);
    let gathered = local::gather(
        &work,
        &mut store,
        &repo,
        &url,
        &commit,
        &config.repository.branch,
        &related,
        |n| {
            eprintln!(
                "fetching the heads of {} into {}",
                counted(n, "pull request"),
                work.path().display()
            )
        },
    )?;
    store.forget_merges(&repo, &keep)?;
    let dropped = work.forget(&keep, &commit)?;
    let done = gathered.work;
    eprintln!(
        "read facts for {} from git and carried over facts for {}; of {} with a file but no \
         commits in common, {} changed lines that don't touch; made {} of single pull requests \
         and {} of pairs, taking the rest from the cache; dropped {}",
        counted(done.read, "pull request"),
        done.carried,
        counted(done.merged.share_a_file, "pair"),
        done.merged.lines_apart,
        counted(done.merged.changes, "merge"),
        done.merged.pairs,
        counted(dropped, "closed head")
    );
    // The review order doesn't depend on the map of repeated code, so a
    // failure to read it is a warning, not an error.
    let repeats = repeats::read(
        &work,
        &commit,
        &classifier,
        &scorer,
        &config.repeats,
        &gathered.facts,
    )
    .unwrap_or_else(|error| repeats::Repeats::failed(format!("{error:#}")));
    // Reach by file works without the code graph, so a failure to build
    // the graph is a warning too.
    let graph = codegraph::read(&work, &commit, &classifier, &gathered.facts)
        .unwrap_or_else(|error| codegraph::CodeGraph::failed(format!("{error:#}")));
    let mut report = Report::build(&Inputs {
        repo: &repo,
        rev,
        commit: &commit,
        synced_at: store.synced_at(&repo)?,
        classifier: &classifier,
        scorer: &scorer,
        topics: &topics,
        unbatched: &config.lanes.unbatched,
        waiting: &config.lanes.waiting,
        stacks: &config.stacks,
        rank: &config.rank,
        claims: &claims,
        items: &items,
        numbers,
        gathered: &gathered,
        repeats: &repeats,
        graph: &graph,
        ladders: &ladders,
    });
    report.about = config.repository.about.clone();
    report.apply_plans(&config.plans, &items);
    for warning in &report.warnings {
        eprintln!("warning: {warning}");
    }
    let heads = gathered
        .facts
        .iter()
        .map(|f| (f.number, f.head.clone()))
        .collect();
    Ok(BuiltReport {
        report,
        items,
        classifier,
        asked,
        branch,
        work,
        heads,
    })
}

/// A report, and the inputs it was built from that its views and the
/// commands need.
struct BuiltReport {
    report: Report,
    items: Vec<Item>,
    classifier: Classifier,
    /// The change the proposed branch is checked as: #0, or the open pull
    /// request whose head the branch is.
    asked: Option<u64>,
    /// The branch, when it is checked as #0.
    branch: Option<relations::Branch>,
    /// The work clone the heads were fetched into.
    work: WorkClone,
    /// Each open pull request's head, as fetched.
    heads: HashMap<u64, String>,
}

/// The options of a `together` run: the sets to plan (none means each
/// review lane's first `first` pull requests), whether to print JSON, and
/// the branch to make from the one set planned.
struct TogetherRun {
    scopes: Vec<Scope>,
    first: usize,
    json: bool,
    branch: Option<String>,
    /// Whether to build the branch with the target's [fork] steps.
    build: bool,
    /// Whether the steps run in the target's [fork.sandbox].
    sandbox: bool,
    /// The time limit for the build, in minutes.
    minutes: Option<u64>,
}

fn merge_together(
    target: &Path,
    repo_path: &Path,
    rev: &str,
    db: Option<PathBuf>,
    run: TogetherRun,
) -> Result<ExitCode> {
    let TogetherRun {
        scopes,
        first,
        json,
        branch,
        build,
        sandbox,
        minutes,
    } = run;
    let until =
        minutes.and_then(|m| Instant::now().checked_add(Duration::from_secs(m.saturating_mul(60))));
    // Report a branch that can't be made, or a build that can't run,
    // before the slow work of building the report. The build runs in a
    // checkout beside the snapshot.
    if let Some(name) = &branch {
        repo::branch_to_make(repo_path, name)?;
    }
    let (steps, keep, contained, checks) = match build {
        true => {
            let config = Config::load(target)?;
            if config.fork.steps.is_empty() {
                bail!(
                    "{} has no [fork] steps to build the branch with",
                    target.display()
                );
            }
            let contained = match (sandbox, config.fork.sandbox.clone()) {
                (true, None) => bail!(
                    "{} has no [fork.sandbox] to run the steps in",
                    target.display()
                ),
                (true, contained) => contained,
                (false, _) => None,
            };
            let db = (db.clone()).unwrap_or_else(|| default_db(&config.repository));
            let fork = config.fork;
            (
                fork.steps,
                fork.keep,
                contained,
                db.with_extension("checks"),
            )
        }
        false => (Vec::new(), None, None, PathBuf::new()),
    };
    let built = build_report(target, repo_path, rev, db, &[], None, None)?;
    let report = &built.report;
    // With no scope given, plan each review lane that has pull requests.
    let scopes = match scopes.is_empty() {
        true => together::lanes(report, first),
        false => scopes,
    };
    for scope in &scopes {
        match scope {
            Scope::Chosen(numbers) => {
                for &number in numbers {
                    if report.change(number).is_none() {
                        bail!("#{number} is not an open pull request in the snapshot");
                    }
                }
            }
            Scope::Topic(topic, _) => {
                let names = together::topics_with_changes(report);
                if !names.contains(&topic.as_str()) {
                    bail!(
                        "no open pull request has topic {topic}; the topics are {}",
                        names.join(", ")
                    );
                }
            }
            _ => {}
        }
    }
    let relations = Relations::new(report);
    let merges = built.work.merges()?;
    let mut plans = Vec::new();
    for scope in &scopes {
        let mut plan = together::plan(report, &relations, scope);
        plan.merge_with(report, &relations, &merges, &report.commit, &built.heads)?;
        plans.push(plan);
    }
    // With a branch, the JSON is printed once the branch is made, so that
    // it can describe the branch too.
    match (json, &branch) {
        (true, None) => println!("{}", to_ascii_json(&plans)?),
        (true, Some(_)) => {}
        (false, _) => print!("{}", report::together_text(&plans, report)),
    }
    if let Some(name) = branch {
        // `--branch` needs exactly one scope, so the branch is made from
        // its plan.
        let plan = &plans[0];
        if !plan.merged {
            bail!("the set could not be merged with git, so branch {name} was not created");
        }
        if plan.merge.is_empty() {
            bail!("no pull request in the set merges cleanly, so branch {name} was not created");
        }
        let order = together::branch_order(report, &plan.merge);
        let make = |set: &[u64]| {
            let merges: Vec<(String, String)> = (set.iter())
                .map(|&n| (built.heads[&n].clone(), report::merge_message(report, n)))
                .collect();
            (built.work).make_branch(repo_path, &name, &report.commit, &merges)
        };
        let mut summary = String::new();
        let (merged, tip, branch) = match build {
            true => {
                let mut checkout = fork::Checkout::open(repo_path, &checks)?;
                checkout.until(until);
                if let Some(keep) = &keep {
                    checkout.start(keep)?;
                }
                if let Some(contained) = &contained {
                    eprintln!(
                        "Preparing image {} and building the base revision in it.",
                        contained.image
                    );
                    checkout.sandbox(contained, &report.commit, &steps)?;
                }
                eprintln!(
                    "Building the branch {name} in {}{}, with {}.",
                    checkout.dir().display(),
                    match &contained {
                        Some(contained) => format!(", in {} containers", contained.image),
                        None => String::new(),
                    },
                    steps
                        .iter()
                        .map(|s| s.name.as_str())
                        .collect::<Vec<_>>()
                        .join(", ")
                );
                let bases: HashMap<u64, Vec<u64>> = (report.stacks.iter())
                    .map(|s| (s.number, s.bases.clone()))
                    .collect();
                let run = |commit: &str| checkout.run(commit, &steps);
                let branch = fork::build(order, &bases, &report.commit, make, run)?;
                summary.push_str(&report::built_text(&branch, report));
                (branch.merged.clone(), branch.tip.clone(), Some(branch))
            }
            false => match make(&order)? {
                fork::BranchOutcome::Commits(commits) => {
                    let tip = commits.last().unwrap_or(&report.commit).clone();
                    (order, tip, None)
                }
                fork::BranchOutcome::Conflicts(place) => bail!(
                    "#{} conflicts with the pull requests merged before it in the branch's \
                     order, so branch {name} was not created",
                    order[place]
                ),
            },
        };
        summary.push_str(&format!(
            "Branch {name} at {}: {} pull request{} merged onto {rev} ({}).",
            &tip[..12],
            merged.len(),
            if merged.len() == 1 { "" } else { "s" },
            &report.commit[..12]
        ));
        // The summary goes to stdout after the text, or to stderr with
        // --json, so that stdout holds only the JSON.
        match json {
            true => {
                eprintln!("{summary}");
                let output = fork::Together {
                    plans: &plans,
                    branch: Some(fork::BranchJson {
                        name: &name,
                        revision: &report.commit,
                        tip: &tip,
                        merged: &merged,
                        built: branch.as_ref(),
                    }),
                };
                println!("{}", to_ascii_json(&output)?);
            }
            false => println!("\n{summary}"),
        }
    }
    Ok(ExitCode::SUCCESS)
}

fn related(
    target: &Path,
    repo_path: &Path,
    rev: &str,
    db: Option<PathBuf>,
    numbers: &[u64],
    proposing: Option<ProposedBranch>,
    json: bool,
) -> Result<ExitCode> {
    let built = build_report(target, repo_path, rev, db, &[], proposing.as_ref(), None)?;
    let report = &built.report;
    let mut asked: Vec<u64> = built.asked.into_iter().collect();
    for &number in numbers {
        if report.change(number).is_none() {
            bail!("#{number} is not an open pull request in the snapshot");
        }
        if !asked.contains(&number) {
            asked.push(number);
        }
    }
    let relations = Relations::new(report);
    let related = Related::new(report, &relations, &asked, built.branch.as_ref());
    match json {
        true => println!("{}", to_ascii_json(&related)?),
        false => print!("{}", report::related_text(&related, report)),
    }
    Ok(ExitCode::SUCCESS)
}

fn analyze(
    target: &Path,
    repo_path: &Path,
    rev: &str,
    db: Option<PathBuf>,
    numbers: &[u64],
) -> Result<ExitCode> {
    let report = build_report(target, repo_path, rev, db, numbers, None, None)?.report;
    print!("{}", report::text(&report));
    Ok(ExitCode::SUCCESS)
}

fn write_report(
    target: &Path,
    repo_path: &Path,
    rev: &str,
    db: Option<PathBuf>,
    out: Option<PathBuf>,
    built: &[PathBuf],
    ladders: Option<PathBuf>,
) -> Result<ExitCode> {
    // Read the build results first, so that a bad --built file fails
    // before the slow work of building the report.
    let picked = (built.iter())
        .map(|path| fork::BuiltPlan::read(path))
        .collect::<Result<Vec<_>>>()?;
    let ladders = match ladders {
        Some(path) => path,
        None => PathBuf::from(format!(
            "ladders/{}.jsonl",
            Config::load(target)?.repository.slug()
        )),
    };
    if !ladders.exists() {
        eprintln!(
            "warning: {} does not exist; the page shows titles, not written lines (see `ladders`)",
            ladders.display()
        );
    }
    let BuiltReport {
        mut report,
        items,
        classifier,
        work,
        heads,
        ..
    } = build_report(target, repo_path, rev, db, &[], None, Some(&ladders))?;
    let warned = report.warnings.len();
    together::put_in(&mut report, &work, &heads);
    together::put_built(&mut report, picked);
    for warning in &report.warnings[warned..] {
        eprintln!("warning: {warning}");
    }
    let views = Views::build(&report, &items, &classifier);
    let out = out.unwrap_or_else(|| {
        let (owner, name) = report.repository.split_once('/').unwrap_or(("", ""));
        PathBuf::from(format!("data/{owner}-{name}-report"))
    });
    std::fs::create_dir_all(&out).with_context(|| format!("creating {}", out.display()))?;
    let files = [
        ("index.html", report::html(&report, &views)?),
        ("report.csv", report::csv(&report)),
        ("unclaimed.csv", report::unclaimed_csv(&report)),
        ("report.json", report.json()?),
    ];
    for (name, text) in &files {
        let path = out.join(name);
        std::fs::write(&path, text).with_context(|| format!("writing {}", path.display()))?;
    }
    let lanes: Vec<String> = report
        .lanes_shown()
        .iter()
        .map(|lane| {
            let count = report.lanes.get(lane).map_or(0, Vec::len);
            format!("{} {count}", lane.name())
        })
        .collect();
    println!(
        "{}: {} ({}), compared with {rev} ({})",
        out.join("index.html").display(),
        counted(report.changes.len(), "pull request"),
        lanes.join(", "),
        report.short_commit()
    );
    let sizes: Vec<String> = files
        .iter()
        .map(|(name, text)| format!("{name} {} KB", text.len().div_ceil(1024)))
        .collect();
    println!("wrote {}", sizes.join(", "));
    Ok(ExitCode::SUCCESS)
}

fn count(
    target: &Path,
    repo_path: &Path,
    rev: &str,
    db: Option<PathBuf>,
    path: &Path,
) -> Result<ExitCode> {
    let BuiltReport { report, .. } = build_report(target, repo_path, rev, db, &[], None, None)?;
    let row = history::counts(&report)?;
    let old = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(e).with_context(|| format!("reading {}", path.display())),
    };
    let new = history::merge(&old, &row).with_context(|| format!("in {}", path.display()))?;
    let order_path = history::order_path(path, &row)?;
    let order = history::order(&report)?;
    if let Some(dir) = path.parent().filter(|dir| !dir.as_os_str().is_empty()) {
        std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    }
    std::fs::write(path, new).with_context(|| format!("writing {}", path.display()))?;
    println!("{}: {}", path.display(), history::describe(&row));
    if let Some(dir) = order_path.parent() {
        std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    }
    std::fs::write(&order_path, &order)
        .with_context(|| format!("writing {}", order_path.display()))?;
    println!(
        "{}: the order of {} ({} KB)",
        order_path.display(),
        counted(report.changes.len(), "pull request"),
        order.len().div_ceil(1024)
    );
    Ok(ExitCode::SUCCESS)
}

fn outcomes(
    target: &Path,
    db: Option<PathBuf>,
    history: &Path,
    ranks: &[String],
    since: Option<&str>,
) -> Result<ExitCode> {
    let config = Config::load(target)?;
    let Repository { owner, name, .. } = &config.repository;
    let repo = format!("{owner}/{name}");
    let db = db.unwrap_or_else(|| default_db(&config.repository));
    if !db.exists() {
        bail!("{} does not exist; run `snapshot` first", db.display());
    }
    let store = Store::open(&db)?;
    let Some(as_of) = store.synced_at(&repo)? else {
        bail!("the snapshot has never been updated; run `snapshot` first");
    };
    let known = store.outcomes(&repo)?;
    let ranks: Vec<(String, Rank)> = ranks
        .iter()
        .map(|spec| Ok((spec.clone(), outcomes::rank_with(config.rank, spec)?)))
        .collect::<Result<_>>()?;

    let dir = history::orders_dir(history)?;
    let mut dates: Vec<String> = Vec::new();
    let entries = std::fs::read_dir(&dir).with_context(|| format!("reading {}", dir.display()))?;
    for entry in entries {
        let path = entry?.path();
        if path.extension().is_some_and(|ext| ext == "csv")
            && let Some(stem) = path.file_stem().and_then(|s| s.to_str())
            && since.is_none_or(|since| stem >= since)
        {
            dates.push(stem.to_string());
        }
    }
    if dates.is_empty() {
        bail!("no orders in {}", dir.display());
    }
    dates.sort();
    let mut days = Vec::with_capacity(dates.len());
    for date in &dates {
        let path = dir.join(format!("{date}.csv"));
        let text = std::fs::read_to_string(&path)
            .with_context(|| format!("reading {}", path.display()))?;
        let rows = outcomes::rows(&text).with_context(|| format!("in {}", path.display()))?;
        days.push(outcomes::Day::new(date, rows, &known, &ranks));
    }
    print!("{}", outcomes::render(&repo, as_of, &days, &known));
    Ok(ExitCode::SUCCESS)
}

fn record_facts(
    target: &Path,
    repo_path: &Path,
    rev: &str,
    fixture_path: &Path,
    out: &Path,
) -> Result<ExitCode> {
    let config = Config::load(target)?;
    let repo = format!("{}/{}", config.repository.owner, config.repository.name);
    let fixture = Fixture::load(fixture_path)?;
    if fixture.repository != repo {
        bail!(
            "{} holds items from {}, not {repo}",
            fixture_path.display(),
            fixture.repository
        );
    }
    let commit = repo::resolve_commit(repo_path, rev)?;
    let work = WorkClone::open(
        &default_db(&config.repository).with_extension("git"),
        repo_path,
    )?;
    let changes: Vec<&Item> = fixture
        .items
        .iter()
        .filter(|item| item.kind == ItemKind::Change)
        .collect();
    // An empty in-memory cache, so that every fact is read from git now
    // rather than taken from the snapshot's cache.
    let mut cache = Store::in_memory()?;
    let gathered = local::gather(
        &work,
        &mut cache,
        &repo,
        &format!("https://github.com/{repo}"),
        &commit,
        &config.repository.branch,
        &changes,
        |n| {
            eprintln!(
                "fetching the heads of {} into {}",
                counted(n, "pull request"),
                work.path().display()
            )
        },
    )?;
    let warnings = report::warnings(&gathered, rev);
    if !warnings.is_empty() {
        bail!(
            "the fixture's heads can't all be recorded; re-record {} first if they moved:\n  {}",
            fixture_path.display(),
            warnings.join("\n  ")
        );
    }
    let classifier = Classifier::new(&config, repo::tree_at(repo_path, &commit)?)?;
    let scorer = Scorer::new(&config)?;
    let repeats = repeats::read(
        &work,
        &commit,
        &classifier,
        &scorer,
        &config.repeats,
        &gathered.facts,
    )?;
    let graph = codegraph::read(&work, &commit, &classifier, &gathered.facts)?;
    let recorded = GitFixture {
        repository: repo,
        rev: commit,
        facts: gathered.facts,
        merges_into: gathered.merges_into,
        conflicts: gathered.conflicts,
        landings: gathered.landings,
        repeats,
        graph,
    };
    recorded.save(out)?;
    println!(
        "{}: facts for {}, compared with {rev} ({}); {} conflict with it, \
         and {} pairs with each other; {} families of repeated code; {} items in the code graph",
        out.display(),
        counted(recorded.facts.len(), "pull request"),
        &recorded.rev[..12],
        recorded.conflicts.with_rev.len(),
        recorded.conflicts.pairs.len(),
        recorded.repeats.families().count(),
        recorded.graph.items
    );
    Ok(ExitCode::SUCCESS)
}

fn snapshot(target: &Path, db: Option<PathBuf>, full: bool) -> Result<ExitCode> {
    let config = Config::load(target)?;
    let Repository { owner, name, .. } = &config.repository;
    let repo = format!("{owner}/{name}");
    let db = db.unwrap_or_else(|| default_db(&config.repository));
    let mut store = Store::open(&db)?;
    let github = GitHub::new(Http::new(github::token()?), owner, name);
    let synced = snapshot::sync(&github, &mut store, &repo, full)?;

    println!("{}: {repo}", db.display());
    for kind in &synced {
        let noun = match kind.kind {
            ItemKind::Change => "pull requests",
            ItemKind::Issue => "issues",
        };
        let scope = match kind.since {
            None => "every open item".to_string(),
            Some(since) => format!("updated since {since}"),
        };
        println!(
            "  {noun} ({scope}): fetched {}; {} new, {} updated, {} closed or merged, \
             {} removed, {} skipped; {} open",
            kind.fetched,
            kind.added,
            kind.updated,
            kind.closed,
            kind.removed,
            kind.skipped,
            kind.open
        );
        if kind.closed_fixed > 0 {
            println!(
                "  and {} closed {noun} that open pull requests would close",
                kind.closed_fixed
            );
        }
        if let Some(total) = kind.open_per_source
            && total != kind.open
        {
            eprintln!(
                "warning: GitHub reports {total} open {noun}, but the snapshot has {}",
                kind.open
            );
        }
    }
    print_usage(&github);
    Ok(ExitCode::SUCCESS)
}

/// The options of a `sync-project` run.
struct SyncRun {
    dry_run: bool,
    minutes: Option<u64>,
    page: Option<String>,
    allow_archive: bool,
}

fn sync_project(
    target: &Path,
    repo_path: &Path,
    rev: &str,
    db: Option<PathBuf>,
    board: BoardRef,
    run: SyncRun,
) -> Result<ExitCode> {
    let report = build_report(target, repo_path, rev, db, &[], None, None)?.report;
    let wanted = project::wanted(&report, run.page.as_deref());
    let url = format!(
        "https://github.com/{}/{}/projects/{}",
        if board.organization { "orgs" } else { "users" },
        board.login,
        board.number
    );
    let mut sync = Sync::new(Http::new(github::token()?), board, &report.repository);
    if let Some(minutes) = run.minutes {
        sync = sync.with_budget(Duration::from_secs(minutes * 60));
    }
    let mut read = sync.read()?;
    let managed = read.items.iter().filter(|i| i.number.is_some()).count();
    println!(
        "{url} ({:?}): {}, {managed} of them {} pull requests; {} open in the report",
        read.title,
        counted(read.items.len(), "item"),
        report.repository,
        wanted.len()
    );
    let plan = project::plan(&read, &wanted)?;
    if !run.allow_archive {
        plan.check_archive(&read)?;
    }
    if run.dry_run {
        println!("would {}", plan.describe());
    } else if !plan.is_empty() {
        println!("{}", plan.describe());
        let applied = sync.apply(&mut read, &plan)?;
        println!(
            "created {}, added {}, brought back {}, wrote {}, archived {}",
            counted(applied.created, "field"),
            applied.added,
            applied.unarchived,
            counted(applied.written, "field"),
            applied.archived
        );
        if applied.missing > 0 {
            eprintln!(
                "warning: GitHub no longer has {} of the pull requests to add",
                applied.missing
            );
        }
        if applied.stopped {
            println!(
                "stopped after {}; the next sync will continue from here",
                counted(run.minutes.unwrap_or_default() as usize, "minute")
            );
        }
    } else {
        println!("nothing to change");
    }
    let (cost, remaining, requests) = sync.usage();
    let remaining = remaining.map_or_else(|| "unknown".to_string(), |n| n.to_string());
    println!(
        "GitHub GraphQL: {}; reads cost {cost} points, {remaining} left this hour",
        counted(requests, "request")
    );
    Ok(ExitCode::SUCCESS)
}

fn print_usage<T: github::Transport>(github: &GitHub<T>) {
    let usage = github.usage();
    let remaining = usage
        .remaining
        .map_or_else(|| "unknown".to_string(), |n| n.to_string());
    println!(
        "GitHub GraphQL cost: {} points, {remaining} left this hour",
        usage.cost
    );
}

fn record_fixtures(target: &Path, out: &Path, numbers: Vec<u64>) -> Result<ExitCode> {
    let config = Config::load(target)?;
    let Repository { owner, name, .. } = &config.repository;
    let numbers = Fixture::numbers_to_record(out, &format!("{owner}/{name}"), numbers)?;

    let github = GitHub::new(Http::new(github::token()?), owner, name);
    let items = github.items(&numbers)?;
    for item in &items {
        if let Some(change) = &item.change
            && change.is_truncated()
        {
            eprintln!(
                "warning: #{} lists {} of {} files and {} of {} commits; GitHub caps these lists",
                item.number,
                change.files.len(),
                change.file_count,
                change.commits.len(),
                change.commit_count
            );
        }
    }
    let changes = items.iter().filter(|i| i.kind == ItemKind::Change).count();
    let issues = items.len() - changes;
    let fixture = Fixture {
        repository: format!("{owner}/{name}"),
        recorded_at: Timestamp::now(),
        items,
    };
    fixture.save(out)?;

    println!(
        "{}: {} and {} from {owner}/{name}",
        out.display(),
        counted(changes, "pull request"),
        counted(issues, "issue")
    );
    print_usage(&github);
    Ok(ExitCode::SUCCESS)
}

fn check_config(config_path: &Path, repo_path: &Path, rev: &str, list: bool) -> Result<ExitCode> {
    let config = Config::load(config_path)?;
    let commit = repo::resolve_commit(repo_path, rev)?;
    let tree = repo::tree_at(repo_path, &commit)?;
    let target = format!(
        "{}/{} at {rev} ({}, {} files)",
        config.repository.owner,
        config.repository.name,
        &commit[..12],
        tree.file_count()
    );

    let endpoints = match config.check(&tree) {
        Ok(endpoints) => endpoints,
        Err(problems) => {
            eprintln!(
                "{}: {} against {target}",
                config_path.display(),
                counted(problems.len(), "problem")
            );
            for problem in &problems {
                eprintln!("  {problem}");
            }
            return Ok(ExitCode::FAILURE);
        }
    };

    println!("{}: ok against {target}", config_path.display());
    println!("end points:");
    let width = endpoints.keys().map(String::len).max().unwrap_or(0);
    for (kind, paths) in &endpoints {
        println!("  {kind:<width$}  {}", paths.len());
        if list {
            for path in paths {
                println!("    {path}");
            }
        }
    }
    let types: Vec<_> = config.types.keys().map(String::as_str).collect();
    println!("types: {}", types.join(", "));
    let names: Vec<_> = config.topics.keys().map(String::as_str).collect();
    let topics = topics::order(&names);
    if topics.is_empty() {
        println!("topics: one per type");
    } else {
        println!("topics: {}", topics.join(", "));
    }
    if let Some(fixes) = &config.fixes {
        let ruled: Vec<&str> = fixes
            .severity
            .keys()
            .map(|severity| severity.key())
            .collect();
        let first = match config.rank.fixes_first {
            Some(least) => format!("; {} come first in their lane", least.and_worse()),
            None => String::new(),
        };
        println!(
            "fixes: rules for {}, otherwise {}{first}",
            if ruled.is_empty() {
                "no severity".to_string()
            } else {
                ruled.join(", ")
            },
            fixes.default.key()
        );
    }
    if let Some(claims) = &config.claims {
        println!(
            "claims: {}",
            counted(claims.hardware.len(), "hardware name")
        );
    }
    Ok(ExitCode::SUCCESS)
}

/// `1 pull request`, `3 pull requests`.
fn counted(n: usize, noun: &str) -> String {
    format!("{n} {noun}{}", if n == 1 { "" } else { "s" })
}
