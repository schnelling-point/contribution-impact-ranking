# contribution-impact-ranking

Ranks the open pull requests of a Rust repository on GitHub by impact, and
links them to the issues they fix, so maintainers can review in order of risk
and value rather than age.

For each open pull request it works out:

- **Reach.** Which end points a pull request adds or edits, and which others
  depend on the code it edits. In Candle the end points are models, backends
  and examples, and one depends on a change when its code refers to what
  changed, directly or through other code. The end points a pull request edits, plus those that
  depend on them, are its blast radius. Reach shows how far a mistake could
  spread, but it doesn't set the lane.
- **Value.** Thumbs-up reactions on the pull request and on the open issues
  it fixes. A target can also say which pull requests are fixes, by their
  titles, and how serious each fix is: wrong results, breakage, error
  handling or minor. What a description says about speed, the hardware it
  was tested on, benchmarks and tests is shown as the author's claim; it
  doesn't change the order.
- **Relations to other open work.** Duplicates, pull requests that edit the
  same functions or types, merge conflicts between open pull
  requests, stacked series, the issues each one fixes, and repeated code
  that one replaces with a shared version while others edit or add copies.
- **Unclaimed issues.** The open issues that no open pull request claims,
  the most wanted first, with the pull requests that mention them and the
  issues their titles are like. A pull request claims an issue by naming it
  in its title, or by saying it fixes it in its description or commits,
  which GitHub's own search for issues without a pull request misses; a
  mention only in the description leaves the issue unclaimed. An issue quiet for a year or more
  with no thumbs-up that is a question, has no comments, or was opened by
  an account that is gone is tagged "may close", with a toggle to see only
  those, so the backlog's dead weight is a quick pass.
- **May close.** Open pull requests that look done already, the same work
  as an earlier one, abandoned (not a fix, quiet a year, conflicting, no
  votes), or
  unrequested and left (not a fix, no votes or issue, quiet six months),
  each under the strongest reason, or in the way of a plan: a target lists
  the issues that set out a larger change, and a small patch to one model's
  copy of what a plan shares is better done once. A fix is never listed
  for being quiet or in a plan's way; a redesign's fixes are shown as
  still wanted, beside what its maintainer said.
- **Review order.** Each pull request goes into a lane by a risk tier based
  on what it edits: fast, standard or careful, plus a waiting lane for drafts
  and blocked work. Within a lane,
  the order is a score of votes, conflicts with other open work and
  duplicated code removed, divided by estimated review time. A target can
  put fixes first: those at least as serious as a level it sets come
  before the rest of their lane, with their score weighted by severity and
  blast radius, so a fix to code that most of the project uses comes
  early. Base pull requests come before the ones stacked on them.

The result is a static HTML page, with CSV and JSON alongside. It opens on
what to review first in each lane and why, with each lane's merge plan
beside it; the details, the graphs and a "How to read this page" section
are a click away. Reports for the current targets are rebuilt daily:
<https://schnelling-point.github.io/contribution-impact-ranking/>.

The project covers Rust repositories for machine learning with large
review backlogs. The current targets are
[huggingface/candle](https://github.com/huggingface/candle),
[huggingface/tokenizers](https://github.com/huggingface/tokenizers),
[huggingface/text-embeddings-inference](https://github.com/huggingface/text-embeddings-inference)
and [NVIDIA/hyperflare-inference](https://github.com/NVIDIA/hyperflare-inference);
safetensors, xet-core and hf-hub are planned (see
[the roadmap](docs/roadmap.md)). Everything specific to a repository lives in its TOML file under
`targets/`; the code has no knowledge of any particular project.

## Requirements

- Rust 1.89 or later
- git 2.38 or later, for `git merge-tree --write-tree`
- A GitHub token in `GITHUB_TOKEN`, or a GitHub CLI login (`gh auth login`)
- A local clone of the target repository
- Docker, only for `together --sandbox`

## Quick start

```sh
git clone https://github.com/huggingface/candle ../candle
cargo run --release -- snapshot --target targets/huggingface-candle.toml
cargo run --release -- report --target targets/huggingface-candle.toml \
    --repo ../candle --rev origin/main
```

`snapshot` stores the open issues and pull requests in a SQLite file under
`data/`; later runs fetch only what changed. `report` fetches each pull
request's head into a separate work clone under `data/` (never into your
clone), then writes `index.html`, `report.csv`, `unclaimed.csv` and `report.json` to
`data/huggingface-candle-report/`. The page needs no server. The first run
of each is slow; later runs are incremental.

## Commands

| Command | What it does |
|---|---|
| `check-config` | Validate a target's TOML against a revision of the clone |
| `snapshot` | Create or update the local snapshot of open issues and pull requests |
| `ladders` | Write each open item's line and gist, the written rungs of the page's zoom, through the `llm-labeling` runner into `ladders/<owner>-<name>.jsonl` |
| `analyze` | Print types, reach, stacks and overlaps for pull requests in the snapshot |
| `report` | Write the HTML page, CSV and JSON |
| `related` | List the open work a branch or pull request relates to |
| `together` | Choose a set of pull requests that merge cleanly together, and optionally build it |
| `count` | Record the day's backlog counts in a history CSV, and its review order beside it |
| `outcomes` | Score the kept review orders against what was then merged or closed, and other weights against the kept ones |
| `sync-project` | Mirror the ranking onto a GitHub Projects board |
| `targets`, `site` | Used by the daily workflow to build the multi-target site |
| `record-fixtures`, `record-facts` | Record test fixtures |

`cargo run -- <command> --help` lists the options.

### Before opening a pull request

`related` checks a branch as if it were already a pull request. It lists the
open pull requests it is stacked on, duplicates, conflicts with, or changes
the same code as, with the evidence for each, and shows where the report
would rank it. `--json` gives machine-readable output.

```sh
cargo run --release -- related --target targets/huggingface-candle.toml \
    --repo ../candle --rev origin/main
```

### Merging several at once

`together` takes the top pull requests of a lane (or a topic, or a list of
numbers) and picks the most valuable subset that merges without conflicts,
including whatever each one is stacked on. It explains why each of the
others was left out and which open pull requests will need a rebase.

```sh
cargo run --release -- together --target targets/huggingface-candle.toml \
    --repo ../candle --rev origin/main --lane fast
```

With `--branch NAME` it creates the merge as a branch in the clone, one merge
commit per pull request. With `--build` it also runs the target's build and
test steps on that branch, bisects to find any pull request whose merge
breaks them, and drops it.

**`--build` runs the pull requests' code.** Use it only on code you trust,
or add `--sandbox`, which runs every step in a fresh Docker container with
no capabilities, no access to the host beyond the checkout, and no network
unless the target's config allows it.

## Adding a target

Add a TOML file to `targets/`. It names the repository and branch, the end
points that reach is counted in (Candle's models, backends and
examples), path rules for change types, topics, lane settings, ranking
weights, and optionally the rules for fixes and the hardware names that
descriptions are searched for. Candle's file is a commented example.
Validate a new one with:

```sh
cargo run -- check-config targets/<owner>-<name>.toml --repo <clone> --rev origin/main
```

## Daily report

`.github/workflows/report.yml` runs once a day for every TOML file in
`targets/`. It updates each target's snapshot (cached between runs), writes
its report, commits the day's counts to `history/<owner>-<name>.csv` and
its review order to `history/<owner>-<name>/<date>.csv` (scoring the
orders kept so far in the run's summary), and syncs the
target's project board if it has one (using the `PROJECT_TOKEN` secret). If the repository variable `PAGES` is `true`, it publishes all the
reports to GitHub Pages. For targets with a `[fork.sandbox]`, it also builds
each lane's merge plan in a sandbox and shows the results on the page. For
targets with a `[fork] repository`, it then publishes that fork's branch:
the revision with the built sets merged in, one merge commit per pull
request, remade each day (using the `FORK_TOKEN` secret, a token that can
push only to the forks). The
page's lines and gists come from `ladders/<owner>-<name>.jsonl`, written by
a local `ladders` run and committed; the workflow reads the file and
generates nothing, and the page marks each title that stands in for a line
not yet written, so a run of `ladders` is due when marks appear.

## Why

On 2026-11-25 Candle had 468 open pull requests and 547 open issues. A few
queries showed:

- Five open pull requests add backward passes to overlapping sets of fused
  ops (`rms_norm`, `layer_norm`, `softmax_last_dim`) in the same file,
  `candle-nn/src/ops.rs`. The related issue, #2168, is still open.
- One 2,770-line pull request (#3668) is mostly four other open pull
  requests: 18 of its 26 commits come from them.
- 388 of the 468 open pull requests have no reactions at all, so voting
  alone can't order the review queue.
- About half of Candle's 123 models refer to `rms_norm`, while a one-file
  RoPE change in `quantized_qwen3.rs` (#3666) reaches one model. Line counts
  don't show that difference.

Some of these are the author's own pull requests: the stacked series #3664
to #3668, and #4059, one of the five backward-pass pull requests.

## Documents

| Document | Contents |
|---|---|
| [docs/design.md](docs/design.md) | The model, scoring, review order and architecture |
| [docs/roadmap.md](docs/roadmap.md) | Planned work: Hugging Face's Rust repositories, forks, benchmarks |
| [docs/research/prior-art.md](docs/research/prior-art.md) | How nixpkgs, Rust, Kubernetes, Linux, llama.cpp, VS Code and others handle review backlogs |
| [docs/research/candle-snapshot-2026-11-25.md](docs/research/candle-snapshot-2026-11-25.md) | Evidence from Candle's open backlog: duplicate clusters, stacks, reach, votes |

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or
[MIT license](LICENSE-MIT), at your option.
