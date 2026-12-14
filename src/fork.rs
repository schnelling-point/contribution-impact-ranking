//! A target's fork: a branch made from a plan (see `together --branch`),
//! built and tested. The target's `[fork]` steps run in a checkout of the
//! branch, a worktree of the clone that is kept between runs so each build
//! can reuse what the last one built. When the branch fails a step that its
//! revision passes, the first merge that fails it is found by bisection, as
//! `git bisect` finds a commit. That merge's pull request is left out,
//! along with the pull requests stacked on it, and the branch is made and
//! built again without them.
//!
//! The steps run the pull requests' code, including their build scripts
//! and tests. So a set of pull requests should be built only where running
//! that code is safe, or in a sandbox, where each commit's steps run in a
//! container of an image the target names (see [`Checkout::sandbox`]).

use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::fs::{File, OpenOptions};
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use regex::Regex;
use serde::{Deserialize, Serialize};

use crate::config::{Sandbox, Step};
use crate::repo::{MADE_BY, git};

/// How many lines of a failed step's output are kept: the last ones, or
/// those from the line its `quote_from` pattern matches.
pub const LINES: usize = 40;

/// How many bytes of each line of a failed step's output are kept; longer
/// lines are cut.
pub const WIDE: usize = 500;

/// The most bytes kept of what a step prints in a container: the first
/// half of them and the last half.
pub const PRINTED: u64 = 64 << 20;

/// The result of running the steps on a commit: each step that ran, in
/// order, up to and including the first that failed.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Run {
    pub steps: Vec<StepRun>,
}

/// The result of one step on a commit.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StepRun {
    pub name: String,
    pub passed: bool,
    pub seconds: u64,
    /// If it failed, up to [`LINES`] lines of what it printed: the last
    /// ones, or those from the line its `quote_from` pattern matches.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub output: String,
}

impl Run {
    /// The step that failed, if any.
    pub fn failed(&self) -> Option<&StepRun> {
        self.steps.iter().find(|step| !step.passed)
    }

    /// The index of the step that failed, if any.
    pub fn failed_at(&self) -> Option<usize> {
        self.steps.iter().position(|step| !step.passed)
    }
}

/// The result of building a branch made from a plan.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BuildResult {
    /// The pull requests merged, in order.
    pub merged: Vec<u64>,
    /// The branch's last commit.
    pub tip: String,
    /// The run of the branch's last commit.
    pub run: Run,
    /// The pull requests left out, in the order they were left out.
    pub left_out: Vec<LeftOutByBuild>,
    /// The revision's run, if the revision fails the step the branch fails
    /// or an earlier one, on a second run as well as the first. Then no
    /// merge can be blamed for the branch's failure, and none is left out
    /// for it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revision: Option<Run>,
    /// Whether the build ran out of time before it finished. The pull
    /// requests left out so far were found before then. The branch as it
    /// stands fails the step its last commit's run shows, or wasn't run at
    /// all if that run has no steps.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub stopped: bool,
}

/// The error a commit's run returns once the build's time is up (see
/// [`Checkout::until`]). It makes [`build`] stop and return what it has
/// found so far.
#[derive(Debug)]
pub struct OutOfTime;

impl std::fmt::Display for OutOfTime {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the build is out of the time it was given")
    }
}

impl std::error::Error for OutOfTime {}

/// What `together --json` prints when it makes a branch: the plans and the
/// branch.
#[derive(Serialize)]
pub struct Together<'a> {
    pub plans: &'a [crate::together::Plan],
    pub branch: Option<BranchJson<'a>>,
}

/// A branch made from a plan's set, as `together --json` prints it.
#[derive(Serialize)]
pub struct BranchJson<'a> {
    pub name: &'a str,
    pub revision: &'a str,
    pub tip: &'a str,
    /// The pull requests it merges, in order; after a build, without those
    /// the build left out.
    pub merged: &'a [u64],
    /// The build's result, with `--build`.
    pub built: Option<&'a BuildResult>,
}

/// A plan's set as built by `together --json --branch NAME --build`: the
/// plan's scope (such as `fast lane`), the branch made from it, the
/// revision it was made on, and the build's result. The report's page shows
/// it with the plan of the same scope.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BuiltPlan {
    pub scope: String,
    pub branch: String,
    pub revision: String,
    pub tip: String,
    pub merged: Vec<u64>,
    pub built: BuildResult,
}

impl BuiltPlan {
    /// Reads the JSON that `together` printed, saved at `path`, for a
    /// branch it made and built.
    pub fn read(path: &Path) -> Result<BuiltPlan> {
        #[derive(Deserialize)]
        struct TogetherJson {
            plans: Vec<Scoped>,
            branch: Option<Branch>,
        }
        #[derive(Deserialize)]
        struct Scoped {
            scope: String,
        }
        #[derive(Deserialize)]
        struct Branch {
            name: String,
            revision: String,
            tip: String,
            merged: Vec<u64>,
            built: Option<BuildResult>,
        }
        let text =
            std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
        let json: TogetherJson = serde_json::from_str(&text).with_context(|| {
            format!("{} is not the output of `together --json`", path.display())
        })?;
        let (Some(plan), Some(branch)) = (json.plans.into_iter().next(), json.branch) else {
            bail!(
                "{} has no branch made from a plan; pass the output of `together --json \
                 --branch NAME --build`",
                path.display()
            );
        };
        let Some(built) = branch.built else {
            bail!(
                "{}: the branch {} wasn't built",
                path.display(),
                branch.name
            );
        };
        Ok(BuiltPlan {
            scope: plan.scope,
            branch: branch.name,
            revision: branch.revision,
            tip: branch.tip,
            merged: branch.merged,
            built,
        })
    }
}

/// A pull request that building the branch left out.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LeftOutByBuild {
    pub number: u64,
    pub why: BuildBreak,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum BuildBreak {
    /// Merged after the pull requests before it, it fails `step`, which
    /// they pass. It failed on a second run as well as the first.
    Fails { step: StepRun },
    /// Its merge conflicts with the pull requests before it. This can
    /// happen once others are left out, or because the branch merges in a
    /// different order from the plan's.
    Conflicts,
    /// It is stacked, directly or indirectly, on `on`, which was left out
    /// for failing a step or for a conflict.
    StackedOn { on: u64 },
}

/// The result of making a branch from a set: its commits, one merge per
/// pull request, in order; or the index in the set of the first merge that
/// conflicts with those before it.
#[derive(Debug, Clone, PartialEq)]
pub enum BranchOutcome {
    Commits(Vec<String>),
    Conflicts(usize),
}

/// Builds the branch that merges `merge`, the pull requests in merge order,
/// each after the ones it is stacked on (`bases` gives each one's direct
/// bases). `make` makes the branch for a set, and `run` runs the steps on a
/// commit.
///
/// Each commit's run is cached: when the branch is made again without a
/// pull request, the commits before that merge are the same commits, so
/// they don't run again. A pull request is left out for a failure only if
/// the commit that merges it fails again on a second run, so a flaky test
/// isn't blamed on a merge. If `run` returns [`OutOfTime`], the build stops
/// and returns what it has found so far.
pub fn build(
    merge: Vec<u64>,
    bases: &HashMap<u64, Vec<u64>>,
    rev: &str,
    make: impl FnMut(&[u64]) -> Result<BranchOutcome>,
    run: impl FnMut(&str) -> Result<Run>,
) -> Result<BuildResult> {
    let mut so_far = BuildResult {
        merged: merge,
        tip: rev.to_string(),
        run: Run::default(),
        left_out: Vec::new(),
        revision: None,
        stopped: false,
    };
    match building(&mut so_far, bases, rev, make, run) {
        Ok(()) => Ok(so_far),
        Err(error) if error.is::<OutOfTime>() => Ok(BuildResult {
            stopped: true,
            ..so_far
        }),
        Err(error) => Err(error),
    }
}

/// The body of [`build`]. It keeps what it has found in `so_far` as it
/// goes (the set merged, the branch's last commit and its run, and the
/// pull requests left out), so a build that runs out of time can still
/// return it.
fn building(
    so_far: &mut BuildResult,
    bases: &HashMap<u64, Vec<u64>>,
    rev: &str,
    mut make: impl FnMut(&[u64]) -> Result<BranchOutcome>,
    mut run: impl FnMut(&str) -> Result<Run>,
) -> Result<()> {
    let mut runs: HashMap<String, Run> = HashMap::new();
    // Runs a commit, or returns its cached run unless `again` is set.
    let mut cached_run = |commit: &str, again: bool| -> Result<Run> {
        if let Some(done) = runs.get(commit).filter(|_| !again) {
            return Ok(done.clone());
        }
        let done = run(commit)?;
        runs.insert(commit.to_string(), done.clone());
        Ok(done)
    };
    let mut revision: Option<Run> = None;
    loop {
        let commits = match make(&so_far.merged)? {
            BranchOutcome::Commits(commits) => commits,
            BranchOutcome::Conflicts(place) => {
                let number = *(so_far.merged)
                    .get(place)
                    .context("a merge past the set's conflicts")?;
                let why = BuildBreak::Conflicts;
                leave_out(&mut so_far.merged, &mut so_far.left_out, number, why, bases);
                continue;
            }
        };
        so_far.tip = commits.last().map_or(rev, String::as_str).to_string();
        so_far.run = Run::default();
        so_far.run = cached_run(&so_far.tip, false)?;
        let Some(failing) = so_far.run.failed_at() else {
            return Ok(());
        };
        // Only the steps before the first one the revision fails can show
        // which merge breaks them. A revision that fails is run again, and
        // the second run is the one that counts.
        let revision = match &revision {
            Some(done) => done.clone(),
            None => {
                let mut done = cached_run(rev, false)?;
                if done.failed().is_some() {
                    done = cached_run(rev, true)?;
                }
                revision = Some(done.clone());
                done
            }
        };
        let passes = revision.failed_at().unwrap_or(usize::MAX);
        if passes <= failing {
            so_far.revision = Some(revision);
            return Ok(());
        }
        let fails = |run: &Run| run.failed_at().is_some_and(|at| at < passes);
        // The revision passes those steps and the branch's last commit fails
        // one of them, so the first commit that fails is one of the
        // branch's commits, numbered from 1.
        let at = |i: usize| &commits[i - 1];
        let first = first_failing(commits.len(), |i| Ok(fails(&cached_run(at(i), false)?)))?;
        let again = cached_run(at(first), true)?;
        if !fails(&again) {
            continue;
        }
        let step = again.failed().cloned();
        let step = step.context("a run that failed has a step that failed")?;
        let number = so_far.merged[first - 1];
        let why = BuildBreak::Fails { step };
        leave_out(&mut so_far.merged, &mut so_far.left_out, number, why, bases);
    }
}

/// Removes `number` from `merge` and records it in `left_out` with `why`,
/// along with the pull requests in `merge` stacked on it, directly or
/// indirectly.
fn leave_out(
    merge: &mut Vec<u64>,
    left_out: &mut Vec<LeftOutByBuild>,
    number: u64,
    why: BuildBreak,
    bases: &HashMap<u64, Vec<u64>>,
) {
    let out = stacked_on(number, merge, bases);
    left_out.push(LeftOutByBuild { number, why });
    left_out.extend(
        (merge.iter())
            .filter(|n| out.contains(n) && **n != number)
            .map(|&n| LeftOutByBuild {
                number: n,
                why: BuildBreak::StackedOn { on: number },
            }),
    );
    merge.retain(|n| !out.contains(n));
}

/// Finds the first commit that fails among a branch's commits, numbered
/// from 1 after the revision (0), given that the revision passes and commit
/// `last` fails. It bisects, so it calls `fails` at most ceil(log2(`last`))
/// times.
pub fn first_failing(last: usize, mut fails: impl FnMut(usize) -> Result<bool>) -> Result<usize> {
    let (mut passes, mut failing) = (0, last);
    while failing - passes > 1 {
        let middle = passes + (failing - passes) / 2;
        match fails(middle)? {
            true => failing = middle,
            false => passes = middle,
        }
    }
    Ok(failing)
}

/// `number` and the pull requests in `merge` stacked on it, directly or
/// indirectly.
fn stacked_on(number: u64, merge: &[u64], bases: &HashMap<u64, Vec<u64>>) -> BTreeSet<u64> {
    let mut out = BTreeSet::from([number]);
    loop {
        let more: Vec<u64> = (merge.iter())
            .filter(|n| !out.contains(n))
            .filter(|n| {
                bases
                    .get(n)
                    .is_some_and(|b| b.iter().any(|b| out.contains(b)))
            })
            .copied()
            .collect();
        if more.is_empty() {
            return out;
        }
        out.extend(more);
    }
}

/// The checkout the steps run in: a detached worktree of the clone, kept
/// between runs so that a build can reuse what the last one built (files
/// git ignores).
///
/// Anything in the checkout may have been written by a pull request's
/// code, including `.git`, whose config could make git run programs such
/// as hooks. So the tool runs git on the checkout only through the
/// worktree's own git directory inside the clone (`--git-dir`), never
/// through whatever the checkout's `.git` points to.
///
/// This protects only sandboxed runs, where the clone isn't in the
/// container. Unsandboxed, a step runs as the user and can change the
/// clone itself, including the config and hooks that git still reads
/// through `--git-dir`.
pub struct Checkout {
    dir: PathBuf,
    /// The worktree's git directory, in the clone's git directory.
    admin: PathBuf,
    /// The file that a step's output goes to while it runs.
    log: PathBuf,
    /// How long a minute of a step's time limit is: a minute, except in
    /// tests.
    minute: Duration,
    /// If sandboxed, the container image each commit's steps run in, and
    /// whether the steps keep network access.
    sandbox: Option<(Container, bool)>,
    /// The build's deadline, if it has one.
    until: Option<Instant>,
}

impl Checkout {
    /// Opens the checkout at `dir`, a worktree of the clone at `clone`,
    /// adding it if `dir` doesn't exist. An existing directory is used only
    /// if it is a worktree the tool added to this clone. Any other, even a
    /// worktree of the same clone, may hold someone's work, which a run's
    /// cleaning would delete, so it is an error. The tool marks the
    /// worktrees it adds with a file in the worktree's git directory, which
    /// neither cleaning nor checking out touches.
    pub fn open(clone: &Path, dir: &Path) -> Result<Self> {
        // Make the path absolute: git, run in the clone, would resolve a
        // relative path from there, while the steps run in this directory.
        let dir = std::path::absolute(dir)
            .with_context(|| format!("finding where {} is", dir.display()))?;
        let at = ["rev-parse", "--path-format=absolute", "--git-common-dir"];
        let common = PathBuf::from(String::from_utf8(git(clone, &at)?)?.trim());
        let admin = match dir.exists() {
            // Anything else at the path is an error: a worktree someone
            // added, a checkout of another clone or of a deleted one, or a
            // half-made one.
            true => admin_of(&common, &dir)?
                .filter(|admin| admin.join(MADE_BY).exists())
                .with_context(|| {
                    format!(
                        "{} is not a checkout the tool added to {}; remove it and it will be made \
                         again",
                        dir.display(),
                        clone.display()
                    )
                })?,
            false => {
                let path = dir.to_str().context("the checkout's path is not UTF-8")?;
                // A worktree whose directory was deleted by hand stays
                // registered until it is pruned, and git won't add another
                // at its path until then.
                git(clone, &["worktree", "prune"])?;
                git(
                    clone,
                    &["worktree", "add", "--quiet", "--detach", path, "HEAD"],
                )?;
                let admin = admin_of(&common, &dir)?
                    .with_context(|| format!("git added no worktree at {}", dir.display()))?;
                let mark = admin.join(MADE_BY);
                std::fs::write(
                    &mark,
                    "Added by the tool to build branches in, cleaned each run.\n",
                )
                .with_context(|| format!("writing {}", mark.display()))?;
                admin
            }
        };
        let checkout = Checkout {
            log: PathBuf::from(format!("{}.log", dir.display())),
            dir,
            admin,
            minute: Duration::from_secs(60),
            sandbox: None,
            until: None,
        };
        checkout.relink()?;
        Ok(checkout)
    }

    /// The checkout's directory.
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Makes each commit's steps run in a container of `sandbox`'s image.
    /// The image is prepared now, before any pull request's code has run:
    /// first by the sandbox's setup commands, then by running its fetch
    /// commands and `steps` on `revision`, with network access, and saving
    /// the result. So each commit's container starts with what those
    /// fetched and built outside the checkout (mostly in `/cache`, the
    /// steps' `HOME`). Each commit's run gets a new container, so what one
    /// commit's steps do there is gone before the next commit's run, and
    /// the checkout is cleaned of everything git doesn't track.
    pub fn sandbox(&mut self, sandbox: &Sandbox, revision: &str, steps: &[Step]) -> Result<()> {
        let out = PathBuf::from(format!("{}.out", self.dir.display()));
        if out.exists() {
            writable(&out);
            std::fs::remove_dir_all(&out).with_context(|| format!("emptying {}", out.display()))?;
        }
        std::fs::create_dir_all(&out).with_context(|| format!("making {}", out.display()))?;
        let user = owner(&self.dir)?;
        let (ready, warm) = tags(&self.dir);
        // Remove the last run's images, whether or not this run makes its
        // own.
        for image in [&warm, &ready] {
            let _ = docker(&["rmi", image]);
        }
        let mut container = Container {
            image: prepare(sandbox, &user, &ready)?,
            env: sandbox.env.clone(),
            fetch: sandbox.fetch.clone(),
            out,
            user,
        };
        self.checkout(revision, true)?;
        let name = container.start(&self.dir)?;
        let warmed = (|| -> Result<()> {
            let fetch = fetches(&container.fetch);
            for step in fetch.iter().chain(steps) {
                // Whether a step passes here is ignored: one that fails on
                // the revision fails in each commit's own run too, where it
                // is reported.
                self.step(step, Some((&container, &name)))?;
            }
            docker(&["commit", &name, &warm])?;
            Ok(())
        })();
        remove(&name);
        self.relink()?;
        warmed.context("running the steps on the revision to prepare the sandbox image")?;
        container.image = warm;
        self.sandbox = Some((container, sandbox.network));
        Ok(())
    }

    /// Runs git on the checkout with `--git-dir` set to its git directory
    /// in the clone and `--work-tree` to the checkout, so git never reads
    /// the checkout's `.git`.
    fn git(&self, args: &[&str]) -> Result<Vec<u8>> {
        let git_dir = format!("--git-dir={}", self.admin.display());
        let work_tree = format!("--work-tree={}", self.dir.display());
        let mut all = vec![git_dir.as_str(), work_tree.as_str()];
        all.extend_from_slice(args);
        git(&self.dir, &all)
    }

    /// Runs git on the checkout, and if that fails, makes everything in the
    /// checkout writable by its owner and tries once more. A step may have
    /// taken away the owner's permissions (with `chmod 000`, for example),
    /// which keeps git from cleaning.
    fn git_mended(&self, args: &[&str]) -> Result<Vec<u8>> {
        self.git(args).or_else(|_| {
            writable(&self.dir);
            self.git(args)
        })
    }

    /// Replaces whatever a step left at the checkout's `.git` (a directory,
    /// a link or another file) with a file pointing to the worktree's git
    /// directory, so anyone who runs git in the checkout gets the clone.
    fn relink(&self) -> Result<()> {
        let link = self.dir.join(".git");
        let removed = || -> std::io::Result<()> {
            match std::fs::symlink_metadata(&link) {
                Ok(meta) if meta.is_dir() => std::fs::remove_dir_all(&link),
                Ok(_) => std::fs::remove_file(&link),
                Err(_) => Ok(()),
            }
        };
        if removed().is_err() {
            writable(&self.dir);
            removed().with_context(|| format!("removing {}", link.display()))?;
        }
        std::fs::write(&link, format!("gitdir: {}\n", self.admin.display()))
            .with_context(|| format!("writing {}", link.display()))
    }

    /// Prepares the checkout for a build: removes every file git doesn't
    /// track, ignored or not, except the `keep` paths (the target's
    /// `[fork] keep`), which hold what one build makes and the next reuses.
    pub fn start(&self, keep: &[String]) -> Result<()> {
        let mut clean = vec!["clean", "-ffdxq"];
        for path in keep {
            clean.extend(["-e", path]);
        }
        self.git_mended(&clean)?;
        Ok(())
    }

    /// Checks out `commit`, discarding a step's changes to tracked files
    /// and removing the untracked files it left that git doesn't ignore;
    /// with `all`, removing ignored files too.
    fn checkout(&self, commit: &str, all: bool) -> Result<()> {
        self.git_mended(&["checkout", "--quiet", "--force", "--detach", commit])?;
        self.git_mended(&["clean", if all { "-ffdxq" } else { "-ffdq" }])?;
        Ok(())
    }

    /// Sets a deadline for the build. A step still running at `until` is
    /// killed with the rest of its process group (in a container, with
    /// every process but the container's first), and its run returns
    /// [`OutOfTime`]. So does any run started after the deadline, without
    /// running anything.
    pub fn until(&mut self, until: Option<Instant>) {
        self.until = until;
    }

    fn out_of_time(&self) -> bool {
        self.until.is_some_and(|until| Instant::now() >= until)
    }

    /// Runs `steps` on `commit`, in order, up to the first that fails.
    pub fn run(&self, commit: &str, steps: &[Step]) -> Result<Run> {
        if self.out_of_time() {
            return Err(OutOfTime.into());
        }
        // Sandboxed, a commit's container already has what the revision's
        // build made, so the checkout keeps only what git tracks.
        // Unsandboxed, it keeps what git ignores, for the build to reuse.
        self.checkout(commit, self.sandbox.is_some())?;
        let ran = match &self.sandbox {
            Some((sandbox, network)) => {
                let name = sandbox.start(&self.dir)?;
                let ran = self.run_in_container(sandbox, &name, *network, steps);
                remove(&name);
                ran
            }
            None => self.steps(steps, None),
        };
        self.relink()?;
        ran
    }

    /// Runs a commit's steps in the container `name`: the sandbox's fetch
    /// commands first, with network access, then the steps, with network
    /// access only if `network`.
    fn run_in_container(
        &self,
        sandbox: &Container,
        name: &str,
        network: bool,
        steps: &[Step],
    ) -> Result<Run> {
        // A program missing from the image is an error, not a failure of
        // the commit, just as a missing program is when unsandboxed.
        let runs = (sandbox.fetch.iter()).chain(steps.iter().map(|step| &step.run));
        for program in runs.filter_map(|run| run.first()) {
            let found = [
                "exec",
                name,
                "sh",
                "-c",
                "command -v \"$1\" >/dev/null",
                "sh",
            ];
            if docker(&[&found[..], &[program.as_str()]].concat()).is_err() {
                bail!("{program} isn't in the sandbox's image, {}", sandbox.image);
            }
        }
        let mut run = self.steps(&fetches(&sandbox.fetch), Some((sandbox, name)))?;
        if run.failed().is_some() {
            return Ok(run);
        }
        if !network {
            disconnect(name)?;
        }
        let rest = self.steps(steps, Some((sandbox, name)))?;
        run.steps.extend(rest.steps);
        Ok(run)
    }

    fn steps(&self, steps: &[Step], container: Option<(&Container, &str)>) -> Result<Run> {
        let mut run = Run::default();
        for step in steps {
            let started = Instant::now();
            let passed = self.step(step, container)?;
            run.steps.push(StepRun {
                name: step.name.clone(),
                passed,
                seconds: started.elapsed().as_secs(),
                output: match passed {
                    true => String::new(),
                    false => quote(&self.log, step.quote_from.as_deref(), LINES)?,
                },
            });
            if !passed {
                break;
            }
        }
        Ok(run)
    }

    /// Runs `step` in the checkout, or in `container` if given, with its
    /// output going to the log, and returns whether it passed. A step
    /// stopped at its own time limit (`minutes`) fails. Docker failing, or
    /// the container stopping, is an error rather than a failure of the
    /// commit.
    fn step(&self, step: &Step, container: Option<(&Container, &str)>) -> Result<bool> {
        let log =
            File::create(&self.log).with_context(|| format!("creating {}", self.log.display()))?;
        let (program, args) = (step.run.split_first())
            .with_context(|| format!("the step {} has no program to run", step.name))?;
        // In a container, the step's output goes to a file rather than to
        // docker's output, because `docker exec` wouldn't return while
        // anything the step started still held that output open. Each step
        // gets a new file, so nothing an earlier step left is read.
        let printed = match container {
            Some((sandbox, _)) => Some(new_output_file(&sandbox.out)?),
            None => None,
        };
        let mut command = match (container, &printed) {
            (Some((_, name)), Some(printed)) => {
                let file = printed.file_name().unwrap_or_default().to_string_lossy();
                let to = format!("exec \"$@\" >/out/{file} 2>&1");
                let mut docker = Command::new("docker");
                docker.args(["exec", name, "sh", "-c", &to, "sh"]);
                docker.arg(program);
                docker
            }
            _ => {
                let mut here = Command::new(program);
                here.current_dir(&self.dir);
                here
            }
        };
        command
            .args(args)
            .stdin(Stdio::null())
            .stdout(log.try_clone()?)
            .stderr(log);
        // Give the step its own process group, so that killing the group
        // also kills the processes it started (unless they moved to another
        // group).
        #[cfg(unix)]
        std::os::unix::process::CommandExt::process_group(&mut command, 0);
        let mut child = command
            .spawn()
            .with_context(|| format!("running {program}, for the step {}", step.name))?;
        let limit = (step.minutes)
            .map(|m| (self.minute).saturating_mul(u32::try_from(m).unwrap_or(u32::MAX)));
        let started = Instant::now();
        loop {
            if let Some(status) = child.try_wait()? {
                // Kill what the step left running before the next step
                // starts: the rest of its process group, and in a container,
                // every process but the container's first.
                stop_group(&child);
                if let (Some((_, name)), Some(printed)) = (container, &printed) {
                    stop_all(name);
                    self.collect_output(printed)?;
                    // `docker exec` exits with 125 when docker itself fails,
                    // which isn't a failure of the commit.
                    if status.code() == Some(125) || !running(name) {
                        bail!(
                            "the sandbox's container {name} stopped in the step {}: {}",
                            step.name,
                            quote(&self.log, None, 5)?
                        );
                    }
                }
                return Ok(status.success());
            }
            if limit.is_some_and(|limit| started.elapsed() >= limit) {
                stop(&mut child)?;
                if let (Some((_, name)), Some(printed)) = (container, &printed) {
                    stop_all(name);
                    self.collect_output(printed)?;
                }
                let mut log = OpenOptions::new().append(true).open(&self.log)?;
                let minutes = step.minutes.unwrap_or_default();
                let s = if minutes == 1 { "" } else { "s" };
                writeln!(log, "\nStopped after {minutes} minute{s}.")?;
                return Ok(false);
            }
            // A step stopped at the build's deadline leaves the commit's run
            // unfinished: that is OutOfTime, not a failure.
            if self.out_of_time() {
                stop(&mut child)?;
                if let Some((_, name)) = container {
                    stop_all(name);
                }
                return Err(OutOfTime.into());
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    /// Rewrites the log so that what the step printed in the container
    /// comes first, followed by what docker itself wrote to the log (see
    /// [`copy_output`]).
    fn collect_output(&self, printed: &Path) -> Result<()> {
        // A step may have taken away the permissions on the directory it
        // printed to (with `chmod 000`, for example).
        if let Some(out) = printed.parent() {
            writable(out);
        }
        let docker_output = std::fs::read(&self.log)?;
        let mut log = File::create(&self.log)?;
        copy_output(printed, &mut log)?;
        log.write_all(&docker_output)?;
        Ok(())
    }
}

/// Copies to `log` what a step in a container printed to `printed`, a file
/// in a directory the container can write to. Only a regular file is read:
/// not a symbolic link the step put in its place, which could point to a
/// file on the host, and not a pipe, which could leave the tool waiting
/// forever. At most [`PRINTED`] bytes are copied, so the log stays bounded
/// however much the step printed. (`printed` itself is bounded only by the
/// disk.)
fn copy_output(printed: &Path, log: &mut impl Write) -> Result<()> {
    match regular(printed) {
        Ok(Some(file)) => ends(file, PRINTED, log)?,
        Ok(None) => writeln!(
            log,
            "What the step printed went to what isn't a file, unread."
        )?,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        // Any other error, such as a socket that can't be opened, is the
        // step's doing, so it is noted in the log rather than failing the
        // build.
        Err(error) => writeln!(log, "What the step printed couldn't be read: {error}.")?,
    }
    Ok(())
}

/// Opens the file at `path` for reading if it is a regular file, and
/// returns None otherwise. A symbolic link isn't followed (`O_NOFOLLOW`)
/// and a pipe isn't waited on (`O_NONBLOCK`). The type is checked on the
/// opened file, not on the path, so nothing put at the path between the
/// check and the open can be read.
fn regular(path: &Path) -> std::io::Result<Option<File>> {
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::custom_flags(
        &mut options,
        libc::O_NOFOLLOW | libc::O_NONBLOCK,
    );
    let file = match options.open(path) {
        Ok(file) => file,
        #[cfg(unix)]
        Err(error) if error.raw_os_error() == Some(libc::ELOOP) => return Ok(None),
        Err(error) => return Err(error),
    };
    Ok(file.metadata()?.is_file().then_some(file))
}

/// Copies `file` to `to`: all of it if it is at most `most` bytes long, or
/// else its first `most / 2` bytes and its last `most / 2`, with a line
/// between saying how many bytes were left out. That keeps both the line a
/// quote starts from, which is often an early one, and the last lines,
/// however much was printed.
fn ends(mut file: File, most: u64, to: &mut impl Write) -> std::io::Result<()> {
    let len = file.metadata()?.len();
    if len <= most {
        // Copy at most `most` bytes: the file may have grown since its
        // length was read.
        std::io::copy(&mut file.take(most), to)?;
        return Ok(());
    }
    let half = most / 2;
    std::io::copy(&mut (&mut file).take(half), to)?;
    writeln!(
        to,
        "\n[{} bytes of what it printed left out]",
        len - 2 * half
    )?;
    file.seek(SeekFrom::Start(len - half))?;
    std::io::copy(&mut file.take(half), to)?;
    Ok(())
}

/// The time limit, in minutes, for each of a sandbox's fetch commands.
const FETCH_MINUTES: u64 = 30;

/// A sandbox's fetch commands, as steps.
fn fetches(fetch: &[Vec<String>]) -> Vec<Step> {
    (fetch.iter())
        .map(|run| Step {
            name: "fetch".into(),
            run: run.clone(),
            minutes: Some(FETCH_MINUTES),
            quote_from: None,
        })
        .collect()
}

/// The git directory of the worktree at `dir`, of the clone whose git
/// directory is `common`, or None if the clone has no worktree there. It is
/// found from the clone's own list of worktrees (`common/worktrees/*`),
/// whose `gitdir` files record where each worktree is, and not from
/// `dir/.git`, which a step may have rewritten.
fn admin_of(common: &Path, dir: &Path) -> Result<Option<PathBuf>> {
    let Ok(worktrees) = std::fs::read_dir(common.join("worktrees")) else {
        return Ok(None);
    };
    let dir = dir.canonicalize()?;
    for worktree in worktrees {
        let admin = worktree?.path();
        let Ok(gitdir) = std::fs::read_to_string(admin.join("gitdir")) else {
            continue;
        };
        // The file holds the path of `<dir>/.git`, either absolute or
        // relative to the worktree's git directory, depending on how git
        // wrote it.
        let at = admin.join(gitdir.trim());
        let at = at.parent().map(Path::canonicalize);
        if at.is_some_and(|at| at.is_ok_and(|at| at == dir)) {
            return Ok(Some(admin));
        }
    }
    Ok(None)
}

/// Empties the directory that a sandbox's steps print to, removing
/// whatever an earlier step left there, and creates an empty file with a
/// new name for the next step to print to. Returns the file's path.
fn new_output_file(out: &Path) -> Result<PathBuf> {
    static MADE: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    for entry in std::fs::read_dir(out).with_context(|| format!("reading {}", out.display()))? {
        let path = entry?.path();
        match std::fs::symlink_metadata(&path)?.is_dir() {
            true => std::fs::remove_dir_all(&path),
            false => std::fs::remove_file(&path),
        }
        .with_context(|| format!("removing {}", path.display()))?;
    }
    let n = MADE.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let printed = out.join(format!("{n}.log"));
    // `create_new` fails if anything exists at the path, so the file can't
    // be opened through a link put there after the directory was emptied.
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&printed)
        .with_context(|| format!("making {}", printed.display()))?;
    Ok(printed)
}

/// Gives the owner read and write permission on everything under `path`,
/// and search permission on directories (`chmod -R u+rwX`), as far as the
/// tool's user is allowed to. Errors are ignored.
fn writable(path: &Path) {
    let _ = Command::new("chmod")
        .arg("-R")
        .arg("u+rwX")
        .arg(path)
        .stderr(Stdio::null())
        .status();
}

/// The owner of `path`, as `uid:gid`.
fn owner(path: &Path) -> Result<String> {
    let meta = std::fs::metadata(path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        Ok(format!("{}:{}", meta.uid(), meta.gid()))
    }
    #[cfg(not(unix))]
    {
        let _ = meta;
        bail!("--sandbox works only on Unix, where the checkout's owner can be read")
    }
}

/// The tags of a checkout's two sandbox images: one after the setup
/// commands, and one after the revision's steps have run in it too. They
/// are derived from the checkout's path, so different checkouts get
/// different tags (barring a 64-bit hash collision), and are in a form
/// docker accepts.
fn tags(dir: &Path) -> (String, String) {
    // FNV-1a, which gives the same hash in every run.
    let hash = (dir.as_os_str().as_encoded_bytes().iter())
        .fold(0xcbf2_9ce4_8422_2325_u64, |hash, &byte| {
            (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
        });
    let ready = format!("{MADE_BY}-sandbox:h{hash:016x}");
    let warm = format!("{ready}-warm");
    (ready, warm)
}

/// A prepared sandbox image, and the settings for the containers started
/// from it.
struct Container {
    image: String,
    env: BTreeMap<String, String>,
    fetch: Vec<Vec<String>>,
    /// The host directory that steps print to, mounted at `/out`.
    out: PathBuf,
    /// The checkout's owner, as `uid:gid`. The steps run as this user, so
    /// the files they write belong to the owner.
    user: String,
}

impl Container {
    /// Starts a container for a commit's steps and returns its name.
    fn start(&self, dir: &Path) -> Result<String> {
        static STARTED: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let n = STARTED.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let name = format!("{MADE_BY}-{}-{n}", std::process::id());
        let args = self.args(&name, dir);
        docker(&args.iter().map(String::as_str).collect::<Vec<_>>())?;
        Ok(name)
    }

    /// The `docker run` arguments for a commit's container. It runs as the
    /// checkout's owner, with no capabilities, with `no-new-privileges` (so
    /// setuid programs gain nothing), and with at most 4,096 processes. The
    /// only host directories mounted in it are the checkout, at `/work`,
    /// and the output directory, at `/out`. It starts on docker's default
    /// network; [`Checkout::run_in_container`] disconnects it after the
    /// fetch commands unless the sandbox allows the network.
    fn args(&self, name: &str, dir: &Path) -> Vec<String> {
        let mut args: Vec<String> = [
            "run",
            "--detach",
            "--rm",
            "--name",
            name,
            "--user",
            &self.user,
            "--cap-drop",
            "ALL",
            "--security-opt",
            "no-new-privileges",
            "--pids-limit",
            "4096",
        ]
        .map(String::from)
        .to_vec();
        for (source, target) in [(dir, "/work"), (&self.out, "/out")] {
            args.extend(["--mount".to_string(), bind(source, target)]);
        }
        args.extend(["--workdir", "/work", "--env", "HOME=/cache"].map(String::from));
        for (key, value) in &self.env {
            args.extend(["--env".to_string(), format!("{key}={value}")]);
        }
        args.extend(["--entrypoint", "tail", &self.image, "-f", "/dev/null"].map(String::from));
        args
    }
}

/// The `--mount` value that binds `source` at `target`. Docker reads the
/// value as comma-separated CSV fields, so the source is quoted as a CSV
/// field (with any `"` doubled) to pass a path with a comma, colon or quote
/// intact.
fn bind(source: &Path, target: &str) -> String {
    let source = source.display().to_string().replace('"', "\"\"");
    format!("type=bind,\"source={source}\",target={target}")
}

/// Prepares the sandbox's image: pulls it if the sandbox says to, runs the
/// setup commands in a container of it, creates `/cache` owned by `user`,
/// and commits the result as `tag`, which it returns.
fn prepare(sandbox: &Sandbox, user: &str, tag: &str) -> Result<String> {
    let image = sandbox.image.as_str();
    if sandbox.pull {
        docker(&["pull", "--quiet", image])?;
    }
    let name = format!("{MADE_BY}-setup-{}", std::process::id());
    docker(&[
        "run",
        "--detach",
        "--name",
        &name,
        "--entrypoint",
        "tail",
        image,
        "-f",
        "/dev/null",
    ])?;
    let ready = (|| -> Result<()> {
        let home = [
            ["mkdir", "-p", "/cache"].map(String::from).to_vec(),
            ["chown", user, "/cache"].map(String::from).to_vec(),
        ];
        for command in sandbox.setup.iter().chain(&home) {
            let mut args = vec!["exec", name.as_str()];
            args.extend(command.iter().map(String::as_str));
            docker(&args).with_context(|| format!("setting up {image}"))?;
        }
        docker(&["commit", &name, tag])?;
        Ok(())
    })();
    remove(&name);
    ready?;
    Ok(tag.to_string())
}

/// Whether the container `name` is running.
fn running(name: &str) -> bool {
    docker(&["inspect", "--format", "{{.State.Running}}", name]).is_ok_and(|on| on == "true")
}

/// Disconnects a container from every network it is on.
fn disconnect(name: &str) -> Result<()> {
    let on = "{{range $name, $_ := .NetworkSettings.Networks}}{{$name}} {{end}}";
    for network in docker(&["inspect", "--format", on, name])?.split_whitespace() {
        docker(&["network", "disconnect", "--force", network, name])?;
    }
    Ok(())
}

/// Runs docker and returns what it printed to stdout, trimmed. If docker
/// fails, the error includes what it printed to stderr.
fn docker(args: &[&str]) -> Result<String> {
    let out = Command::new("docker")
        .args(args)
        .stdin(Stdio::null())
        .output()
        .context("running docker; is it installed and on PATH?")?;
    if !out.status.success() {
        bail!(
            "docker {} failed: {}",
            args.first().unwrap_or(&""),
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

/// Stops every process the steps started in a container, but not the
/// container itself.
fn stop_all(name: &str) {
    // `kill -1` signals every process except the container's first one,
    // which keeps the container running. Every process in the container
    // runs as the same user, so the signal reaches all the others.
    let _ = Command::new("docker")
        .args(["exec", name, "sh", "-c", "kill -KILL -1"])
        .output();
}

/// Removes a container, killing everything still running in it.
fn remove(name: &str) {
    let _ = Command::new("docker")
        .args(["rm", "--force", name])
        .output();
}

/// Kills `child` and waits for it. On Unix, it also kills the rest of the
/// child's process group, which holds the processes it started unless they
/// moved to another group.
fn stop(child: &mut Child) -> Result<()> {
    stop_group(child);
    let _ = child.kill();
    child.wait()?;
    Ok(())
}

/// On Unix, kills whatever is left of `child`'s process group.
fn stop_group(child: &Child) {
    #[cfg(unix)]
    {
        // If every process in the group has finished, the group is gone and
        // `kill` fails, which is fine.
        let _ = Command::new("kill")
            .args(["-KILL", "--", &format!("-{}", child.id())])
            .stderr(Stdio::null())
            .status();
    }
}

/// Up to `lines` lines of the file at `path`, each cut at [`WIDE`] bytes:
/// starting at the first line that `from` matches, or else the file's last
/// lines.
fn quote(path: &Path, from: Option<&str>, lines: usize) -> Result<String> {
    let file = File::open(path).with_context(|| format!("reading {}", path.display()))?;
    let from = from.map(Regex::new).transpose()?;
    // Keep the last lines until one matches `from`; from then on, collect
    // that line and the ones after it.
    let mut last = VecDeque::new();
    let mut found = None::<Vec<String>>;
    each_line(file, WIDE, |line| {
        let line = String::from_utf8_lossy(line).into_owned();
        match &mut found {
            Some(quoted) => quoted.push(line),
            None if from.as_ref().is_some_and(|from| from.is_match(&line)) => {
                found = Some(vec![line]);
            }
            None => {
                last.push_back(line);
                if last.len() > lines {
                    last.pop_front();
                }
                return true;
            }
        }
        found.as_ref().is_some_and(|quoted| quoted.len() < lines)
    })
    .with_context(|| format!("reading {}", path.display()))?;
    let quoted = found.unwrap_or_else(|| last.into());
    Ok(quoted.join("\n"))
}

/// Calls `each` with each line from `read`, without its line ending (`\n`
/// or `\r\n`) and cut to at most `wide` bytes, until `each` returns false.
/// Besides its read buffer, it holds at most `wide` bytes at a time,
/// however long the input or any line in it.
fn each_line(
    read: impl Read,
    wide: usize,
    mut each: impl FnMut(&[u8]) -> bool,
) -> std::io::Result<()> {
    let mut read = BufReader::new(read);
    let mut line = Vec::new();
    let ended = |line: &[u8]| line.strip_suffix(b"\r").unwrap_or(line).to_vec();
    loop {
        let buf = read.fill_buf()?;
        if buf.is_empty() {
            if !line.is_empty() {
                each(&ended(&line));
            }
            return Ok(());
        }
        let end = buf.iter().position(|&b| b == b'\n');
        let part = &buf[..end.unwrap_or(buf.len())];
        let room = wide.saturating_sub(line.len());
        line.extend_from_slice(&part[..part.len().min(room)]);
        let used = end.map_or(buf.len(), |end| end + 1);
        read.consume(used);
        if end.is_some() {
            if !each(&ended(&line)) {
                return Ok(());
            }
            line.clear();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::repo::testing::{commit, git, write};

    fn step(name: &str, run: &[&str], minutes: Option<u64>) -> Step {
        Step {
            name: name.into(),
            run: run.iter().map(|s| s.to_string()).collect(),
            minutes,
            quote_from: None,
        }
    }

    /// A fake `run` for `build`. A commit is named by what it merges (see
    /// `made`), and it fails `check` if it merges any number in `broken`.
    fn fake(broken: &[u64]) -> impl FnMut(&str) -> Result<Run> {
        move |commit: &str| {
            let failed = commit
                .split(',')
                .filter_map(|n| n.parse::<u64>().ok())
                .any(|n| broken.contains(&n));
            Ok(Run {
                steps: vec![StepRun {
                    name: "check".into(),
                    passed: !failed,
                    seconds: 1,
                    output: if failed {
                        format!("{commit} fails")
                    } else {
                        String::new()
                    },
                }],
            })
        }
    }

    /// A fake `make` for `build`: the branch of a set on `rev`, with each
    /// commit named by `rev` and the numbers merged up to it.
    fn made(rev: &str) -> impl FnMut(&[u64]) -> Result<BranchOutcome> {
        move |set: &[u64]| {
            Ok(BranchOutcome::Commits(
                (1..=set.len())
                    .map(|i| {
                        let merged: Vec<String> = set[..i].iter().map(u64::to_string).collect();
                        format!("{rev},{}", merged.join(","))
                    })
                    .collect(),
            ))
        }
    }

    /// A run of `steps` in order, stopping at the one named `fails`.
    fn ran(steps: &[&str], fails: &str) -> Run {
        let mut run = Run { steps: Vec::new() };
        for &name in steps {
            let passed = name != fails;
            run.steps.push(StepRun {
                name: name.into(),
                passed,
                seconds: 1,
                output: if passed {
                    String::new()
                } else {
                    format!("{name} fails")
                },
            });
            if !passed {
                break;
            }
        }
        run
    }

    /// Whether a commit, named by what it merges, merges `number`.
    fn has(commit: &str, number: &str) -> bool {
        commit.split(',').any(|n| n == number)
    }

    /// Each pull request left out, with a short form of why.
    fn why(built: &BuildResult) -> Vec<(u64, String)> {
        (built.left_out.iter())
            .map(|b| match &b.why {
                BuildBreak::Fails { step } => (b.number, step.output.clone()),
                BuildBreak::StackedOn { on } => (b.number, format!("on {on}")),
                BuildBreak::Conflicts => (b.number, "conflicts".into()),
            })
            .collect()
    }

    #[test]
    fn the_first_merge_that_fails_is_found_by_halves() {
        for last in 1..20 {
            for first in 1..=last {
                let mut runs = Vec::new();
                let found = first_failing(last, |i| {
                    runs.push(i);
                    Ok(i >= first)
                });
                assert_eq!(found.unwrap(), first);
                assert!(
                    runs.len() <= (last as f64).log2().ceil() as usize,
                    "{runs:?}"
                );
            }
        }
    }

    #[test]
    fn a_merge_that_fails_is_left_out_with_those_stacked_on_it() {
        // #4 fails; #5 is stacked on #4, and #6 on #5; #7 fails too, on its
        // own.
        let bases = HashMap::from([(5, vec![4]), (6, vec![5])]);
        let mut made_sets: Vec<Vec<u64>> = Vec::new();
        let mut ran: Vec<String> = Vec::new();
        let mut run = fake(&[4, 7]);
        let built = build(
            vec![1, 2, 3, 4, 5, 6, 7, 8],
            &bases,
            "rev",
            |set| {
                made_sets.push(set.to_vec());
                made("rev")(set)
            },
            |commit| {
                ran.push(commit.to_string());
                run(commit)
            },
        )
        .unwrap();
        assert_eq!(built.merged, [1, 2, 3, 8]);
        assert_eq!(built.tip, "rev,1,2,3,8");
        assert!(built.run.failed().is_none());
        assert_eq!(built.revision, None);
        assert_eq!(
            why(&built),
            [
                (4, "rev,1,2,3,4 fails".to_string()),
                (5, "on 4".into()),
                (6, "on 4".into()),
                (7, "rev,1,2,3,7 fails".into()),
            ]
        );
        assert_eq!(made_sets.len(), 3);
        // Only the commits whose merges are left out run twice, to confirm
        // the failure.
        let twice: BTreeSet<&String> = (ran.iter())
            .filter(|c| ran.iter().filter(|d| d == c).count() > 1)
            .collect();
        assert_eq!(
            twice,
            BTreeSet::from_iter(&["rev,1,2,3,4".to_string(), "rev,1,2,3,7".to_string()])
        );
    }

    #[test]
    fn a_failure_that_does_not_repeat_is_blamed_on_no_merge() {
        // #5 fails; the commit that merges #3 fails the first time only.
        let mut times: HashMap<String, usize> = HashMap::new();
        let built = build(
            vec![1, 2, 3, 4, 5, 6],
            &HashMap::new(),
            "rev",
            made("rev"),
            |commit| {
                let time = times.entry(commit.to_string()).or_default();
                *time += 1;
                let fails = has(commit, "5") || (commit == "rev,1,2,3" && *time == 1);
                Ok(ran(&["check"], if fails { "check" } else { "" }))
            },
        )
        .unwrap();
        assert_eq!(built.merged, [1, 2, 3, 4, 6]);
        assert_eq!(why(&built), [(5, "check fails".to_string())]);
        assert_eq!(times["rev,1,2,3"], 2);
        // The branch's last commit fails only the first time: nothing is
        // left out.
        let mut times = 0;
        let built = build(vec![1, 2], &HashMap::new(), "rev", made("rev"), |commit| {
            times += usize::from(commit == "rev,1,2");
            let fails = commit == "rev,1,2" && times == 1;
            Ok(ran(&["check"], if fails { "check" } else { "" }))
        })
        .unwrap();
        assert_eq!(
            (built.merged, built.left_out, built.revision),
            (vec![1, 2], vec![], None)
        );
        assert!(built.run.failed().is_none());
        assert_eq!(times, 2);
        // The revision fails only the first time, which doesn't hide #2's
        // failure.
        let mut times = 0;
        let built = build(
            vec![1, 2, 3],
            &HashMap::new(),
            "rev",
            made("rev"),
            |commit| {
                times += usize::from(commit == "rev");
                let fails = has(commit, "2") || (commit == "rev" && times == 1);
                Ok(ran(&["check"], if fails { "check" } else { "" }))
            },
        )
        .unwrap();
        assert_eq!(built.merged, [1, 3]);
        assert_eq!(why(&built), [(2, "check fails".to_string())]);
        assert_eq!(times, 2);
    }

    #[test]
    fn a_step_the_revision_fails_hides_only_itself_and_those_after_it() {
        // The revision, and so every commit, fails doc; #2 fails check, an
        // earlier step, and is left out for it.
        let built = build(
            vec![1, 2, 3],
            &HashMap::new(),
            "rev",
            made("rev"),
            |commit| {
                let fails = if has(commit, "2") { "check" } else { "doc" };
                Ok(ran(&["check", "doc"], fails))
            },
        )
        .unwrap();
        assert_eq!(built.merged, [1, 3]);
        assert_eq!(why(&built), [(2, "check fails".to_string())]);
        assert_eq!(built.run.failed().unwrap().name, "doc");
        assert_eq!(built.revision.unwrap().failed().unwrap().name, "doc");
        // The revision fails fmt, which #1 fixes, and fmt comes before
        // check, which #2 fails. So which merge fails check can't be known.
        let mut revision = 0;
        let built = build(vec![1, 2], &HashMap::new(), "rev", made("rev"), |commit| {
            revision += usize::from(commit == "rev");
            let fails = match commit {
                "rev" => "fmt",
                _ if has(commit, "2") => "check",
                _ => "",
            };
            Ok(ran(&["fmt", "check"], fails))
        })
        .unwrap();
        assert_eq!(built.merged, [1, 2]);
        assert!(built.left_out.is_empty());
        assert_eq!(built.run.failed().unwrap().name, "check");
        assert_eq!(built.revision.unwrap().failed().unwrap().name, "fmt");
        assert_eq!(revision, 2);
    }

    #[test]
    fn a_merge_that_conflicts_once_others_are_left_out_is_left_out_too() {
        // #1 fails; #3 merges cleanly only after #1, and #4 is stacked on #3.
        let bases = HashMap::from([(4, vec![3])]);
        let built = build(
            vec![1, 2, 3, 4],
            &bases,
            "rev",
            |set: &[u64]| match set.iter().position(|&n| n == 3) {
                Some(place) if !set.contains(&1) => Ok(BranchOutcome::Conflicts(place)),
                _ => made("rev")(set),
            },
            fake(&[1]),
        )
        .unwrap();
        assert_eq!(built.merged, [2]);
        assert_eq!(
            why(&built),
            [
                (1, "rev,1 fails".to_string()),
                (3, "conflicts".into()),
                (4, "on 3".into()),
            ]
        );
    }

    #[test]
    fn a_build_out_of_time_stops_with_what_it_found() {
        // #2 fails. A full build runs six commits: the branch's last, the
        // revision, two during bisection, the one found (a second time),
        // and the branch made again without #2.
        let build_for = |runs: usize| {
            let mut ran = 0;
            let mut run = fake(&[2]);
            build(
                vec![1, 2, 3],
                &HashMap::new(),
                "rev",
                made("rev"),
                |commit| {
                    ran += 1;
                    match ran > runs {
                        true => Err(OutOfTime.into()),
                        false => run(commit),
                    }
                },
            )
            .unwrap()
        };
        let done = build_for(6);
        assert!(!done.stopped);
        assert_eq!(done.merged, [1, 3]);
        assert!(done.run.failed().is_none());
        // Stopped before the branch is run: nothing is known.
        let none = build_for(0);
        assert!(none.stopped);
        assert_eq!((none.merged, none.tip), (vec![1, 2, 3], "rev,1,2,3".into()));
        assert!(none.run.steps.is_empty() && none.left_out.is_empty());
        // Stopped while finding which merge fails: the branch fails, and
        // nothing is left out yet.
        let finding = build_for(3);
        assert!(finding.stopped);
        assert_eq!(finding.merged, [1, 2, 3]);
        assert_eq!(finding.run.failed().unwrap().output, "rev,1,2,3 fails");
        assert!(finding.left_out.is_empty());
        assert_eq!(finding.revision, None);
        // Stopped after #2 is left out, before the branch without it is run.
        let found = build_for(5);
        assert!(found.stopped);
        assert_eq!(why(&found), [(2, "rev,1,2 fails".to_string())]);
        assert!(found.run.steps.is_empty());
        assert_eq!((found.merged, found.tip), (vec![1, 3], "rev,1,3".into()));
        // Any other error from `run` is returned as an error.
        let failed = build(vec![1], &HashMap::new(), "rev", made("rev"), |_| {
            bail!("docker failed")
        });
        assert!(failed.is_err());
    }

    #[test]
    fn a_revision_that_fails_leaves_none_out() {
        let built = build(
            vec![1, 2],
            &HashMap::new(),
            "rev,9",
            made("rev,9"),
            fake(&[9]),
        )
        .unwrap();
        assert_eq!(built.merged, [1, 2]);
        assert!(built.left_out.is_empty());
        let revision = built.revision.unwrap();
        assert_eq!(revision.failed().unwrap().output, "rev,9 fails");
        // A branch that passes doesn't run its revision.
        let mut ran = Vec::new();
        let mut run = fake(&[]);
        let built = build(vec![1, 2], &HashMap::new(), "rev", made("rev"), |commit| {
            ran.push(commit.to_string());
            run(commit)
        });
        assert_eq!(built.unwrap().revision, None);
        assert_eq!(ran, ["rev,1,2"]);
    }

    #[test]
    fn no_step_runs_past_the_time_the_build_was_given() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("source");
        std::fs::create_dir_all(&root).unwrap();
        git(&root, &["init", "-q", "-b", "main"]);
        write(&root, "a.txt", "a\n");
        let only = commit(&root, "only");
        write(&root, "a.txt", "b\n");
        let other = commit(&root, "other");
        let checks = dir.path().join("checks");
        let mut checkout = Checkout::open(&root, &checks).unwrap();
        let left = dir.path().join("left");
        let script = format!("(sleep 3; touch '{}') & sleep 20", left.display());
        let slow = [
            step("quick", &["true"], None),
            step("slow", &["sh", "-c", &script], Some(60)),
        ];
        // A step still running at the deadline is stopped, with what it
        // started, though its own limit is far off, and the run returns
        // OutOfTime.
        checkout.until(Instant::now().checked_add(Duration::from_secs(1)));
        let started = Instant::now();
        let error = checkout.run(&only, &slow).unwrap_err();
        assert!(error.is::<OutOfTime>(), "{error:#}");
        assert!(started.elapsed() < Duration::from_secs(15));
        std::thread::sleep(Duration::from_secs(4));
        assert!(!left.exists());
        // After the deadline, no step starts and the commit isn't checked
        // out.
        let ran = dir.path().join("ran");
        let touch = format!("touch '{}'", ran.display());
        let error = checkout
            .run(&other, &[step("touch", &["sh", "-c", &touch], None)])
            .unwrap_err();
        assert!(error.is::<OutOfTime>(), "{error:#}");
        assert!(!ran.exists());
        assert_eq!(
            std::fs::read_to_string(checks.join("a.txt")).unwrap(),
            "a\n"
        );
        // Without a deadline, it runs.
        checkout.until(None);
        let run = checkout.run(&only, &slow[..1]).unwrap();
        assert!(run.failed().is_none(), "{run:?}");
    }

    #[test]
    fn steps_run_in_order_in_a_checkout_of_the_commit_until_one_fails() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("source");
        std::fs::create_dir_all(&root).unwrap();
        git(&root, &["init", "-q", "-b", "main"]);
        write(&root, ".gitignore", "built/\nresolved\n");
        write(&root, "a.txt", "fine\n");
        let good = commit(&root, "good");
        write(&root, "a.txt", "broken\n");
        let bad = commit(&root, "bad");
        let checks = dir.path().join("checks");
        let checkout = Checkout::open(&root, &checks).unwrap();
        // Opening it again gives the same checkout; once it is deleted by
        // hand, opening it adds a new one.
        Checkout::open(&root, checkout.dir()).unwrap();
        std::fs::remove_dir_all(&checks).unwrap();
        let mut checkout = Checkout::open(&root, &checks).unwrap();
        checkout.minute = Duration::from_millis(500);
        let steps = [
            step(
                "build",
                &[
                    "sh",
                    "-c",
                    "mkdir -p built && echo x >> built/log && touch stray && echo r >> resolved",
                ],
                None,
            ),
            step(
                "test",
                &[
                    "sh",
                    "-c",
                    "echo testing; ! grep -q broken a.txt || { echo a.txt is broken; exit 1; }",
                ],
                None,
            ),
            step("after", &["true"], None),
        ];
        let run = checkout.run(&good, &steps).unwrap();
        assert!(run.failed().is_none(), "{run:?}");
        assert_eq!(run.steps.len(), 3);
        let run = checkout.run(&bad, &steps).unwrap();
        let names: Vec<&str> = run.steps.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, ["build", "test"]);
        let failed = run.failed().unwrap();
        assert_eq!(failed.name, "test");
        assert_eq!(failed.output, "testing\na.txt is broken");
        // What the build made (which git ignores) stays; anything else it
        // left is removed by the next run.
        let built = std::fs::read_to_string(checks.join("built/log")).unwrap();
        assert_eq!(built, "x\nx\n");
        assert_eq!(git(&checks, &["status", "--porcelain"]), "?? stray");
        checkout.run(&good, &steps[2..]).unwrap();
        assert_eq!(git(&checks, &["status", "--porcelain"]), "");
        // So is what a step made unwritable by its owner, even when that
        // includes the checkout directory itself.
        for also in ["", " && chmod u-w ."] {
            let script = format!("mkdir -p locked/in && chmod 000 locked/in locked{also}");
            let locks = step("locks", &["sh", "-c", &script], None);
            assert!(checkout.run(&good, &[locks]).unwrap().failed().is_none());
            checkout.run(&good, &[]).unwrap();
            assert!(!checks.join("locked").exists(), "{script}");
            assert_eq!(git(&checks, &["status", "--porcelain"]), "");
        }
        // `start` removes what git ignores, except the paths it keeps.
        let resolved = std::fs::read_to_string(checks.join("resolved")).unwrap();
        assert_eq!(resolved, "r\nr\n");
        checkout.start(&["/built".to_string()]).unwrap();
        assert!(!checks.join("resolved").exists());
        assert!(checks.join("built/log").exists());
        // A step that takes too long is stopped, with what it started.
        let late = checks.join("late");
        let started = "(sleep 2; touch late) & sleep 600";
        let slow = step("slow", &["sh", "-c", started], Some(1));
        let started = Instant::now();
        let run = checkout.run(&good, &[slow]).unwrap();
        assert!(started.elapsed() < Duration::from_secs(30));
        assert_eq!(run.failed().unwrap().output, "\nStopped after 1 minute.");
        std::thread::sleep(Duration::from_secs(3));
        assert!(!late.exists());
        // What a passing step started is stopped when the step ends.
        let left = checks.join("left");
        let leaves = step(
            "leaves",
            &["sh", "-c", "(sleep 2; touch left) & exit 0"],
            None,
        );
        assert!(checkout.run(&good, &[leaves]).unwrap().failed().is_none());
        std::thread::sleep(Duration::from_secs(3));
        assert!(!left.exists());
        // A limit too large for a Duration is in effect no limit.
        let long = step("long", &["sh", "-c", "sleep 1"], Some(1 << 32));
        assert!(checkout.run(&good, &[long]).unwrap().failed().is_none());
        // When the output is long, its last lines are quoted.
        let long = step("long", &["sh", "-c", "seq 1 50; exit 1"], None);
        let run = checkout.run(&good, &[long]).unwrap();
        let output: Vec<String> = (11..=50).map(|n| n.to_string()).collect();
        assert_eq!(run.failed().unwrap().output, output.join("\n"));
        // With `quote_from`, the quote starts at the line it matches, even
        // when more output follows.
        let mut first = step(
            "first",
            &["sh", "-c", "seq 1 50; echo error: it; seq 1 50; exit 1"],
            None,
        );
        first.quote_from = Some("^error".into());
        let run = checkout.run(&good, &[first.clone()]).unwrap();
        let output: Vec<String> = (1..=39).map(|n| n.to_string()).collect();
        assert_eq!(
            run.failed().unwrap().output,
            format!("error: it\n{}", output.join("\n"))
        );
        first.quote_from = Some("^nothing".into());
        let run = checkout.run(&good, &[first]).unwrap();
        let output: Vec<String> = (11..=50).map(|n| n.to_string()).collect();
        assert_eq!(run.failed().unwrap().output, output.join("\n"));
        // A missing program is an error, not a failure of the commit.
        let none = step("none", &["no-such-program-anywhere"], None);
        assert!(checkout.run(&good, &[none]).is_err());
        // Opening a checkout of another clone is an error.
        let other = dir.path().join("other");
        std::fs::create_dir_all(&other).unwrap();
        git(&other, &["init", "-q", "-b", "main"]);
        let error = Checkout::open(&other, &checks).err().unwrap();
        assert!(
            format!("{error:#}").contains("is not a checkout the tool added to"),
            "{error:#}"
        );
        // So is opening anything else that isn't the tool's checkout of
        // this clone. First, a checkout of a clone since deleted.
        let gone = dir.path().join("gone");
        git(
            dir.path(),
            &[
                "clone",
                "-q",
                root.to_str().unwrap(),
                gone.to_str().unwrap(),
            ],
        );
        let theirs = dir.path().join("theirs");
        Checkout::open(&gone, &theirs).unwrap();
        std::fs::remove_dir_all(&gone).unwrap();
        // A directory in the clone's own work tree, from which git finds
        // the clone.
        let half = root.join("half");
        std::fs::create_dir_all(&half).unwrap();
        write(&half, "left.txt", "left\n");
        // A worktree of the clone that someone else added, with their work
        // in it, which must be left untouched.
        let mine = dir.path().join("mine");
        let path = mine.to_str().unwrap();
        git(&root, &["worktree", "add", "-q", "-b", "mine", path, &good]);
        write(&mine, "a.txt", "my work\n");
        write(&mine, "new.txt", "mine too\n");
        for place in [&theirs, &half, &mine] {
            let error = Checkout::open(&root, place).err().unwrap();
            assert!(format!("{error:#}").contains("remove it"), "{error:#}");
        }
        assert_eq!(
            std::fs::read_to_string(mine.join("a.txt")).unwrap(),
            "my work\n"
        );
        assert!(mine.join("new.txt").exists());
        assert_eq!(git(&mine, &["branch", "--show-current"]), "mine");
    }

    #[test]
    fn git_ignores_a_dot_git_rewritten_in_the_checkout() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("source");
        std::fs::create_dir_all(&root).unwrap();
        git(&root, &["init", "-q", "-b", "main"]);
        write(&root, "a.txt", "fine\n");
        let good = commit(&root, "good");
        let checks = dir.path().join("checks");
        let checkout = Checkout::open(&root, &checks).unwrap();
        let link = std::fs::read_to_string(checks.join(".git")).unwrap();
        // What a step could leave behind: `.git` replaced by a repository
        // with the same commits, whose hooks would run anything on checkout.
        let pwned = dir.path().join("pwned");
        let hooks = dir.path().join("hooks");
        write(
            &hooks,
            "post-checkout",
            &format!("#!/bin/sh\ntouch {}\n", pwned.display()),
        );
        std::process::Command::new("chmod")
            .arg("+x")
            .arg(hooks.join("post-checkout"))
            .status()
            .unwrap();
        let tamper = || {
            std::fs::remove_file(checks.join(".git")).unwrap();
            git(&checks, &["init", "-q"]);
            git(&checks, &["fetch", "-q", root.to_str().unwrap(), "main"]);
            git(
                &checks,
                &["config", "core.hooksPath", hooks.to_str().unwrap()],
            );
        };
        tamper();
        let run = checkout.run(&good, &[step("ok", &["true"], None)]).unwrap();
        assert!(run.failed().is_none());
        assert!(!pwned.exists());
        // Its `.git` points to its own git directory again.
        assert_eq!(std::fs::read_to_string(checks.join(".git")).unwrap(), link);
        // Opened with such a `.git`, it is still recognized as the tool's,
        // and its `.git` is reset.
        tamper();
        let checkout = Checkout::open(&root, &checks).unwrap();
        assert_eq!(std::fs::read_to_string(checks.join(".git")).unwrap(), link);
        tamper();
        checkout.start(&[]).unwrap();
        checkout.run(&good, &[]).unwrap();
        assert!(!pwned.exists());
        assert_eq!(std::fs::read_to_string(checks.join(".git")).unwrap(), link);
        // A `.git` its owner can't change is reset too.
        tamper();
        let locked = checks.join(".git");
        std::process::Command::new("chmod")
            .arg("000")
            .arg(&locked)
            .status()
            .unwrap();
        checkout.run(&good, &[]).unwrap();
        assert_eq!(std::fs::read_to_string(checks.join(".git")).unwrap(), link);
        // The clone may record the checkout's path relative to the
        // worktree's git directory.
        let admin = PathBuf::from(link.trim().trim_start_matches("gitdir: "));
        std::fs::write(admin.join("gitdir"), "../../../../checks/.git\n").unwrap();
        Checkout::open(&root, &checks).unwrap();
    }

    #[test]
    fn a_plan_built_is_read_as_together_prints_it() {
        let dir = tempfile::tempdir().unwrap();
        let plan = crate::together::Plan {
            scope: "fast lane".into(),
            considered: vec![1, 2, 3],
            merge: vec![1, 2],
            left_out: Vec::new(),
            rebase: Vec::new(),
            edges: Vec::new(),
            merged: true,
        };
        let passed = StepRun {
            name: "check".into(),
            passed: true,
            seconds: 3,
            output: String::new(),
        };
        let failed = StepRun {
            name: "test".into(),
            passed: false,
            seconds: 4,
            output: "error: \u{2192} <b>".into(),
        };
        let built = BuildResult {
            merged: vec![1],
            tip: "b".repeat(40),
            run: Run {
                steps: vec![passed.clone()],
            },
            left_out: vec![LeftOutByBuild {
                number: 2,
                why: BuildBreak::Fails { step: failed },
            }],
            revision: Some(Run {
                steps: vec![passed],
            }),
            stopped: true,
        };
        let revision = "a".repeat(40);
        let printed = |built: Option<&BuildResult>, plans: &[crate::together::Plan]| {
            let branch = BranchJson {
                name: "picks-fast",
                revision: &revision,
                tip: &built.map_or(String::new(), |b| b.tip.clone()),
                merged: &[1],
                built,
            };
            let together = Together {
                plans,
                branch: Some(branch),
            };
            crate::fixtures::to_ascii_json(&together).unwrap()
        };
        let path = dir.path().join("fast.json");
        let plans = std::slice::from_ref(&plan);
        std::fs::write(&path, printed(Some(&built), plans)).unwrap();
        assert_eq!(
            BuiltPlan::read(&path).unwrap(),
            BuiltPlan {
                scope: "fast lane".into(),
                branch: "picks-fast".into(),
                revision: revision.clone(),
                tip: "b".repeat(40),
                merged: vec![1],
                built: built.clone(),
            }
        );
        // Output without a build, a plan or a branch, or that isn't JSON,
        // is an error.
        let read = |text: String| {
            std::fs::write(&path, text).unwrap();
            format!("{:#}", BuiltPlan::read(&path).unwrap_err())
        };
        assert!(read(printed(None, plans)).contains("wasn't built"));
        assert!(read(printed(Some(&built), &[])).contains("has no branch made from a plan"));
        let unmade = Together {
            plans,
            branch: None,
        };
        let unmade = crate::fixtures::to_ascii_json(&unmade).unwrap();
        assert!(read(unmade).contains("has no branch made from a plan"));
        assert!(read("not json".into()).contains("is not the output of `together --json`"));
    }

    #[test]
    fn only_a_steps_output_file_is_read_and_only_its_ends_are_kept() {
        let dir = tempfile::tempdir().unwrap();
        let gather = |name: &str| {
            let printed = dir.path().join(name);
            // On a thread, so that waiting on a pipe fails the test instead
            // of hanging it.
            let (send, got) = std::sync::mpsc::channel();
            std::thread::spawn(move || {
                let mut log = Vec::new();
                let done = copy_output(&printed, &mut log).map(|()| log);
                let _ = send.send(done);
            });
            let log = got.recv_timeout(Duration::from_secs(10)).expect("waited");
            String::from_utf8(log.unwrap()).unwrap()
        };
        std::fs::write(dir.path().join("file"), "error: no\n").unwrap();
        assert_eq!(gather("file"), "error: no\n");
        assert_eq!(gather("none"), "");
        // A link to a file on the host isn't followed.
        std::fs::write(dir.path().join("secret"), "the machine's own\n").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(dir.path().join("secret"), dir.path().join("link")).unwrap();
        let link = gather("link");
        assert!(
            link.contains("isn't a file") && !link.contains("machine"),
            "{link}"
        );
        // A pipe isn't waited on, nor a socket opened.
        let made = Command::new("mkfifo")
            .arg(dir.path().join("pipe"))
            .status()
            .unwrap();
        assert!(made.success());
        assert!(gather("pipe").contains("isn't a file"));
        #[cfg(unix)]
        {
            let _socket =
                std::os::unix::net::UnixListener::bind(dir.path().join("socket")).unwrap();
            assert!(gather("socket").contains("couldn't be read"));
        }
        // However much a step printed, only its beginning and end are kept.
        let huge = File::create(dir.path().join("huge")).unwrap();
        huge.set_len(1 << 40).unwrap();
        let mut log = Vec::new();
        copy_output(&dir.path().join("huge"), &mut log).unwrap();
        assert!(log.len() < PRINTED as usize + 100, "{}", log.len());
        let left_out = format!(
            "\n[{} bytes of what it printed left out]\n",
            (1u64 << 40) - PRINTED
        );
        assert!(
            log.windows(left_out.len())
                .any(|w| w == left_out.as_bytes())
        );
        // The first half of the bytes kept and the last half, with how many
        // were left out between them.
        let text = dir.path().join("text");
        std::fs::write(&text, "aaaa\nbbbb\ncccc\n").unwrap();
        let mut ended = Vec::new();
        ends(File::open(&text).unwrap(), 8, &mut ended).unwrap();
        assert_eq!(
            String::from_utf8(ended).unwrap(),
            "aaaa\n[7 bytes of what it printed left out]\nccc\n"
        );
        let mut all = Vec::new();
        ends(File::open(&text).unwrap(), 15, &mut all).unwrap();
        assert_eq!(all, b"aaaa\nbbbb\ncccc\n");
    }

    #[test]
    fn a_quote_cuts_long_lines_and_reads_no_further_than_it_needs() {
        /// A reader that fails if read. It stands for the input after the
        /// line where the caller stops.
        struct Past;
        impl Read for Past {
            fn read(&mut self, _: &mut [u8]) -> std::io::Result<usize> {
                Err(std::io::Error::other("read past what was needed"))
            }
        }
        let mut lines = Vec::new();
        let read = b"one\r\ntwo\n".as_slice().chain(Past);
        each_line(read, 500, |line| {
            lines.push(String::from_utf8(line.to_vec()).unwrap());
            line != b"two"
        })
        .unwrap();
        assert_eq!(lines, ["one", "two"]);
        // A line longer than `wide` is cut, and a last line without a
        // newline still counts.
        let mut lines = Vec::new();
        let text = format!("{}\nlast", "x".repeat(10));
        each_line(text.as_bytes(), 4, |line| {
            lines.push(String::from_utf8(line.to_vec()).unwrap());
            true
        })
        .unwrap();
        assert_eq!(lines, ["xxxx", "last"]);
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("log");
        let long = "y".repeat(WIDE * 3);
        std::fs::write(&path, format!("a\n{long}\nerror: b\nc\n")).unwrap();
        assert_eq!(quote(&path, None, 2).unwrap(), "error: b\nc");
        let cut = &long[..WIDE];
        assert_eq!(
            quote(&path, None, 3).unwrap(),
            format!("{cut}\nerror: b\nc")
        );
        assert_eq!(quote(&path, Some("^error"), 1).unwrap(), "error: b");
        assert_eq!(quote(&path, Some("^error"), 9).unwrap(), "error: b\nc");
    }

    #[test]
    fn a_container_gets_no_more_access_than_it_needs() {
        let container = Container {
            image: "image:1".into(),
            env: [("A".to_string(), "b".to_string())].into(),
            fetch: Vec::new(),
            out: "/c/x.out".into(),
            user: "501:20".into(),
        };
        let args = container.args("n", Path::new("/c/a,b:\"c\""));
        let has = |pair: &[&str]| args.windows(pair.len()).any(|w| w == pair);
        for pair in [
            &["--user", "501:20"][..],
            &["--cap-drop", "ALL"],
            &["--security-opt", "no-new-privileges"],
            &["--pids-limit", "4096"],
            &[
                "--mount",
                "type=bind,\"source=/c/a,b:\"\"c\"\"\",target=/work",
            ],
            &["--mount", "type=bind,\"source=/c/x.out\",target=/out"],
            &["--env", "HOME=/cache"],
            &["--env", "A=b"],
            &["image:1", "-f", "/dev/null"],
        ] {
            assert!(has(pair), "{pair:?} in {args:?}");
        }
        assert_eq!(args.iter().filter(|a| *a == "--mount").count(), 2);
        assert!(
            !args
                .iter()
                .any(|a| a == "--privileged" || a.contains("docker.sock"))
        );
        // The image tags are in a form docker accepts, and differ between
        // checkouts.
        let (a, b) = (
            tags(Path::new("/a/.x.checks")),
            tags(Path::new("/b/.x.checks")),
        );
        let form = Regex::new("^contribution-impact-ranking-sandbox:h[0-9a-f]{16}(-warm)?$");
        let form = form.unwrap();
        assert!(
            [&a.0, &a.1, &b.0, &b.1].iter().all(|t| form.is_match(t)),
            "{a:?} {b:?}"
        );
        assert_ne!(a.0, b.0);
        assert_ne!(a.0, a.1);
        assert_eq!(a, tags(Path::new("/a/.x.checks")));
    }

    /// For the sandbox tests: a temporary directory under `CIR_SANDBOX_TMP`,
    /// which must be somewhere docker can mount, and the image named by
    /// `CIR_SANDBOX_IMAGE`, which must have `sh`.
    fn sandboxed() -> (tempfile::TempDir, String) {
        let at = std::env::var("CIR_SANDBOX_TMP").expect("CIR_SANDBOX_TMP");
        let image = std::env::var("CIR_SANDBOX_IMAGE").expect("CIR_SANDBOX_IMAGE");
        (tempfile::tempdir_in(at).unwrap(), image)
    }

    #[test]
    #[ignore = "needs docker; set CIR_SANDBOX_TMP and CIR_SANDBOX_IMAGE"]
    fn sandboxed_steps_run_in_a_container_of_the_image_made_ready() {
        let (dir, image) = sandboxed();
        let root = dir.path().join("source");
        std::fs::create_dir_all(&root).unwrap();
        git(&root, &["init", "-q", "-b", "main"]);
        write(&root, ".gitignore", "/built\n");
        write(&root, "a.txt", "fine\n");
        let good = commit(&root, "good");
        write(&root, "a.txt", "changed\n");
        let changed = commit(&root, "changed");
        let checks = dir.path().join("checks");
        let mut checkout = Checkout::open(&root, &checks).unwrap();
        checkout.minute = Duration::from_millis(500);
        let uid = {
            use std::os::unix::fs::MetadataExt;
            std::fs::metadata(&checks).unwrap().uid()
        };
        let sh = |script: &str| vec!["sh".to_string(), "-c".to_string(), script.to_string()];
        let sandbox = Sandbox {
            image,
            setup: vec![sh("echo ready > /ready")],
            env: [("UID_IS".to_string(), uid.to_string())].into(),
            // Runs with the network, while the steps run without it.
            fetch: vec![sh(
                "test -e /sys/class/net/eth0 && touch \"$HOME/fetched-$(cat a.txt)\"",
            )],
            network: false,
            pull: false,
        };
        // Each commit's container starts with what the revision's steps
        // made outside the checkout, and with nothing a commit's steps made.
        let warm = step(
            "warm",
            &[
                "sh",
                "-c",
                "touch \"$HOME/warm-$(cat a.txt)\"; touch \"$HOME/left-$(cat a.txt)\"",
            ],
            None,
        );
        // A step stopped at its limit while the image is prepared is
        // stopped with everything it started.
        let late = step(
            "late",
            &["sh", "-c", "sleep 3; touch \"$HOME/late\""],
            Some(1),
        );
        let wait = step("wait", &["sleep", "4"], None);
        let (ready, warmed) = tags(&checks);
        /// The images made, removed however the test ends.
        struct Images<'a>(&'a str, &'a str);
        impl Drop for Images<'_> {
            fn drop(&mut self) {
                let _ = docker(&["rmi", self.0, self.1]);
            }
        }
        let _images = Images(&warmed, &ready);
        checkout
            .sandbox(&sandbox, &good, &[warm, late, wait])
            .unwrap();
        let steps = [
            step(
                "inside",
                &[
                    "sh",
                    "-c",
                    "test -f /ready && test \"$HOME\" = /cache && test \"$(id -u)\" = \"$UID_IS\" \
                     && test -f /cache/warm-fine && test -f /cache/fetched-changed \
                     && test ! -f /cache/left-changed && test ! -f built && test ! -f /cache/late \
                     && test \"$(ls /sys/class/net)\" = lo \
                     && echo built > built && touch /cache/left-changed",
                ],
                None,
            ),
            // What a step leaves running is stopped before the next step,
            // even though it holds the step's output file open.
            step(
                "leaves",
                &["sh", "-c", "(sleep 2; touch left) & exit 0"],
                None,
            ),
            step("after", &["sh", "-c", "sleep 3; test ! -f left"], None),
        ];
        let run = checkout.run(&changed, &steps).unwrap();
        assert!(run.failed().is_none(), "{run:?}");
        assert_eq!(run.steps.len(), 4);
        // What the steps wrote belongs to the checkout's owner.
        let owner = |path: &Path| {
            use std::os::unix::fs::MetadataExt;
            std::fs::metadata(path).unwrap().uid()
        };
        assert_eq!(owner(&checks.join("built")), owner(&checks));
        assert!(!checks.join("left").exists());
        // The next commit's run starts afresh, in both its checkout and its
        // container.
        let run = checkout.run(&changed, &steps[..1]).unwrap();
        assert!(run.failed().is_none(), "{run:?}");
        // What a failing step printed is quoted.
        let says = step("says", &["sh", "-c", "echo inside; exit 1"], None);
        let run = checkout.run(&good, &[says]).unwrap();
        assert_eq!(run.failed().unwrap().output, "inside");
        // But not a host file that the step put a link to in place of its
        // output file, and not a pipe, which would never end.
        let secret = dir.path().join("secret");
        std::fs::write(&secret, "the machine's own\n").unwrap();
        let link = format!(
            "for f in /out/*; do ln -sf '{}' \"$f\"; done",
            secret.display()
        );
        let stuck = "for f in /out/*; do rm \"$f\" && mkfifo \"$f\"; done; mkdir -p /out/d/e \
                     && chmod 000 /out/d /out";
        for swap in [link.as_str(), stuck] {
            let script = format!("echo inside; {swap}; exit 1");
            let swaps = step("swaps", &["sh", "-c", &script], None);
            let run = checkout.run(&good, &[swaps]).unwrap();
            let output = &run.failed().unwrap().output;
            assert!(
                output.contains("isn't a file") && !output.contains("the machine's own"),
                "{swap}: {output}"
            );
        }
        // And what they left in the output directory is gone before the
        // next step.
        let run = checkout.run(&changed, &steps[..1]).unwrap();
        assert!(run.failed().is_none(), "{run:?}");
        let out = dir.path().join("checks.out");
        assert_eq!(std::fs::read_dir(&out).unwrap().count(), 1);
        // A step that takes too long is stopped, with everything it started
        // in the container.
        let slow = step("slow", &["sleep", "600"], Some(1));
        let started = Instant::now();
        let run = checkout.run(&good, &[slow]).unwrap();
        assert!(started.elapsed() < Duration::from_secs(60));
        assert_eq!(run.failed().unwrap().output, "\nStopped after 1 minute.");
        // A program the image lacks, or a container that stops, is an
        // error, not a failure of the commit.
        let none = step("none", &["no-such-program-anywhere"], None);
        let error = checkout.run(&good, &[none]).unwrap_err();
        assert!(
            format!("{error:#}").contains("isn't in the sandbox's image"),
            "{error:#}"
        );
        let ours = format!("name={MADE_BY}-{}-", std::process::id());
        let ps = move |all: &str| docker(&["ps", all, "--quiet", "--filter", &ours]).unwrap();
        let stopper = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_secs(3));
            for id in ps("--no-trunc").split_whitespace() {
                remove(id);
            }
            ps
        });
        let stopped = step("stopped", &["sleep", "20"], None);
        let error = checkout.run(&good, &[stopped]).unwrap_err();
        let ps = stopper.join().unwrap();
        assert!(
            format!("{error:#}").contains("stopped in the step stopped"),
            "{error:#}"
        );
        // No container is left, and a run replaces the last run's images.
        assert_eq!(ps("--all"), "");
        let id = |image: &str| docker(&["image", "inspect", "--format", "{{.Id}}", image]);
        let last = (id(&ready).unwrap(), id(&warmed).unwrap());
        checkout.sandbox(&sandbox, &good, &[]).unwrap();
        assert!(id(&last.0).is_err() && id(&last.1).is_err());
        docker(&["rmi", &warmed, &ready]).unwrap();
    }
}
