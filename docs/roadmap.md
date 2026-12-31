# Roadmap

What is planned, roughly in order. What the tool does now is in
[design.md](design.md).

The project covers Rust repositories for machine learning with large
review backlogs: Hugging Face's, Candle first, then the others, and
NVIDIA's Hyperflare, each with a daily report on the site to show what
the tool does. In order: Candle's report made more exact; tokenizers and
text-embeddings-inference as targets, then safetensors, xet-core and
hf-hub; forks built from the report's merge plans; benchmark evidence;
calibrating risk against the bugs that merged changes turn out to have;
verdicts on the report's findings, kept in the target's config; and a
GitHub App that a target's maintainers could install.

## Hugging Face in Rust

Each target here gets a daily report on the site, as Candle has, so the
site shows the tool at work on Hugging Face's own repositories. Counts are
from December 2026.

1. **Candle, more exactly.** Candle had 544 open pull requests and 557
   open issues, the largest Rust backlog at Hugging Face, and it stays the
   main target. Level L3 of the [code graph](design.md#the-code-graph)
   would read rust-analyzer's SCIP index, which records what each name
   refers to, in place of the approximate references found with `syn`.
   Candle is also where [forks](#forks), [benchmarks](#benchmarks) and
   [calibration](#calibrating-risk-against-bugs-raised) would be tried
   first.
2. **tokenizers.** 140 open pull requests. It is Rust, so it would test
   whether the config schema generalizes without new code. Its Python,
   Node and WASM bindings live in the same repository, which would make it
   a first test of mixed-language end points.
3. **text-embeddings-inference.** 66 open pull requests and 160 open
   issues. Its Candle backend (`backends/candle`) depends on Candle's
   crates, pinned to a git revision. A Candle pull request's reach could
   then go past Candle: into the code of another target that uses what it
   changes, read at the revision that target pins. That would be a first
   step from one repository's blast radius to a dependency graph across
   repositories.
4. **The smaller ones.** safetensors, xet-core and hf-hub each had fewer
   than 40 open pull requests. Each would need only a TOML file, once the
   two above show the schema holds.

text-generation-inference is archived and isn't planned.

## Hyperflare

[NVIDIA/hyperflare-inference](https://github.com/NVIDIA/hyperflare-inference)
is a local inference server for Blackwell workstations such as DGX Spark,
written mostly in Rust, with Python for preparing models. Added as a
target on 2026-12-27, when it had 235 open pull requests, 96 open issues
and one person merging, two months after its first commit. It is the
first target outside Hugging Face and the first without a Cargo
workspace: its crates depend on each other by path, each with its own
lockfile, which the code graph reads as it does a workspace. Its labels
are thorough (area, model, triage and priority labels on most items), so
its topics start from labels where Candle's read titles. Its models live
in another repository, so its end points are the per-model code it does
have (tool-call parsers and image layouts) and the modules Ignition
exposes to the runtime.

## Forks

A pull request that is ready to merge can wait months for review, and so
can the fix it carries. The report already chooses a set of open pull
requests that could go in together: the most valuable set that merges
cleanly, has no two pull requests doing the same work, and includes the
bases of any stacked pull request. For a target with build steps, the daily
workflow already builds and tests each review lane's set (see [merge
plans](design.md#merge-plans)). A fork would publish such a set: the
target's revision with the set merged in, remade each day, built and
tested. Its history would be one merge commit per pull request, and the
report's page would be its changelog: what is in it and why, and what is
left out and why. What goes in would be chosen by the report's published
rules, not by whoever keeps the fork.

Such a fork would offer two things. People who need a fix that is waiting
for review could use it now. Maintainers would see, before they review a
pull request, whether it merges, builds and passes the tests together with
the rest of the set.

Building a set already tests the ranking: a chosen pull request that
doesn't compile on the revision, or fails its tests, is one the ranking
got wrong. The steps that remain are:

1. **Failures count.** A pull request whose merge fails a step the
   revision passes would break a check that names the step and quotes the
   output, and its place would drop.
2. **Outcomes.** Each day's review order is kept
   (`history/<slug>/<date>.csv`, since 2026-12-29), and `outcomes`
   scores the kept orders against what the maintainers then did (since
   2026-12-30): for each pull request merged since, where it stood each
   day it was listed; and for the kept order and simple ones (oldest
   first, newest activity first, most votes first, smallest first), the
   share of pairs of a merged pull request and another listed one that
   put the merged one first (1 is perfect, 0.5 is chance), the same
   against the ones closed without merging, and how many merged ones were
   in the first 10 and 25 places. `--rank votes=1,hours=0.5` scores the
   kept rows reordered by the score with other exponents, so a weight
   change is checked against real merges on the kept days before it goes
   live; the rows carry the facts the score uses, so no rebuild is needed
   for that. Stacks and clusters aren't in the rows, so a reordering
   leaves those rules out. Since 2026-12-31 the rows also keep each pull
   request's days since its last activity (`idle_days`), scored with
   `--rank idle=1`; older orders count them to the latest activity in the
   order. On Hyperflare's first two days (94 merged), the kept order
   scored 0.78, newest activity first 0.84, and the kept weights with
   `idle` from 1 to 4 scored 0.81 to 0.83: two days of one person
   merging, so `idle` stays 0 until more days and targets agree. A listed
   pull request the snapshot doesn't know is counted as open and named,
   since a snapshot older than the orders misses those opened and closed
   in between. The daily run prints the scoring in its summary. Still to do: a factor the rows don't carry yet (unblocking,
   test conflicts) needs a column added before it can be scored; and
   merges from before the orders were kept could be scored by rebuilding
   each day's order from the snapshot and the work clone as they were,
   which is more work and comes after.
3. **Publishing.** The daily workflow pushes the branch to the fork named
   in `[fork]`, with a token that can push only there (since 2026-12-29):

   ```toml
   [fork]
   repository = "schnelling-point/candle"   # the fork to publish to
   branch = "main"                          # the branch the set is pushed to
   ```

   The fork's `main` is the target's `main` with the set merged in, one
   merge commit per pull request, remade each day as the target moves and
   pull requests merge or close; nothing else lives on it. GitHub has no
   scheduled sync for forks, so this push is also what keeps a fork
   current; a target that builds no lane gets the revision alone. The
   forks are `schnelling-point/candle`, `tokenizers`,
   `text-embeddings-inference` and `hyperflare-inference`, each with only
   `main`. Still to do: the page saying what the fork contains, what is
   left out and how its build went.

4. **A fork's set.** The lanes the target builds, taken in lane order
   (fast, standard, careful) as one set, which the plan rules reduce as
   they do any set: a pull request that conflicts with, or duplicates, one
   already in it is left out. Or pull requests chosen in the config. The
   set is chosen by the published rules alone: no author, including the
   people who run the forks, has any weight.

5. **Pull requests to the fork.** People who use a fork would find and fix
   bugs in it, and could open pull requests there. Such a pull request
   would be snapshotted and ranked like the target's own, built with the
   set, and, when it passes, carried to the target as a pull request from
   the fork that keeps the author's commits, so the fork stands between
   its users and the target's maintainers: finding, testing and arranging
   work before it reaches them. What that needs: the snapshot reading two
   repositories into one report, a lane for the fork's own pull requests,
   and rules for when one is carried upstream (built and passing, not a
   duplicate of an open upstream pull request, the author agreeing in the
   description).

A Candle fork would come first.

## Benchmarks

Value would include measured performance, and a
[coverage matrix](design.md#scores) would show the machines a pull request
touches against those with benchmark or test evidence. Both need benchmark
results in a form the tool can read.

A planned `[hardware]` section would map concrete machines to a
[machine](design.md#machines), so benchmark results could fill the
coverage matrix:

```toml
[hardware]       # concrete machines, each mapped to a [machines] name
"MacBook Air M1 8GB" = "aarch64"
```

Evidence would come from a fenced block in the pull request's body or a
comment, so the matrix wouldn't depend on parsing prose:

````markdown
```impact-bench
[[bench]]
model = "Qwen3-0.6B Q4_K_M"
machine = "MacBook Air M1 8GB"
backend = "cpu"
threads = 4
metric = "prefill tok/s, 512 tokens"
before = 100.0   # illustrative numbers
after = 120.0
```
````

The report already reads simple claims from prose with rules
([claims](design.md#fixes-and-claims)): speed figures, hardware names, and
whether a benchmark or tests are mentioned. They are shown, not scored. The
first measurements would be for the fixes that come first in their lane: a
fix to code that most models use should be checked for its cost in speed,
and the result shown beside what its description says. Until projects
adopt the block, an optional LLM pass could also pull claims from prose
("prefill up to 1.9x") into the same structure, marked as extracted rather
than declared. The block's format is still open: TOML as
above, YAML, or parsing `llama-bench`-style tables directly.

## Calibrating risk against bugs raised

The risk weights would be calibrated against the bugs that merged changes
turn out to have. Declared bugs: `Fixes #N` and `Fixes: <sha>` in merged
pull requests and commits. Inferred bugs (SZZ): for each merged fix,
`git blame` the lines it changed at its parent commit, and map the commits
that introduced them to their pull requests. The results would give a
regression rate per area and type, which would calibrate the risk weights,
and for each pull request, "touches code with N earlier fixes" (hotspots,
as CodeScene shows them).

## Verdicts on findings

A reader who finds the report wrong needs a way to say so. What they
judge is a finding about a pull request, not the pull request: that it
duplicates #N, may close because its issues are closed, fixes wrong
results, or should be split. The first step is verdicts in the target's
config, added by pull request like any other change to it:

```toml
[[verdicts]]
pr = 4021
finding = "duplicates"  # a check's key, or "severity"
of = [3998]             # the pull requests or issues it names, if not all
verdict = "wrong"       # or "right"
instead = "breaks"      # for "severity": the right one, or "none" if no fix
why = "Same file, different bug: #3998 fixes the CPU path, this the Metal one."
```

A `wrong` finding is dropped from the page, the CSV and the JSON, and the
order is computed without it; a `right` one is marked as confirmed. `why`
is required. Git records who gave each verdict and when, so no membership
is needed. A verdict whose pull request has closed, or whose finding the
report no longer makes, is listed as stale by `check-config` so it can be
removed. Confirmed duplicates also answer the open question of [which
duplicate to keep](design.md#open-questions): by rule, plus a verdict.

Verdicts are also the evidence for tuning findings: how often each kind
is right, the way [bugs raised](#calibrating-risk-against-bugs-raised)
would calibrate risk. Both kinds count, since a rate needs the findings
judged right as well as the wrong ones.

Until that rate is known, the tool doesn't comment on contributors' pull
requests: a wrong "duplicate" or "split this" posted publicly costs the
contributor's goodwill and the tool's credibility. Later, the GitHub App's
own comment could take thumbs-up and thumbs-down on each finding, weighted by GitHub's
author association (owner, member, collaborator, contributor), which
gives weighting by contribution history without a membership system of
the tool's own.

## A GitHub App

Stage 2 of the [GitHub integration](design.md#github-integration) would be
an opt-in GitHub App, installed by a target's maintainers. It would keep
one comment on each pull request up to date (reach, overlaps, stack,
coverage gaps, checks), and add labels and a check run. It would need a
webhook endpoint; in Rust that would be an `axum` service. GitHub renders
Mermaid diagrams in comments, so the comment could show a pull request's
own stack and overlaps as a small graph.

## Semantic zoom

The page's lists would be pinched like a photo: a lane is a column of
one-line headlines zoomed out, and each line grows into a sentence and
the row's facts as the reader zooms in, with the words the levels share
staying in place. Each item carries a ladder of stored texts, line, gist
and facts; the line and gist are the first [LLM use](#llm-use), made once
and committed beside the history, and the page works without them. The
alignment and the checking are a library crate, `crates/semantic-zoom`, that other
projects can use. The design is in [semantic-zoom.md](semantic-zoom.md).

## LLM use

An LLM would be optional, and used last:

- only where rules can't decide: the line and gist rungs of the
  [semantic zoom](#semantic-zoom) ladder, ambiguous types, performance
  claims written as prose, one-paragraph cluster summaries;
- called over HTTP from Rust, with the provider chosen later;
- results cached by item and head SHA, so a pull request is processed
  again only when it changes;
- every LLM-derived field marked as such in the output.
