# Roadmap

What is planned, roughly in order. What the tool does now is in
[design.md](design.md).

The tool reports on Candle and Mathlib. The plans widen it in steps: more
of Mathlib, then Lean's own issues; forks built from the report's merge
plans; Python and the rest of Hugging Face, then PyTorch; benchmark
evidence; calibrating risk against the bugs that merged changes turn out to
have; a GitHub App that a target's maintainers could install; and, further
off, sources other than GitHub, such as the Linux kernel's mailing lists.

## Lean

Mathlib is already a target (see [design.md](design.md#target-config)).
The next steps for Lean are more of Mathlib, then lean4's issues, then
Batteries.

### Mathlib

These are proposals:

1. *Module-system reach.* Mathlib uses Lean's module system: files start
   with `module` and `public import`, and the cache ships public and
   private `.olean` files separately. A change that leaves a module's
   public interface alone shouldn't make its importers rebuild, and a plain
   `import` isn't re-exported, so reaching through one would stop after
   one step. At present every change counts its whole import closure,
   which overstates its blast radius.
2. *Statement or proof.* Nothing depends on how a theorem was proved, so a
   change to a proof would reach nothing and would suit the fast lane. A
   change to a statement or type would reach every declaration whose
   statement uses it. A change to a definition's body reaches whatever
   unfolds it, which the text can't show, so it would count like a
   statement. A new `@[simp]` lemma, instance, notation or tactic can
   affect any later `simp` call or elaboration, and would go to the
   careful lane. The declaration scanner already finds each declaration's
   span, and, for a declaration without a name, where its header ends. The
   split would find where each statement ends in the same way: at the
   first top-level `:=`, `|` or `where`.
3. *Declaration graph (L3).* Mathlib's cache includes an `.ilean` file for
   every module, recording where each name is used, and `lake exe cache
   get` downloads them without building. Placing each use inside a
   declaration's span would give declaration-to-declaration edges, each
   tagged by whether the use falls in the statement or the proof. That
   would be Lean's equivalent of the Rust item graph, and exact.
4. *Conflicts git can't see.* Two pull requests that add the same full
   name in different files merge cleanly and then fail to build. So does
   one that renames, removes or restates a declaration while another adds
   a use of it. A new `@[simp]` lemma or instance upstream of another pull
   request's proofs would be worth flagging too. These checks would also
   predict build failures in merge plans before anything is built.
5. *Issues linked to code.* Lean names are fully qualified, so names in
   backticks in issues and pull requests could be matched against the
   declaration index. That would link issues to declarations, and through
   them to modules, areas and reach; find duplicate issues; and show when
   a pull request touches what an issue names, even without "Fixes #N".
6. *Value besides votes:* the pull requests a change unblocks, technical
   debt it removes (Mathlib's technical-debt report already counts uses of
   `erw`, porting and adaptation notes, and `maxHeartbeats` changes, among
   others), and import edges it removes. Votes are rare on Mathlib's pull
   requests, so until one of these is added, the order runs on conflicts
   and review time.

### Lean's issues

lean4 takes pull requests only from the Lean FRO and a small set of
regular contributors, so its issues are where outside help counts. Other
pull requests are closed automatically, and its guide asks for an issue
instead. Most of its open issues are labeled `bug` or `RFC`,
and most have a priority (`P-high`, `P-medium` or `P-low`). Its bug
template asks for a minimal example that doesn't depend on Mathlib or
Batteries, tested on the latest nightly, and asks readers to add a
thumbs-up to the issues that matter to them. Unlike pull requests, many of
its issues have reactions. For each open issue, the report would say:

- **Whether it still happens, and whether a fix works.** Each bug's Lean
  code blocks would run on the latest release and nightly toolchains
  (`elan`), and on each fix branch of a fork. Each would run in a sandbox
  (no network, its own directory, limits on time and memory), since an
  example can run anything through `#eval`. A fix branch would be named
  after its issue (`fix/4321`) and read as `related` reads a branch. Its
  commits wouldn't name the issue, because GitHub would show each push of
  such a commit on the issue's timeline. A branch would be built into a
  toolchain once per head and linked with `elan toolchain link`, and each
  result cached by the example and the toolchain's commit. The results
  would say what to do: passing on nightly, the issue may already be
  fixed, which a contributor can confirm on the issue; failing on nightly
  and passing on a branch, there is a fix to offer; failing on both, it is
  still open. Every runnable example would also run on every branch, so a
  branch that changes another issue's result would show it: a duplicate it
  also fixes, or a regression. Nothing would be posted automatically: a
  contributor would check each result and comment once, with the nightly
  it fails on, the cause, and the branch and its test.
- For each fix branch, what `related` says of it against lean4's open
  pull requests: the FRO's work it conflicts with or changes the same
  declarations as, and its lane and risk, where a change to the kernel
  (`src/kernel`) is careful. A branch that adds no test would say so, and
  the tests it adds would run on nightly too, where they should fail.
- Its duplicates among the issues, by title and by the declarations,
  tactics and options it names.
- The open or merged pull requests that fix it.
- Its place in an order by votes, with its priority label.

That order is the maintainers'. A contributor looking for something to fix
needs another: the issues where an outside fix is worth most. An issue
would be a candidate when it is a bug whose example runs on its own and
still fails on nightly, no open pull request closes it, no fix branch
exists for it, and it is labeled `P-medium` or `P-low`, so the FRO may not
plan to work on it. `P-high` issues are left to the FRO, and an untriaged
issue waits for its label. Candidates would go by `(1 + votes)^a x w`,
where votes include its duplicates' thumbs-up, `a` is `[issues] votes` and
`w` is its label's weight in `[issues] priority`:

```toml
[issues]         # issues to fix go by (1 + votes)^a x w
votes = 1        # a
priority = { "P-medium" = 1.0, "P-low" = 0.5 }   # w, a weight per label
```

`P-medium` would weigh more than `P-low`, as the guide says an outside
fix's priority generally follows the label. A contributor would take
candidates from the top, and an issue would leave the list once a branch
fixes it.

**Batteries** would then need only a new TOML file.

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

For Lean, a fork would offer more. lean4 doesn't take pull requests from
most outside contributors, so a fork is the only place their fixes can be
merged. That fork would be a target of its own: outside contributors
would open pull requests against it, the report would rank them, and each
fix would carry its evidence (Lean's tests passing, and Mathlib building
against it) for the issue to link to. Switching toolchains costs users more
than using a fork of a Rust crate (Mathlib's prebuilt cache is built for
the official toolchain), so such a fork would be for contributors, and for
the FRO as a source of tested fixes, rather than for users.

Building a set already tests the ranking: a chosen pull request that
doesn't compile on the revision, or fails its tests, is one the ranking
got wrong. The steps that remain are:

1. **Failures count.** A pull request whose merge fails a step the
   revision passes would break a check that names the step and quotes the
   output, and its place would drop.
2. **Outcomes.** Each day's sets would be kept and scored against what the
   maintainers then merge or close, beside simple orders such as oldest
   first or most reactions.
3. **Publishing.** The daily workflow would push the branch to the fork
   named in `[fork]`, with a token that can push only there, and the page
   would say what the fork contains, what is left out and how its build
   went:

   ```toml
   [fork]
   repository = "owner/lean4"   # the fork to publish to
   branch = "next"              # the branch a plan is pushed to
   fixes = "fix/{issue}"        # fix branches, one per issue
   ```

4. **A fork's set.** The first few of several lanes, or pull requests
   chosen in the config.
5. **Lean's fork**, as a target of its own.

## Python and PyTorch

Hugging Face's large backlogs are Python (transformers, datasets, lerobot
and diffusers each had 650 to 800 open pull requests in November 2026), so
Python matters more than the next Rust repository.

1. **tokenizers first.** It is Rust, so it would test whether the config
   schema generalizes without new code. Its Python, Node and WASM bindings
   live in the same repository, which would make it a first test of
   mixed-language end points.
2. **transformers next.** It has the largest pull request backlog, and its
   layout (`src/transformers/models/*`, one directory per model) matches
   Candle's model end points. It would need a Python code graph
   (tree-sitter for L2, and `scip-python`, still to be evaluated, for L3),
   with the import graph as L1. It would also need handling for generated
   code: `modeling_*.py` files are generated from `modular_*.py`, and
   `# Copied from` blocks are kept in sync by a script, so one logical
   change is spread across many files. The generated side would weigh 0
   and reach would be attributed to the source. This needs checking
   against a snapshot before it is designed.
3. **diffusers, then PyTorch, then lerobot and datasets.** Each would get
   a snapshot like Candle's first, so its fixtures exist before its config.
   PyTorch would be scoped to one backend: MPS alone is about Candle's
   size. It would need stacks made with `ghstack`, whose pull requests
   share no commits (each one's base tree is the head tree of the one below
   it), diffs from the base commit, and a filter by path. Its reverts, each
   with a reason and a class, are the best ground truth found for
   [calibrating risk](#calibrating-risk-against-bugs-raised).

For Rust, level L3 of the [code graph](design.md#the-code-graph) would read
rust-analyzer's SCIP index, which records what each name refers to, in
place of the approximate references found with `syn`.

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

## A GitHub App

Stage 2 of the [GitHub integration](design.md#github-integration) would be
an opt-in GitHub App, installed by a target's maintainers. It would keep
one comment on each pull request up to date (reach, overlaps, stack,
coverage gaps, checks), and add labels and a check run. It would need a
webhook endpoint; in Rust that would be an `axum` service. GitHub renders
Mermaid diagrams in comments, so the comment could show a pull request's
own stack and overlaps as a small graph.

## LLM use

An LLM would be optional, and used last:

- only where rules can't decide: ambiguous types, performance claims
  written as prose, one-paragraph cluster summaries;
- called over HTTP from Rust, with the provider chosen later;
- results cached by item and head SHA, so a pull request is processed
  again only when it changes;
- every LLM-derived field marked as such in the output.

## Other sources such as the Linux kernel

Nothing GitHub-specific leaves the `github` module, so that other sources
could be added. The Linux kernel would be the hardest test of working from
outside, and is the furthest from Candle's shape:

- **No pull requests.** The kernel's GitHub repository is a mirror: it has
  no issues and takes no pull requests. Patches go to mailing lists,
  archived on lore.kernel.org and tracked per subsystem in patchwork. A
  patch series would become an `Item` of kind `change`, with the cover
  letter's Message-ID as its id.
- **Versions instead of force-pushes.** A resent series (v2, v3) replaces
  the previous one, and `patch-id` would link versions as it links rebased
  commits.
- **End points from `MAINTAINERS`.** Its `F:` patterns map paths to
  subsystems, so the target config could be generated. Architectures
  (`arch/*`) would be the machine axis.
- **Reach depends on the build config.** Whether code is compiled depends
  on Kconfig, so reach would need a set of reference configs. For L3,
  `scip-clang`, still to be evaluated, indexes from
  `compile_commands.json`.
- **Ground truth for bugs raised.** `Fixes:` trailers are standard, so
  calibrating risk would have years of declared regressions to work from.
- **Scale.** Far more traffic than any GitHub target, so ingest would have
  to be incremental from the first run.
