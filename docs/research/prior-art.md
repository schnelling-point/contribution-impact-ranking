# Prior art

Research done 2026-11-25, with sources checked 2026-12-13. Each section
covers what a project does, which part of this design it overlaps with, and
what to borrow.

## Summary

| Project | What it does | Which axis it covers |
|---|---|---|
| nixpkgs | Labels each PR with how many packages it rebuilds, per platform; routes mass rebuilds to a batched `staging` branch | Blast radius, per-platform split, risk-based merge lanes |
| Rust (rust-lang/rust) | triagebot labels and assigns reviewers by path; bors batches small PRs into rollups; rustc-perf benchmarks on request; crater tests against the whole crates.io ecosystem | Type, low-risk batching, perf evidence, measured blast radius |
| Kubernetes (Prow) | Size labels; `kind/` and `area/` labels; OWNERS files scope approval to directories | Size, type, path-scoped approval |
| Linux kernel | Path-to-maintainer mapping; `Fixes:` trailers name the commit that introduced a bug; a bot reports per-machine perf regressions | Bugs raised, per-machine perf |
| llama.cpp | Backend labels by path; perf PRs include `llama-bench` tables | Backend coverage, perf evidence |
| VS Code | Feature requests need 20 upvotes in 60 days to reach the backlog; ML classifier for labels and assignees | Votes as a gate |
| GitHub | Duplicate suggestions when filing an issue (preview); structured issue fields; Projects v2 custom fields | Duplicates (issues only), metadata, display |
| gitStream, CodeScene, Graphite | Risk tiers and auto-approval; hotspots and change coupling; stacked PRs | Risk tiers, stacks |
| PRioritizer (MSR 2015) | Learned ranking of open PRs plus pairwise conflict detection | Review order |

**The gap.** Each piece exists somewhere, almost always as a tool the
maintainers run on their own repository. Nothing found combines:

1. function-level blast radius inside a library,
2. a value score from measured speedups x models reached x machines measured
   (planned here),
3. duplicate and stack clustering turned into a review order,
4. running from outside, against a repository you don't control.

---

## nixpkgs (NixOS)

**What it does.** Every Nix package is a node in an exact dependency graph, so
evaluating a PR says precisely which packages would rebuild. CI labels each PR
with that count per platform, in buckets: `10.rebuild-linux: 1-10`,
`10.rebuild-darwin: 0`, up to `5001+`. Extra labels mark changes to the
standard build environment (`10.rebuild-*-stdenv`) and PRs that rebuild NixOS
tests (`10.rebuild-nixos-tests`). Labeling originally came from the ofborg bot
and now runs in nixpkgs' own GitHub Actions eval workflow.

PRs that cause mass rebuilds target `staging`, where changes are batched (slow
lane), instead of `master` (fast lane). PRs that rebuild NixOS tests target
`staging-nixos`, merged about once a week. A 2026 conference talk summarises
the routing as `5001+` -> staging and `1-10` -> master. The official thresholds
were not confirmed.

**Criticism.** A NixOS Discourse thread argues that the rule misfires on small
security fixes to widely used packages: the count says "huge" while the actual
risk is small.

- **Covers:** blast radius, per-platform split, merge lanes by impact.
- **Missing:** impact inside a library at function level, value, duplicates,
  stacks, review order.
- **Borrow:**
  - bucketed labels (ranges, not raw counts);
  - separate lanes by impact;
  - the lesson from the criticism: blast radius alone overstates the risk of
    small, well-tested changes to widely used code, so combine it with change
    size and test coverage.

The key difference from Candle: Nix gets its dependency graph for free. For a
Rust library, building that graph (crate -> module -> function -> model) is the
main engineering work.

Sources:
- [rebuild label bucketing commit](https://code.ornl.gov/nix/nixpkgs/-/commit/8e47d9eee184fb4783dda7a2024c36eb0b310ce3)
- [eval workflow (mirror)](https://tangled.org/tjh.dev/nixpkgs/blob/staging/.github/workflows/eval.yml)
- [Tracking nixpkgs merged pull requests (SCaLE 2026)](https://www.socallinuxexpo.org/sites/default/files/2026-03/tracking-nixpkgs-merged-pull-requests.pdf)
- [PSA: staging-nixos](https://discourse.nixos.org/t/psa-new-branch-staging-nixos/70657)
- [Security fixes should bypass staging](https://discourse.nixos.org/t/security-fixes-should-bypass-staging-unbound-cve-batch-as-a-case-study/78147)

## Rust (rust-lang/rust)

**triagebot.** `triagebot.toml` defines labels applied automatically when a PR
touches listed paths (`trigger_files`), with `exclude_labels` to skip PRs that
already have one. `[assign.owners]` maps paths to reviewer teams. A `tidy`
check fails CI if a `trigger_files` path no longer exists, which keeps the
config honest as the code moves.

**bors rollups.** Approved PRs carry a rollup level: `always`, `maybe`, `iffy`
or `never`. Small, safe PRs get batched into one rollup PR that is tested and
merged together. Guidance for a good rollup: one or two `iffy`, a set of
`maybe`, and a large pile of `always`. Perf-sensitive PRs are marked
`rollup=never`, because mixing many changes muddies the perf signal. A failed
rollup is bisected to the offending PR, which is then unapproved.

**rustc-perf and crater.** Reviewers can request a benchmark run on a try
build; the bot posts a comparison against the parent commit and labels a
regression `perf-regression`. Crater builds and tests a compiler change (a
successful try build) against the crates.io ecosystem and some GitHub
repositories, which measures blast radius by experiment instead of by static
analysis.

- **Covers:** type (path labels), a fast lane for small PRs, perf evidence,
  measured blast radius.
- **Borrow:**
  - rollups as the model for a fast lane;
  - **perf PRs are never batched**, since they need isolated measurements.
    This applies directly to Candle's CPU-optimization PRs;
  - validating the config against the repository, as `tidy` does.

Sources:
- [Rust Forge: rollups](https://forge.rust-lang.org/release/rollups.html)
- [rollup=never/always guidance](https://internals.rust-lang.org/t/rollup-never-always-guidance/11827)
- [Rust Forge: triagebot autolabels](https://forge.rust-lang.org/triagebot/autolabels.html)
- [rust-lang/rust triagebot.toml](https://rust.googlesource.com/rust/+/HEAD/triagebot.toml)
- [tidy triagebot check](https://doc.rust-lang.org/nightly/nightly-rustc/src/tidy/triagebot.rs.html)
- [rustc-dev-guide: perf runs](https://rustc-dev-guide.rust-lang.org/tests/perf.html)
- [rustc-dev-guide: crater](https://rustc-dev-guide.rust-lang.org/tests/crater.html)

## Kubernetes (Prow)

**What it does.** Size labels by lines added and deleted, leaving out
generated files: `size/XS` under 10 through `size/XXL` at 1,000 or more.
`/kind`, `/area` and `/priority` commands set labels. Each directory can have
an OWNERS file listing its reviewers and approvers. An approver covers their
directory and those below it, and every changed file needs an approver before
the `approved` label is added. Tide merges when `lgtm` and `approved` are
present, no blocking label (such as `do-not-merge/hold` or `needs-rebase`) is,
and the required tests pass.

- **Covers:** size, type, approval scoped by path.
- **Borrow:**
  - size buckets;
  - directory-scoped approval as the model for "low-impact changes can be
    approved by more people".

Sources:
- [size plugin](https://github.com/kubernetes-sigs/prow/blob/main/pkg/plugins/size/size.go)
- [label plugin](https://github.com/kubernetes-sigs/prow/blob/main/pkg/plugins/label/label.go)
- [approve plugin](https://docs.prow.k8s.io/docs/components/plugins/approve/approvers/)
- [OWNERS files](https://www.kubernetes.dev/docs/guide/owners/)
- [Tide](https://docs.prow.k8s.io/docs/components/core/tide/)

## Linux kernel

**What it does.**

- `scripts/get_maintainer.pl` maps changed paths to maintainers using the
  `MAINTAINERS` file.
- The `Fixes: <sha> ("subject")` trailer names the commit that introduced a
  bug. It helps the stable team decide which stable versions need the fix
  (`Cc: stable@vger.kernel.org` is still the main route into stable), and it
  is direct data on which changes later needed fixing.
- Intel's 0-day kernel test robot runs performance tests on lab machines of
  several kinds, bisects regressions automatically, and emails each one with
  the percentage change and the commit that caused it.

- **Covers:** bugs raised, per-machine performance evidence.
- **Borrow:**
  - `Fixes:` trailers as cheap ground truth for tracing bugs to the change
    that caused them, before falling back to inference (SZZ, below);
  - per-machine regression reports as the shape of the machine-coverage output.

Sources:
- [Submitting patches](https://docs.kernel.org/process/submitting-patches.html)
- [Stable kernel rules](https://docs.kernel.org/process/stable-kernel-rules.html)
- [Intel: Linux kernel performance](https://www.intel.com/content/www/us/en/developer/topic-technology/open/linux-kernel-performance/overview.html)
- [An example 0-day report](https://lkml.iu.edu/hypermail/linux/kernel/2512.1/07906.html)

## llama.cpp

**What it does.** A labeler action tags PRs by the paths they touch: each
backend (Vulkan, CUDA, Apple Metal and others), and `ggml` for anything under
`ggml/`. The contributing guide asks for performance to be checked with
`llama-bench`, PRs that claim speedups conventionally include its tables, and
`scripts/compare-llama-bench.py` compares two commits.

- **Covers:** backend coverage, perf evidence in a consistent format.
- **Borrow:** backend labels as the machine-coverage axis; a standard benchmark
  output that tools can parse. This is the community closest to Candle's CPU
  performance work.

Sources:
- [labeler.yml](https://github.com/ggml-org/llama.cpp/blob/master/.github/labeler.yml)
- [CONTRIBUTING.md](https://github.com/ggml-org/llama.cpp/blob/master/CONTRIBUTING.md)
- [compare-llama-bench.py](https://github.com/ggml-org/llama.cpp/blob/master/scripts/compare-llama-bench.py)

## VS Code

**What it does.**

- When an issue is labeled `feature-request`, a bot moves it to the "Backlog
  Candidates" milestone and comments to explain the process.
- If it gets 20 upvotes within 60 days, it is promoted to "Backlog".
- An ML classifier assigns labels and assignees. Per-category confidence
  thresholds live in `.github/classifier.json`.
- The actions are published in `microsoft/vscode-github-triage-actions`, and
  many are not VS Code-specific.

- **Covers:** votes used as a gate with a time window; automatic labeling.
- **Borrow:**
  - votes decide whether an item gets attention, not the review order;
  - only auto-label when confidence is above a per-category threshold.

Sources:
- [Automated Issue Triaging](https://www.github.com/microsoft/vscode/wiki/Automated-Issue-Triaging)
- [vscode-github-triage-actions](https://www.github.com/microsoft/vscode-github-triage-actions)

## GitHub itself

**What it does.**

- **Duplicate detection (public preview, June 2026):** while an issue is being
  filed, up to three possible duplicates appear inline. It is for issues only,
  at creation time, so it doesn't cluster existing PRs.
- **Issue fields (generally available, July 2026):** structured metadata on
  issues, configured per organization. That makes them unusable on a
  repository whose organization you don't control.
- **Projects v2:** custom fields (text, number, single-select, iteration).
  Projects accept issues and PRs from other organizations through the
  `addProjectV2ItemById` GraphQL mutation. Automating a project needs a
  personal access token or GitHub App token; the default Actions
  `GITHUB_TOKEN` can't access projects.
- **Reactions:** search can sort by +1 count (`sort:reactions-+1-desc`).

- **Borrow:** a Projects v2 board on your own account as the GitHub-native
  display, with custom fields for Type, Risk, Value, Cluster, Stack and
  Machines.

Sources:
- [Detecting duplicate issues (preview)](https://github.blog/changelog/2026-06-18-duplicate-detection-and-issue-fields-mcp-support-for-github-issues)
- [Issue fields GA](https://github.blog/changelog/2026-07-02-issue-fields-are-now-generally-available)
- [Adding items to your project](https://docs.github.com/en/enterprise-server@3.18/issues/planning-and-tracking-with-projects/managing-items-in-your-project/adding-items-to-your-project)
- [Projects: cross-org items (Feb 2023)](https://github.blog/changelog/2023-02-23-github-issues-projects-february-23rd-update)
- [Automating Projects using Actions](https://docs.github.com/en/issues/planning-and-tracking-with-projects/automating-your-project/automating-projects-using-actions)

## Commercial tools

**gitStream (LinearB).** Rules live in a `.cm` file. It can split PRs into
risk tiers and auto-approve low-risk categories (docs, dependency bumps, test
additions), and it labels PRs with an estimated review time from an ML model
(`"{{ calc.etr }} min review"`).

**CodeScene.** Hotspots (frequently changed code, ranked by low code health)
and change coupling (files changed in the same commit, by the same developer
within a time window, or under the same ticket).

**Graphite, Aviator.** Tooling for stacked PRs (Graphite's `gt` CLI,
Aviator's open-source `av` CLI), each with a merge queue.

- **Borrow:**
  - estimated review time as a reviewer-friendly way to present size;
  - auto-approvable categories;
  - hotspot history as an input to risk.

Sources:
- [linear-b/gitstream](https://github.com/linear-b/gitstream)
- [estimated review time labels](https://linearb.io/blog/how-to-add-estimated-review-time)
- [CodeScene: hotspots](https://codescene.io/docs/guides/technical/hotspots.html)
- [CodeScene: change coupling](https://codescene.io/docs/guides/technical/change-coupling.html)
- [Graphite CLI](https://graphite.com/docs/cli-quick-start)
- [Aviator CLI](https://docs.aviator.co/aviator-cli)

## Research

**PRioritizer** (van der Veen, Gousios, Zaidman, MSR 2015). A "priority inbox"
for pull requests. It used a model trained on the heuristics maintainers apply
by hand, plus pairwise conflict detection between PRs and sorting by size. In
its user study, people wanted to understand *why* a PR ranked where it did.

- **Borrow:** explainability. Show the risk, value and coverage components
  separately, never one opaque number.

**SZZ** (Sliwerski, Zimmermann, Zeller, *When do changes induce fixes?*, MSR
2005). Finds fix commits by linking commit messages to bug reports, then runs
blame (`cvs annotate` at the time) on the lines each fix changed or deleted,
discarding candidates committed after the bug was reported. It has many later
refinements.

- **Borrow:** measured regression rate per area and type, used to calibrate
  risk weights instead of guessing them.

**Review size** (SmartBear's study of code review at Cisco, Cohen, *Best
Kept Secrets of Peer Code Review*, 2006). From 2,500 reviews, SmartBear
recommends reviewing under 200 lines at a time and no more than 400, at under
300 lines an hour (defect detection drops sharply above 500), for under 60
minutes and no more than 90.

- **Borrow:** a size past which a change is too large for one review (400
  effective lines).

**Not covered here:** the literature on detecting duplicate pull requests
on GitHub (for example, the MSR 2018 dataset of duplicate pull requests).

Sources:
- [Automatically Prioritizing Pull Requests](https://flosshub.org/node/1764)
- [TU Delft record](https://pure.tudelft.nl/portal/en/publications/automatically-prioritizing-pull-requests(23c6619a-b974-466f-befb-3dd67d2168ea).html)
- [SZZ paper (authors' copy)](https://www.st.cs.uni-saarland.de/papers/msr2005/msr2005.pdf)
- [SmartBear: best practices for peer code review](https://smartbear.com/learn/code-review/best-practices-for-peer-code-review/)

---

## Why not just +1 like Reddit?

GitHub already supports this: thumbs-up reactions, sortable in search. On Candle
(numbers in [the Candle snapshot](candle-snapshot-2026-11-25.md)):

- The top open issues are AMD support (60 thumbs-up), WebGPU (37) and Vulkan (35).
- The top open PR is DeepSeek V3/R1 (16). No other open PR has more than 3.
- **388 of the 468 open PRs have zero reactions.**

Votes alone don't solve the problem:

1. **Votes measure demand, not cost.** The three most-voted issues are all new
   backends, which are the riskiest and largest reviews in the repo. Reddit
   ranking works because reading a post is free. Merging costs reviewer time,
   plus maintenance forever.
2. **People vote on features (issues), not implementations (PRs).** Votes
   can't order the PR queue, and the PR queue is where maintainers are stuck.
3. **Votes get split across duplicates.** The 35 votes on Vulkan issue #1810
   don't reach the Vulkan PR (#4110) or the other two Vulkan issues (#3272,
   #3985). AMD's 60 votes don't reach the two ROCm PRs (#3424, #3801).
4. **Old items pile up votes.** Every top issue dates from 2023-2024.

**Conclusion:** reactions are a free input to the value score, not a
replacement for it. Once the work graph links issues to the PRs that fix them,
votes can flow through those links, with decay for age. VS Code uses votes the
right way: as a gate on which requests get attention.

## Semantic zoom

Added 2026-12-24, for [semantic-zoom.md](../semantic-zoom.md).

- **StretchText** (Nelson, 1967) and **Pad++** (Bederson, 1994): text that
  expands in place under a throttle, and objects that show a title, then a
  summary, then the whole as they grow. The idea.
- **Telescopic text** (`jackyzha0/telescopic-text`, TypeScript, MIT):
  nested hand-written expansions opened by click. No morph, no generation.
- **The Someday journal demo** (Hasic, 2025-09): a timeline pinched like a
  photo, each level morphing into the next with shared words as anchors.
  The interaction to copy; the anchors work because each level's words
  appear in order in the next.
- **Semantic zoom patents** (Microsoft, 2011 onward): a swap threshold
  where the representation changes and a snap threshold where the view
  settles. The same shape as integer rest levels with a spring.
- **Deletion-based sentence compression** (Filippova and Altun, 2013;
  Google's 250k-pair corpus): a shorter text made from a longer one by
  deleting words, learned as token keep-or-drop. The shape of the gist, and
  the training data for a small local model later.
- **Length ladders** (LCFO: summaries at 20, 10 and 5 percent of a
  document) and **LLM extractive summaries** (LaMSUM, by voting over
  sentence picks): neither enforces nesting between levels. We get it by
  construction and check it.
- **Rust crates**: `similar` (word-level Myers diff) covers the alignment,
  which is also forty lines by hand; `scirs2-text` and `aprender-core`
  rank sentences by TextRank, which a model makes unnecessary; `shimr`
  morphs text for terminal UIs. None does summary ladders or
  word-anchored morphs. On the web, Motion's `layoutId` and the text-morph
  components built on it morph letters between short words on a state
  change; none tracks a continuous gesture or aligns sentences.
