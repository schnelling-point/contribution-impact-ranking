# Design

How the tool models a repository's open work, and how it scores and
orders it. The evidence behind the choices is in
[prior art](research/prior-art.md) and the
[Candle backlog snapshot](research/candle-snapshot-2026-11-25.md).
Planned work is in [roadmap.md](roadmap.md).

## Principles

1. **Impact is both risk and value.** A change to code that 58 models use
   is risky to review, and valuable if it makes all 58 faster. The report
   shows both and never blends them into one number: risk picks the lane,
   and a score orders the work within it.
2. **Explain every ranking.** PRioritizer's users wanted to know why a pull
   request ranked where it did. Every score is shown with its parts and the
   evidence behind them: which functions, which models, which other pull
   requests.
3. **Read-only.** The tool works on repositories it doesn't maintain, from
   public data and a local clone. Nothing needs to be installed on the
   target.
4. **Deterministic first, LLM last.** Paths, commits, diffs and code
   references give reproducible results. An LLM would only handle what
   those can't, such as performance claims written as prose (see the
   [roadmap](roadmap.md#llm-use)). None is used yet.
5. **Repository knowledge lives in config.** Each target has a TOML file,
   and the code knows nothing about any particular project.
6. **One Rust binary**, with no server.

## Inputs

| Source | Data |
|---|---|
| GitHub GraphQL API | Pull requests and issues: title, body, author, dates, state, labels, reactions, comment counts and closing-issue references. For pull requests, also the files changed, the commits, and the head and base branches. GitHub lists at most 250 commits per pull request, so the true count is kept too |
| A local clone of the target | The code at the revision being compared with, for the code graph. Pull request heads are fetched into the tool's own work clone beside the snapshot, which borrows the local clone's objects, and each pull request's commits and diff, with rename detection, are read there |
| Pull request text | `Fixes #N` and similar references |
| The target's TOML | End points, change types, topics, machines, size and risk settings, ranking weights, build steps |

**Incremental sync.** For pull requests and for issues, the snapshot keeps
a watermark: the latest `updatedAt` it has seen. A later run lists items in
every state, most recently updated first, and stops at the first one older
than the watermark. So it fetches only what changed, including items that
have since closed or merged. The watermark is the latest update actually
seen, not the time of the run, so an item updated during a run is picked up
next time instead of being missed. GitHub's listing cursors hold the last
item's sort key rather than a position, so items that change during a run
can't make the listing skip or repeat others.

`snapshot --full` lists every open item again, rechecks tracked items that
have left the open list, and drops those GitHub no longer has (deleted,
transferred or turned into discussions), which incremental runs can't see.
It keeps the old watermark, because listing only open items misses updates
to items that had already closed. The daily workflow runs it once a week.
It also catches votes the incremental sync might miss, since GitHub doesn't
document whether a new reaction changes an item's `updatedAt`.

Every run also fetches, by number, any closed issue that GitHub lists as
closed by an open pull request, because fixing an issue that is already
closed is one of the checks. Issues named only in the text aren't fetched,
since the number may belong to a pull request.

## The code graph

The code graph answers the question: if this code changes, what depends on
it? It is built in levels, each replacing the guesses of the level below
with facts.

| Level | Source |
|---|---|
| L0 | Path rules from the TOML (`candle-transformers/src/models/*` is a model) |
| L1 | The crate graph, from each `Cargo.toml` |
| L2 | Items (functions, methods, types, macro calls) parsed with `syn`, and what each one's code refers to (approximate) |
| L3 (planned) | rust-analyzer's SCIP index |

**End points** are the units the TOML declares as meaningful: Candle's
models, examples and backends. A pull request *adds*
and *edits* the end points its files are in, and *reaches* the end points
whose code depends, directly or through other code, on code it edits. Its
**reach** is all of these. Its **blast radius** is the end points it edits
that the revision still has, plus those it reaches, counted per kind
against all of that kind's end points, for example "models 58/123,
backends 2/6". The page's Reach column shows the end points a pull request
adds (+) and edits (~), then its blast radius. Each reached end point comes
with the chain of references that leads to it, such as "`Block::forward`
uses `LayerNorm::forward`, which uses `layer_norm`". An end point that
contains one of the pull request's own files counts as edited, not
reached.

### Rust

`codegraph` reads every Rust file and `Cargo.toml` at the revision; nothing
is built. The crates come from the manifests, by path or through
`[workspace.dependencies]`. Each item records the paths, method calls and
macros in its code and the types its signature names. A path is resolved
roughly as the compiler would: in its own file, through its imports, then
as a crate, a module or a re-export, and finally as the only item of that
name in the crate. A method call doesn't say what type it is called on, so
it refers to every method of that name on the types in scope. Those are the
types the item mentions, the types of its own type's fields, the types
mentioned by the signatures of the code it calls, what a type alias stands
for, and the traits all of these implement. A trait method called through
generic code (`xs.apply(&self.fc)`) refers to each in-scope type's impl.

A change reaches the end points of other files whose items refer, directly
or indirectly, to the items it edits. Reaching stops at a type's or
trait's declaration, because code that holds or names a type doesn't run
its code.

A hand check in December 2026 of 15 pull requests across the range of
reach found 81 of 85 links in their chains to be real. Known misses are
blanket impls (`impl<M: Module> ModuleT for M`) and values whose type no
signature states. The end points a pull request reaches don't affect its
risk tier, which goes by what it edits: a change to core code reaches
nearly every model, so a blast radius is close to all-or-nothing and a
weight can't tune it.

## The work graph

Nodes are pull requests and issues. Edges:

| Edge | Found by |
|---|---|
| `fixes` | GitHub's closing references, and the text of the title, body and commit subjects: a fixing word (fix, close, resolve, address, toward, part of, implement, requested) before an issue number in the same sentence, unless a nearby negation says otherwise; such a word in a heading or label over a list of references; or an issue number in the title. On Candle, the text alone finds all of GitHub's closing references, and a few dozen more links to open issues, nearly all of them right |
| `stacked-on` | Pull request B contains A's commits, matched by SHA or by `git patch-id` (which survives rebases), and has commits of its own. A base often gains commits after a stacked branch was cut, so B needs only half of A's commits, and at least two. Pull requests that each hold half of the other's commits only share history. A target can also declare stacks in descriptions (`[stacks] phrases`, such as `- [ ] depends on: #123`), unless the commits contradict the declaration |
| `overlaps` | Both change the same item: a Rust function, method, type or macro call. Pull requests that share commits aren't compared, and neither are a pull request and one it is stacked on. A shared item predicts merge conflicts where a shared file doesn't: of sampled Candle pairs that each merge cleanly onto the revision, about one in four that share an item conflict with each other, against one in twenty that share only a Rust file |
| `duplicates` | The same work done twice. Evidence: the same commits by SHA or patch ID, when neither is stacked on the other (commits of a base both are stacked on don't count); closing the same issue (#4079 and #4082 both close #4064); adding the same item (#3526 and #4059 both add `RmsNorm`'s `bwd`); making the same change to a file, compared line by line with each line's words sorted; or similar titles together with a rarely changed item that both change. Title similarity is IDF-weighted word overlap of at least 0.25, and an item is rare when at most 4 open pull requests change it; without the rare item, template titles such as "candle-onnx: Implement X operator" would all match |
| `series` | Connected groups of `stacked-on`. Author and branch names don't matter: several of Candle's stacks are built on another contributor's pull request |
| `supersedes` (planned) | A's changed items are a superset of B's, with tests at least as complete |

For overlaps and duplicates, a renamed file counts at both its old path and
its new one. So a pull request that moves `quantized_gemma3.rs` and adds
`clear_kv_cache` is compared with the pull requests that add the same
method in place.

**Clusters** are connected groups of duplicates. Overlaps don't join them:
through `Tensor::backward` alone, more than 20 of Candle's pull requests
would form one cluster. A cluster is a family of shared work rather than
one pull request and its duplicates. Candle's conv_transpose1d pair, #4079
and #4082, is in one that also contains #3836 and #4150, because #4082 makes
the same fix to the non-contiguous `conv1d` kernel as they do.

**Base branches.** A pull request is compared with the branch it merges
into. That is the branch it targets, or, for one that targets another open
pull request's branch, the branch that one merges into. Most merge into the
revision's branch (`[repository] branch`). The tip of any other branch,
such as a release line, is fetched on every run. A pull request on another
branch is compared, for facts, conflicts, stacks, duplicates and overlaps,
only with that branch and the pull requests on it. A backport, for example,
contains the commits of the change it backports, but is neither stacked on
it nor the same work.

## Scores

Each score is shown with its parts, and every weight is a setting in the
target's TOML.

**Effective size.** Lines changed, weighted by the class of their file. In
Candle's TOML, source counts 1, examples 0.5, tests and docs 0.25, and
generated or vendored code 0; a file in several classes takes the lowest
weight. A stacked pull request counts only its own commits: for each file,
the lines its commits change, but no more than its diff changes there,
because a long-lived branch that reworks a line would otherwise count it
each time. This takes #3668 from 2,538 effective lines to 338. The review
time is estimated from effective size, at 400 lines an hour on Candle, a
first guess.

**Risk tier.** Low, medium or high, with the reasons. *Shared source* is
source code outside every end point, code in an end point that other code
runs on (`[risk] depended_on`, Candle's backends), or code in a careful
file. A pull request has tests when it changes a file in the tests class or
a Rust item in a `tests` module. A stacked pull request is judged on its
own commits.

- *High:* changes a careful file (`[risk] careful`: autograd core, device
  dispatch, a backend's device layer), or edits at least a fraction
  (`[risk] wide`) of a kind's end points, and at least three. Renaming a
  file out of an end point counts as editing it.
- *Medium instead of high:* a small, well-tested fix to widely used code
  shouldn't be high risk only because of where it is, which is nixpkgs'
  complaint about its own labels. With tests and at most `[risk] small`
  effective lines of shared source, high becomes medium.
- *Low:* only adds end points (a new model and its registration); has only
  low-risk types (`[risk] low_types`, such as docs and infra) and at most
  `small` lines of shared source; or edits at most one end point and no
  shared source.
- *Medium:* everything else, with the reason: shared source, several end
  points, or an end point that other code runs on.

**Value.** The thumbs-up on the pull request plus those on the open issues
it fixes. A target with `[fixes]` also grades each fix by severity, and can
put serious fixes first, weighted by severity and blast radius (see
[Fixes and claims](#fixes-and-claims) and [Review order](#review-order)).
Planned:

- *Measured performance:* the sum over benchmark entries of speedup times
  the end points they reach. What each description says about speed is
  already read and shown ([claims](#fixes-and-claims)); a measurement
  would be shown beside it, not in its place.
- *Demand with age decay*, across duplicate issues. This needs the time of
  each reaction, which the snapshot doesn't fetch.
- *Unblocking:* the pull requests stacked on it and the issues it closes.

**Coverage** (planned). A matrix of the machines a pull request touches
against those with benchmark or test evidence. A gap is a machine that is
touched but not measured.

## Review order

1. **Lanes.** Each open pull request goes to a lane by its risk tier,
   following bors rollups and nixpkgs' `staging`:
   - *fast:* low risk, such as new models, infra and docs; can be reviewed
     in batches;
   - *standard:* medium risk;
   - *careful:* high risk, such as new backends, autograd core and
     dispatch;
   - *waiting:* not ready for review, whatever the risk. A target says what
     that means in `[lanes.waiting]`: drafts, or labels such as
     `awaiting-author`. Each row says why it
     waits. A target that sets nothing has no waiting lane, and its drafts
     go last in their lanes.

   Types listed in `[lanes] unbatched`, such as Candle's `cpu-perf`, never
   go to the fast lane, because performance changes need measurements of
   their own.
2. **Score.** Within a lane, pull requests are ordered by

   `(1 + votes)^a x (1 + conflicts)^b x (1 + copies replaced)^c / review hours^d`

   with the exponents set in `[rank]` (1 by default, 0 to 10). *Votes*
   includes those inherited from fixed issues. *Conflicts* counts the other
   open pull requests it conflicts with, so a small change that many others
   conflict with comes early: merging it settles what they share. *Copies
   replaced* counts the copies of repeated code it replaces with a shared
   version, so an extraction such as `masked_fill` (11 copies) comes early,
   since merging it leaves less code to keep in step. Adding 1 to each
   count keeps a pull request without votes from sinking to the bottom.
   Review time is at least a minute. `[rank] idle` (0 by default, which
   leaves it out) divides the score by `(1 + days since its last
   activity)^e`, counted to the snapshot, so a pull request someone is
   working on comes before one that has gone quiet. Ties go to the quicker
   review, then the older pull request; drafts go last.
3. **Fixes first.** A target with `[rank] fixes_first` puts the fixes at
   least that serious (see [Fixes and claims](#fixes-and-claims)) before
   every other pull request in their lane. Among themselves they are
   ordered by the score above times their severity's weight
   (`[rank.severity]`) times `(1 + blast radius)^r`, with `r` set by
   `[rank] radius`. The blast radius counts the end points of every kind
   that the fix edits or reaches, so a fix to code that most models use
   comes before a fix to one model. Fixes below that level, and every
   other pull request, follow in the order of step 2. Without
   `fixes_first` nothing changes, even if the target sets `[fixes]`.
   Candle puts fixes of breakage or worse first, weighs wrong results 8,
   breakage 4, error handling 2 and minor 1, and sets `radius = 1`. With
   0.5, #4094, which fixes the CPU matmul that nearly every model uses,
   still came after dozens of quicker fixes to one or two end points.
   Reach doesn't set the lane: risk still chooses it, and a fix's weight
   only orders the work within it.
4. **Stacks and clusters.** A pull request comes after the bases it is
   stacked on, so a valued head pulls its bases forward, and each base says
   which pull request it comes before. The members of a duplicate cluster
   follow its first member, so duplicate work is reviewed together, with
   the evidence a reviewer needs to choose between them. Both rules stay
   within the lane, and they apply after fixes are put first: a fix's
   bases come before it, and the other members of its cluster follow it,
   fixes or not.

Most pull requests on most targets have no votes (on Candle in late
November 2026, 388 of the 468 open pull requests had no reactions at all),
so the other factors decide most of each lane. Candle squares votes
(`votes = 2`): with an exponent of 1, one vote only doubles a score.

**Outcomes.** The daily run keeps each day's order
(`history/<slug>/<date>.csv`: every open pull request with its lane,
place and the facts its place came from) and the snapshot keeps the pull
requests that close, with when and whether they merged. `outcomes` scores
the kept orders against them: over every pair of a pull request merged
since and another one listed the same day, the share the order put the
merged one first (1 is perfect, 0.5 is chance), the same against the ones
closed without merging, and the merged ones in the first 10 and 25 places,
each for the kept order, for oldest first, newest activity first, most
votes first and smallest first, and for the kept rows reordered by the
score with other exponents (`--rank votes=1,hours=0.5`). Pairs are pooled
over the days, so a day with one merge doesn't count as much as a day
with ten. Merged pull requests are listed with where they stood each day,
so a weight change can be checked against real merges before it goes
live, instead of judged by eye.

**Conflicts** come from `git merge-tree`. Each open pull request is merged
onto the revision, or onto the branch it merges into. A pull request that
doesn't merge cleanly says so and counts no conflicts. One that merges
cleanly and changes nothing is already merged (see [Checks](#checks)), and
is in no pair. Pairs that both
merge cleanly and change a file in common are merged together, onto the
revision, only where the lines they change in such a file overlap or touch.
Git can only conflict there, so the other pairs are counted as clean
without being merged. On a large backlog most pairs that share a file
change lines apart, so few pairs need a merge. The
ranges come from a histogram diff with context, as git's merges use; a file
that is added, removed, renamed, binary or merged by a custom driver has no
ranges and is always merged. Two pull requests are not merged together if
one is stacked on the other. If they share commits otherwise, as two pull
requests stacked on one base do, each is merged as a merge of the revision
and its head, so the shared commits are in the merge base and only their
own work can conflict. This needs git 2.38; with an older git the report
warns and counts no conflicts. The merges' objects go to a temporary
directory, not the work clone.

**Caching.** A pull request's facts are kept from one revision to the next
when none of the new commits on the branch belong to it (so its merge base
is unchanged) and none of them change a manifest it read. Merges are cached
by git's version, the pull request's head and merge base, and what the
revision has at the paths the pull request touches: the content of each
file it changes; whether there is a directory, a file or nothing at each
directory above them; and the content of each directory it empties, since
git takes such a directory as renamed to where its files went. Git also
takes a path that the revision removes as renamed to whatever the revision
adds that is most like it, so when the revision lacks a path the pull
request's base has, the whole revision becomes part of the key. When the
revision moves on, only the pull requests whose paths it changed, and
their pairs, are merged again.

## Change types

Types describe the area a pull request touches, not its intent: "build
fix", "refactor" and "memory" aren't types. They come from rules in the
target's TOML, and a pull request can have several. Each type is a list of
rules and applies when any of them matches. A rule has one or more
conditions, which must all hold: changed files matching `paths` (`any` or
`all` of them, optionally only new or only existing files), `adds` (the
pull request adds an end point of a kind that the base tree lacks), and
`title` (a regular expression).

`adds` makes "a new model" and "a new backend" one rule each. It also
reports what else the pull request changes besides the addition and its
registration, which is how #3458 shows up as a model addition that also
edits Gemma 4.

Candle's types:

| Type | Rule |
|---|---|
| `model-add` | Adds a model; may also edit `models/mod.rs` to register it. Anything else is reported as also changed |
| `model-change` | Every file is an existing file under `candle-transformers/src/models/` or `candle-examples/examples/` |
| `backend` | Adds a `candle-core/src/*_backend` directory |
| `op-kernel` | Any file in `candle-core`'s ops, CPU code, backends or quantized code, the kernel crates, flash attention, or `candle-nn/src/ops.rs` |
| `cpu-perf` | Any CPU kernel file, and a title that claims a speedup (`1.9x`, `faster`, `optimize`, `tok/s`, or an arrow such as `1.7GB -> 0.6GB`). Types don't read bodies, since pull requests of every type quote benchmark numbers there; what a body says about speed is shown as a [claim](#fixes-and-claims) instead |
| `autograd-training` | `backprop.rs`, the optimizers or the variable map; or `backward` in the title, since backward passes for fused ops live in shared files such as `ops.rs` |
| `onnx` | Any file in `candle-onnx/` |
| `datasets` | Every file in `candle-datasets/` |
| `infra` | Every file in `.github/` or a `Cargo.toml`, or a `Cargo.toml` change titled as a bump |
| `docs` | Every file in `candle-book/` or a `*.md` |

About a fifth of Candle's open pull requests get no type. Nearly all are
small changes to core tensor code, `candle-nn` layers or example helpers,
and go to the standard lane.

## Fixes and claims

**Fixes.** Types describe the area a pull request touches; whether it
repairs something is a separate question, answered by `[fixes]`. A pull
request is a fix when its title matches `title` and not `title_not`, unless
every file it changes matches `outside` (Candle's tests, benchmarks, docs
and CI), since "Fix a typo in the book" doesn't fix the library. Only the
title counts: descriptions of features often mention the bugs they avoid.
Candle's rule takes "fix" in any form, titles that start by returning an
error, validating or honoring something, and symptoms such as NaN, panics
or deadlocks; it leaves out titles that add a feature or support for
something, even when they mention a fix.

Each fix has one severity, from the most serious to the least:

- *wrong results:* output that is wrong without any error, such as wrong
  values or gradients, NaN or zero where a value belongs, or corrupted
  data;
- *breaks:* a panic, crash, hang, deadlock, leak, undefined behavior or
  memory error, or a failure to build or run on a platform;
- *error handling:* an error returned or reported better, validation
  added, or a message fixed;
- *minor:* warnings, lints, typos in code, or cosmetic output.

The words for each live in the target's `[fixes.severity.<name>]`, as a
`title` pattern and a `body` pattern. A fix has the most serious severity
whose title pattern matches. When none matches, it has the most serious one
whose body pattern matches the description, without the HTML comments of a
template; when none matches either, it has `default`. Titles decide first
because a title usually says what went wrong and a description also
mentions what didn't. The report records which of the three decided, so a
severity from the description or the default can be read with more doubt.

**Claims.** With `[claims]`, the report reads what each title and
description say about speed, hardware, benchmarks and tests. These are the
author's claims, not facts the tool has checked, and the page words them
that way ("The description says ..."). They don't affect the order.

- *Speed:* up to three figures that compare two things: "1.9x faster",
  "32% slower", "12 -> 9 ms", "from 20 to 43 tok/s", or the first row of a
  Markdown table whose columns are before and after the change. A figure
  with nothing to compare against ("45 tok/s") isn't one. The report notes
  when a figure shows a slowdown, in words or because a time went up or a
  rate went down, and when the description says speed is unchanged.
- *Hardware:* the names in `[claims] hardware` that the text mentions, the
  longest match first ("M2 Max" rather than "M2"). Case doesn't matter,
  and a space or dash in a name matches a space, a dash or nothing.
- *Benchmark:* benchmark output, a table of timings before and after, or
  the word.
- *Tests:* a statement that tests were run or added, or the command that
  runs them. A box left unticked in a checklist doesn't count, since it is
  what the template asks for rather than what was done.

Speed measured by the tool itself, when it exists, will be shown next to
these claims, starting with the fixes that come first: a fix to code most
models use should be checked for its cost in speed.

## Topics

Types drive the mechanics (risk and lanes); **topics** are for people. A
topic is a tag someone follows, such as `add-model`, `model-bug` or
`core-training`. The page counts pull requests and issues per topic, and
one topic filter applies to every tab. An item can have several topics, and
issues have them too, so filtering by a topic shows the problems in an area
beside the work on them.

Topics are rules in the TOML, like types. Conditions: `kind` (`change` or
`issue`), `types` and `machines`, `paths`, `title`, `title_not` and `body`
(regular expressions), `labels` and `authors` (case-insensitive), and
`mentions`: the title names an end point of a kind, written in any of the
usual ways. "Qwen3 VL", "qwen3-vl" and "qwen3_vl" all name
`models/qwen3_vl`, and "whisper-large-v3" names `models/whisper`. Words
split at dashes, as checkpoint names do, but not at `_`, which joins an
identifier (`clip_grad_norm` isn't about CLIP), or at a dot ("llama.cpp" is
another project). `mentions_not` skips end points named after an ordinary
word: Candle has a model called Based, but titles say "Red Hat based". This
is how an issue about one model is found without labels.

**A pull request has the topics of the open issues it fixes**, as it has
their votes, and says where each one came from ("model-bug (from #3505)").
An issue is shown under its own topics and under those of the pull
requests that fix it.

**Subtopics** are parts of a topic that people follow on their own, named
after it (`model-abstraction/kv-cache`). An item with a subtopic also has
the topic, so the topic still shows all its work.

A target with no topics gets one per type. Topics that match nothing are
dropped from the counts, so a TOML can list topics before any work exists.
Candle has almost no labels on open items, so its topics come from types,
paths, titles and authors.

## Machines

A machine is what code can be specific to: an architecture or an
accelerator. The TOML defines each one (`[machines.<name>]`) by `cfg`
predicates and paths. A pull request is specific to a machine when it
changes a file under one of its paths, or a Rust file whose changed lines
name that machine's predicates (outside `not(...)`) and no other machine's.
A file that names several machines selects between them, as device
selection and SIMD dispatch do, and that code is for all of them.

Candle's machines are `aarch64`, `x86_64` and `wasm32`, by `target_arch`,
`target_feature` and the per-architecture files (`cpu/neon.rs`,
`quantized/avx.rs`); `cuda` and `metal`, by feature and by backend and
kernel paths; and `rocm` and `wgpu`, by feature alone, since the revision has
no such backend. `mkl` and `accelerate` aren't machines: they choose a
BLAS library, and every example names both. The rule misses intent that
only the title states: #3741 fixes the wasm32 build by gating kernels on
`avx2` and `neon`, so it names no single machine.

## Repeated code

`repeats` finds code that is written in several files and could be one
shared version, such as the `RotaryEmbedding` that many of Candle's models
each define. Every Rust item at the revision with at least `min_tokens`
tokens is compared with the items of other files. Two are copies when they
share at least `similarity` of their 8-token sequences, with variable
names, field names and literals replaced, and keywords, type names and
called names kept, since those say what the code does. Test code isn't
compared, and `[repeats] skip` names other file classes to leave out
(Candle's tests and examples are written to stand alone).

Copies joined by similarity form a family, and families are grouped by the
type they belong to, the most lines first. Such a group is a piece. A
type's constructor and its methods are separate items, so a type written in
one file has a copy in several of its piece's families; a piece counts its
copies across families and, separately, the files they are in, each once.
Candle's `RotaryEmbedding` has 68 copies in 39 files. A copy outside every
end point is a shared version the others could call. Each family lists the
open pull requests that edit one of its copies, those that add copies of
it, those that replace copies, and those that add a shared version of it
outside every end point, with how many each adds or replaces, so a reader
sees whether open work grows the family or shrinks it. Families that look
similar in text may still differ in what the names stand for: a model and
its quantized copy read the same but use `Linear` and `QMatMul`, so their
shared version would have to be generic over its weights.

A family also has a class: the kind of end point its copies are in, such as
Candle's models, the kind most of them are in when they are in several, or
none when all of them are outside every end point. Its shared versions
don't count, since they are outside every end point by definition. The tab
can show one class at a time, with that class's counts in place of those of
all the code, there and on the overview: a maintainer of Candle's models
sees the 13,955 lines that shared versions would replace in models, not the
15,443 that include candle-core, candle-nn and the backends. The JSON has
each class's totals under `repeats.classes`, and the text report lists
them.

For each open pull request, `repeats` compares the items it adds with the
revision's items in other files. A copy removed in one place and an item
added in another are paired as a move. An added item left unpaired breaks
the *copies existing code* check, with the code it resembles. Copies a pull
request cuts out of a family without such a pairing are *copies replaced*,
a factor of the score.

## Checks

Each check is a principle that contribution guides ask for. Every row lists
the checks its pull request breaks, with the evidence:

- **Already merged.** Merged onto the revision, it changes nothing there:
  every line it changes is already on it, because the same change landed
  under another pull request or was cherry-picked. It only needs closing.
- **Bumps what the revision has.** Every dependency it bumps is already at
  that version or newer on the revision, and it changes nothing else, in
  the manifests (features, other dependencies) or beyond them: the bump
  landed in another form. Candle's #4036 bumps
  minijinja to 3 on a line that #4137 had already rewritten, so it
  conflicts with the revision instead of merging cleanly; the check reads
  the revision's requirement instead, and `git log -L` on the dependency's
  line names #4137 as where the version came from.
- **Fixes a closed issue.** It may no longer be needed: #3610, #3624 and
  #3646 all close #3582, which was closed after they were opened.
- **Duplicates an earlier open pull request.** Only the later of a pair is
  flagged, because the earlier had nothing to duplicate when it was opened.
- **Adds an end point and edits others.** The edits are listed: #3458 adds
  Qwen3-Embedding and edits Gemma 4's model and example.
- **Copies existing code.** Each added item is linked to the code it
  resembles, with that code's family and shared version.
- **Too large for one review**: more effective lines than `[size]
  one_review`.

These are what a comment on the pull request would tell its author, once
a GitHub App can post one (stage 2 of the
[GitHub integration](#github-integration)).

### May close

Some open pull requests are better closed than reviewed. Each is filed
under the strongest of these reasons that holds, and the May close tab
lists them by reason, in review order:

- **Done already**: it breaks already merged, bumps what the revision has,
  or fixes a closed issue.
- **The same work as an earlier one**: it breaks duplicates.
- **In the way of a plan**: not a fix, in a shared plan's scope, it
  touches exactly one model and changes no shared file.
- **Abandoned**: not a fix, quiet for a year or more, conflicts with the
  revision, and no votes, its own or through an issue.
- **Unrequested and left**: not a fix, no votes, fixes no issue, and quiet
  for six months or more.

A fix is never listed for being quiet, unrequested or in a plan's way: a
bug fix waits on a reviewer, not on someone asking for it, and not on a
redesign.

**Plans.** A target lists the issues and pull requests that set out a
larger change, each with a scope of topics or a title pattern. Three
kinds:

- **Shared**: one piece in place of what each model copies (Candle #4346:
  one rotary embedding, one attention path, one KV cache). A change that
  patches one model's copy is better done once, in the plan, so it is in
  the plan's way; one that improves the shared piece is not, since it
  changes a shared file.
- **Revamp**: a redesign of its scope (Candle #3467, the lazy backend,
  which will revamp backprop). Its fixes are listed as still wanted, with
  what a maintainer said (`said`), and none may close for it.
- **Alternatives**: a new piece that several changes implement (Candle
  #1810 Vulkan, #344 WebGPU), listed together to pick one.

The May close tab lists each plan with the work it bears on; the plans
are `plans` in `report.json`. The reason is `may_close` in
`report.json` and the CSV. A person decides; the list says where to look
first.

## The report page

`report` writes `index.html`, `report.csv`, `unclaimed.csv` and
`report.json`. The page
answers one question first: what to review next, and why. It opens on a
card with the repository's name and how many pull requests are open,
split into those waiting for review and those waiting on their authors or
other work (or, without a waiting lane, into those ready for review and
drafts), with a smaller line under it saying what the project is, from
the target's `about`. Below it, the overview lists the first three pull
requests of each review lane, each on two lines: its title, and why it is
there (what it fixes, what it edits and reaches, its review time, the
conflicts it settles, what its description claims). Beside them are each
lane's merge plan, whom to ask to split their work, and what may close.

Tabs sit in one slim bar that stays at the top, with the topic filter and
the finder at its right; the tabs used least are in a "More" menu. On a
narrow screen the tabs scroll sideways and the filter and finder fold
behind a button.

| Tab | Holds |
|---|---|
| Overview | The first reviews in each lane, the lanes' merge plans, the pull requests to ask their authors to split, and those that may close; folded, the counts per topic and per lane |
| Review order | One lane at a time, a row per pull request |
| Merge together | A merge plan for each review lane and each topic with two or more pull requests, and how each built, if it was built |
| Reach map | View 4 |
| Unclaimed issues | Open issues that no open pull request fixes, the most wanted first, with what mentions them and what their titles are like |
| May close | Open pull requests that look done, duplicated, abandoned, or unrequested and left, by reason (see [May close](#may-close)) |
| Checks | Each check with the pull requests that break it, in review order |
| Work graph | View 1 below |
| Duplicates | View 2, and every cluster with its evidence |
| Stacks | View 3, and the series |
| Issues | Open issues with fixes waiting to merge, grouped into problems, and the pull requests that fix them, smallest first |
| Dependencies | Every dependency an open pull request bumps in a manifest, with what the revision requires now |
| Repeated code | The families of repeated code, and the open pull requests that edit, add or replace copies |

**Rows.** A row of the review order is two lines: its place, risk, number
and title, then the short reasons for its place, with its review time,
blast radius and votes in columns that sort. Reach is said in words, such
as "edits 1 area; 30 more import it" or "could affect 233 of 236 end
points", and adds up the same way in the row, its details and the reach
map. A waiting row gives what it waits on once. Opening a row shows its
details in place: the reason for its place with the parts of its score,
what it fixes and what its description says, its checks, size, risk, votes
and related work. For a fix that comes first, the reason for its place
gives its severity, and its score shows its severity's weight and its
blast radius as factors. `analyze` and `related` give the same facts as
text. `report.json` has each change's `fix` (its `severity` and where it
came `from`) and `claims`, and `report.csv` has them in columns after the
others.

**Merge plans.** Each lane's plan is a card: the lane, how many of its
first pull requests merge cleanly together, whether the set built and
passed its tests, the set in merge order with full titles, and what was
left out and why. Each pull request in a set can also be merged on its
own, and the card gives a `git pull` line for each. A built set says which
branch it was built as (`picks-fast` for the fast lane) and keeps the build
output folded.

**Help.** "How to read this page" is a folded section above the tabs: a
few lines on lanes, places, rows, topics and the finder, then each term
with a short definition and, folded under it, the target's own rules for
it. Terms on the page (lane, place, score, reach, blast radius, effective
lines) are underlined and show their short definition on hover or tap.
Once a reader has seen the help, it is hidden behind the help button in
the bar; the browser remembers this, and the page works the same where
it can't.

The topic filter applies to every tab at once, with counts such as "12 of
102". The finder goes to a pull request by its number or words of its
title, and Enter picks the best match. A pull request chosen in one tab
stays chosen in the others. The tab, topic, lane and pull request are kept
in the URL (`#tab=graph&topic=core-training&pr=3668`), so a view can be
linked from an issue or a chat, and `#pr-3668` opens that row. The filter
takes one topic at a time: each view's folding is computed and tested in
Rust for every topic, and there are too many combinations of topics to do
the same for those.

**Size.** A large backlog makes a large page, so the review order's rows
are drawn by the script from data in the page, a screenful at a time and
more as the reader scrolls; switching lanes or typing in the finder redraws
only what is shown. Each row's details are written in Rust as escaped
markup and inserted when the row is opened, and the items two pull
requests both change are kept once for the pair, not once in each row.
Without JavaScript, the page shows the overview and the other tabs as
sections, and points to `report.csv` for the full order.

**Issues are counted as problems.** Several issues can report one problem:
#1810, #3272 and #3985 all ask for Vulkan, and #4110 fixes all three. Two
issues are one problem when a pull request fixes both and their titles
share a rare word, one that at most one title in a hundred contains. Common
words ("fails", "error") never count, and neither do words that every area
uses (`cuda`, `support`), which only say two issues are near each other.
One pull request can also fix issues that are different problems. So "fixes
3 issues of one problem" and "solves 2 problems" say what a pull request is
worth. A problem's fixes are listed smallest first, by effective size; when
some lines count for less than source, the raw line counts come too, since
"0 lines" alone would hide a vendored kernel update.

**Unclaimed issues.** An open issue that no open pull request claims is
unclaimed. Claims are found the same way as for the Issues tab, so the two
tabs split the open issues between them: closing references from the
source, an issue number in the title, and "fixes #N" in the description
or a commit headline. A mention only in the description is not a claim.
GitHub's search for issues with no linked pull request sees only the
first kind, so the tab lists issues that search misses. The
list is ordered by what people want: thumbs-up, then comments, then the
oldest first, and each column sorts. Each row gives who opened it and
when, its labels and topics, the open pull requests that mention it
without fixing it (so a reader can see what already touches it), and the
open issues whose titles share two or more rare words with it, which may
report the same thing; when one of those has a fix waiting, that fix may
close both. Each row also says when the issue was last touched, and an
issue that has been quiet for a year or more with no thumbs-up, and is a
question, or has no comments, or was opened by an account that is gone,
is tagged "may close" with those reasons; a toggle shows only those, so
a maintainer can go through the backlog's dead weight quickly. The tag
is a place to look, not a verdict. The overview lists the first few under "Wanted, with no fix",
and `unclaimed.csv` beside the page has every row. The topic filter
applies, by the issue's own topics, and the topics table counts unclaimed
issues apart from those with a fix. Nothing here is fetched beyond what
the snapshot already holds.

**Dependency bumps.** Two pull requests that bump a dependency in the same
manifest change the same line, so one is merged and the others are rebased
or closed. In different manifests both can merge, though the manifests may
then require different versions; each group says which case it is. Bumps
come from the manifests at the merge base and at the head, so a person's
bump counts the same as Dependabot's. The revision's current requirement
shows whether a bump is still needed ("already past this").

**Folding.** Most open pull requests have no edges at all. Every view
collapses what is uninteresting into a labeled node that says what it
hides ("... 4 PRs", "+12 more, 3 high risk", "... 117 untouched models")
and expands in place when clicked. The folded view fits one screen; nothing
is dropped, only folded.

1. **Work graph.** Pull requests and issues with at least one edge, laid
   out left to right in merge order: bases first, issues in the last
   column. Edges are `stacked-on` (labeled with the head's new commits),
   `series` and `fixes`. Overlaps and duplicates are symmetric, so a
   cluster is drawn as a box around its members instead. A node shows its
   types, risk tier (a color and a letter, never color alone), size and
   votes. A chain of more than three pull requests folds to its two ends; a
   node with more than five children shows the five most valuable; a
   cluster shows its members that have other edges; connected groups are
   shown largest first, up to about 40 nodes; and pull requests without
   edges are one node.
2. **Overlap.** For a cluster or a duplicate pair, each pull request is a
   set of changed lines. Two or three are an area-proportional Venn
   diagram, where each circle's area is the lines that pull request changes
   and each overlap the lines both change. Four or more become an UpSet
   plot: a matrix of the intersections with a bar for each. Clicking a
   region lists its files, with the lines each pull request changes there.
3. **Dependency tree.** Every open pull request exactly once, as an
   indented tree: roots grouped by lane in review order, with the pull
   requests stacked on each one as its children. A pull request stacked on
   several bases sits under the one reviewed last, with "also on ...".
4. **Reach map.** The code as a tree of crates, directories and end points.
   A selected pull request marks the end points it adds (+), edits (~) and
   reaches (>), each reached one with its chain of references. Untouched
   subtrees fold, so "models 58/123" reads as 58 marked leaves in an
   otherwise folded tree.

**How it is built.** What each view shows and folds is decided in Rust
(`views`), for the whole backlog and for each topic, and tested against
fixtures. The page carries that as JSON, and a script in the page draws it
as SVG. The other tables are rendered in Rust and need no script. A page opened
from disk can't fetch a file beside it, so the data and the script are both
in the page, which then works from disk, from Pages or offline. There is no
server, build step or library: the layered layout (layers by longest path,
long edges routed through each layer, order within a layer by the mean
position of neighbors), Venn, UpSet and trees are drawn by hand. Text from
the target only ever becomes text in the page, never markup. Each view has
a table or list for screen readers, and the page follows the system's dark
mode.

**Lines, gists and the zoom.** Every list shows each item by a one-line
headline in place of its title, written by a model from the item's own
title, description and commit headlines so that a column reads in one
voice, with the title as written as the tooltip. Behind each line is a
gist, one sentence that grows out of the line. The lists zoom through
three levels, with Ctrl + scroll, a pinch, the - and = keys or the Zoom
box in the bar: the line, the gist (with a pull request's why line and an
issue's notes), and the facts (every row open, with the title as written).
Between levels the words the two texts share slide to their new places and
the rest fade; which words those are is computed in Rust by the
`semantic-zoom` crate and carried in the page's data, and the level is
kept in the URL as `z`. The lines and gists are the only text on the page
a model wrote: the `ladders` command writes them through the
`llm-labeling` runner into `ladders/<owner>-<name>.jsonl`, committed with
the repository and keyed by a hash of the text they were made from and the
prompt version, so an item is asked about again only when its text or the
prompt changed. The report reads the file; the daily workflow generates
nothing, and an item without a current record shows its title. The help
names the model and how many items have lines, and `report.json` and the
CSVs carry `line` and `gist`. The design and the measurements are in
[semantic-zoom.md](semantic-zoom.md).

## Related pull requests (`related`)

The report answers for the backlog as a whole. Someone about to open a pull
request needs a quicker answer: what open work does this touch? `related`
gives it, for a branch of a local clone or for open pull requests, as text
or JSON.

A branch is checked as the pull request it would open. Its commits since
the merge base and its diff become a change numbered 0 that goes through
the report like any other: placed in a lane, scored, given a risk tier,
checked, and compared with every open pull request. Its title and body are
what GitHub would fill in: the commit's subject, or the branch name for
several commits, and the commit messages, where "Fixes #12" links #12 as
GitHub would. `--title` and `--body` override them. A branch that is an
open pull request's branch with more commits on top is checked in that pull
request's place, keeping its title, body, author, labels, votes and draft
state unless overridden.

For each change, `related` says where the report would place it and what it
would be told (its checks, size and reach), then lists each open pull
request it relates to, the strongest relations first: stacked on or under,
the same work (with the evidence), conflicts (by file), the same issues
fixed, repeated code one consolidates and the other copies, the same items
changed, or the same dependency bumped.

A change consolidates a family of repeated code when it replaces copies of
it or adds a shared version of it outside every end point; it then relates
to each open pull request that edits a copy of the family or adds one, with
the counts on both sides. A change that consolidates the family too isn't
counted as copying it. The relation comes from the same data as the
copies-replaced factor of the score, and it reaches what sharing an item
can't: a branch that adds a shared `RotaryEmbedding` to candle-nn and
touches no model shares no item with the model pull requests whose copies
it would absorb, but on Candle's backlog it relates to the 13 that edit or
add copies of the constructor. #1880, which replaces 14 RoPE copies,
relates to 18 such pull requests where it related to 6 by shared items.

`--instead-of N` checks #N's head as if #N weren't open yet, without its
title, body, votes, labels or links: what its author would have been told
before opening it. On Candle's backlog, the later pull request of a
duplicate pair, checked this way from its commits alone, finds the earlier
one in nearly every pair. The few it misses are similar only in their
titles, or in a "Fixes #N" in the body, which the commits don't contain.

## Merge plans

A maintainer with an hour to merge needs more than an order: which pull
requests can go in together, and in what order. `together` plans this for
a lane's first pull requests (12 by default, `--first N`), a topic's, or
chosen ones; with none of these it plans each review lane (fast, standard
and careful). The page has a plan for each review lane and for each topic
with two or more pull requests.

A plan first leaves out what can't merge: drafts, pull requests in the
waiting lane, and those that conflict with the revision and need a rebase.
From the rest it chooses the set with the highest total score such that no
two in it conflict or look like the same work, and a stacked pull request
is included only with all its bases. The set is found by branch and bound,
highest score first, so the first set found is the greedy one; after
200,000 steps the best set so far is kept. The set is ordered for merging:
each pull request after its bases, and otherwise in review order.

Pairs that merge cleanly can still conflict three at a time, so the set is
then merged with `git merge-tree` onto the revision, one pull request at a
time, each as a merge commit of the result so far and its head. One that
conflicts is left out, with the files, together with anything stacked on
it, and the set is chosen again, since something it kept out may now fit.
Every pull request left out says why. Last, the plan lists the open pull
requests outside the set that conflict with it and will need a rebase.

The tab draws the chosen plan: the set in merge order on the left and the
rest on the right, each node sized by its score, with an edge for each
relation between them.

**Branches.** With `--branch NAME`, `together` makes the set a branch of
the local clone, one merge commit per pull request. Each commit message is
the pull request's number and title, and nothing that changes from day to
day, so the same set on the same revision makes the same branch. The messages
don't link the pull request or any issue: pushed to a fork, a commit that
does appears on the issue's timeline every time the branch is remade. An
existing branch is replaced only if the tool created it and nobody has
moved it since, and a branch that is checked out is never moved.

**Builds.** With `--build`, the branch must pass the target's
`[[fork.steps]]`, each a program with arguments and a time limit, in a
worktree of the local clone beside the snapshot. The worktree is kept
between runs so a build can reuse what the last one built (`[fork] keep`,
such as Candle's `/target`), and everything else git ignores is removed
first, so `Cargo.lock` is resolved afresh as in CI. When the branch fails a
step, the revision is run too. If the revision also fails, no merge can be
blamed and none is left out. Otherwise the first merge that fails is found
by bisection, and that commit is run again so a flaky test isn't blamed on
a merge. Its pull request is left out with the step and 40 lines of output,
starting at the line the step's `quote_from` pattern matches (for Candle,
cargo's first error), along with anything stacked on it. The branch is then
made again without them and rerun. Candle's steps are what its CI runs on
Linux: `cargo fmt --check`, `cargo check`, clippy, the tests and the doc
tests.

**Sandbox.** `--build` runs the pull requests' code, so it is never implied.
With `--sandbox`, each commit's steps run in a fresh Docker container of
the target's `[fork.sandbox]` image. The image is prepared once per run,
before any pull request's code runs: pulled, set up with the `setup`
commands, then the sandbox's `fetch` commands and the steps run on the
revision with network access, and the result is saved. Each commit then
starts from what the revision's build fetched and built, with nothing from
earlier commits. In each commit's container, the `fetch` commands run
first, then the steps. They run as the checkout's owner, with no
capabilities, with `no-new-privileges` (so setuid programs gain nothing),
and with at most 4,096 processes. The container shares two directories
with the host: the checkout, mounted read-write at `/work`, and the
directory the steps' output goes to, at `/out`. The network is on while
the `fetch` commands run, and stays on for the steps only with
`network = true` (Candle needs it, since some tests download from the Hub).
Each step writes its output to a fresh file, which is opened without
following links or waiting on pipes; long lines are cut at 500 bytes and
only the first and last 32 MiB are copied into the log, so no output can
exhaust the tool's memory. The output file itself is limited only by the
disk.

A step can write anything in the checkout, including `.git`. So the tool
runs git on the checkout only with `--git-dir` and `--work-tree`, taken
from the clone's own list of worktrees, and never through the checkout's
`.git`. That keeps a `.git` that a step writes, for example with a config
that adds hooks, from making git run anything. It protects the machine
only in a sandboxed run: unsandboxed, a step runs as the user and can
change the clone, or anything else, directly.

The reason for the sandbox: on a GitHub runner, whose user has sudo, an
unconfined build could read the runner's cache token and leave the next
day's report job a snapshot of its own making, and that job holds the
board's token.

**Daily builds.** For a target with `[fork]` steps and a sandbox, the daily
workflow builds each review lane's plan in a job of its own. That job holds
no secrets, its token can only read, it saves no cache, and the build
output it logs can't issue workflow commands. A separate job then rebuilds
the page from the same snapshot with `report --built`, so each lane's plan
shows how its branch built. `together --minutes M` gives the build a time
limit and reports what it found so far.

## GitHub integration

| Stage | Runs where | Output | Needs |
|---|---|---|---|
| 0 | Local CLI | SQLite snapshot, static HTML, CSV and JSON | A token with public read access |
| 1 | A scheduled GitHub Actions workflow in this repository | The report on GitHub Pages, and a Projects board with fields for lane, place, risk tier, votes, review hours, types, topics, checks, cluster, stack and machines | A token that can write to projects, stored as a secret; the default `GITHUB_TOKEN` can't |
| 2 (planned) | A GitHub App installed by the target's maintainers | One updated comment per pull request (reach, overlaps, stack, coverage gaps, checks), labels and a check run | A webhook endpoint |

Projects boards accept pull requests and issues from other organizations
(`addProjectV2ItemById`), so stage 1 needs no access to the target.
`sync-project` writes only the fields that changed, archives items of
closed pull requests, and refuses to archive more than half the board at
once unless given `--allow-archive`, since a report with few open pull
requests is more likely broken than true. GitHub's project mutations are
slow (about 0.6 s each), so requests are sent in small batches to stay
under GitHub's time limit per request.

**No server until stage 2.** Without anything installed on the target,
polling is the only option, and a scheduled workflow is a free poller for
public repositories. It also suits the heavy work (cloning, fetching every
head, merging pairs) better than a function with a 15-minute limit. The
[roadmap](roadmap.md#a-github-app) describes stage 2.

**Keeping the schedule alive.** GitHub turns off scheduled workflows in a
public repository after 60 days without activity. The snapshot and work
clone are kept in the Actions cache rather than committed, since they are
binary and change daily. Instead, the workflow commits each day's counts
(open pull requests and issues, each lane and each check) to
`history/<owner>-<name>.csv`, which keeps the schedule alive and records
the backlog's history, and each day's review order to
`history/<owner>-<name>/<date>.csv`: one row per open pull request with
its lane, place, and the facts the place comes from (tier, votes, review
hours, conflicts, copies replaced, fix severity, checks, score). The orders
are what a change to the ranking is scored against: where each pull
request stood each day, beside what the maintainers then merged or closed
(see [outcomes](roadmap.md#forks) in the roadmap).

## Architecture

A workspace of two crates: the tool, and `crates/semantic-zoom`, the
library the page's zoom is built on (words, the alignment of a shorter text
into a longer one, and ladders of rungs), which knows nothing about GitHub
and can be published on its own. The tool is split into modules:

| Module | Responsibility |
|---|---|
| `config` | Load and validate a target's TOML. Fail if a configured path doesn't exist at the revision, as Rust's `tidy` checks `triagebot.toml` |
| `model` | `Item`: the source-neutral record of a pull request or issue that every later stage reads |
| `github` | GitHub's GraphQL API, paginated and incremental. Nothing GitHub-specific leaves this module |
| `fixtures` | Frozen `Item`s for tests, as ASCII JSON |
| `store` | The SQLite snapshot: items, labels, files, commits, closing references, sync watermarks, and the cache of facts and merges |
| `snapshot` | Incremental sync from GitHub into the store |
| `repo` | Git: the base tree, and the work clone that pull request heads are fetched into, so the user's clone is only read. It borrows the clone's objects and keeps its own only for what its heads reach beyond the revision. Per pull request: commits with patch IDs, line counts and renames per file, changed and added items, `cfg` predicates and manifest bumps |
| `local` | Facts for a set of pull requests: fetch missing heads and other branches' tips, read facts in parallel, and cache them by head and revision |
| `manifest` | Cargo manifests: each dependency's required version, the bumps between two manifests, and whether a requirement has a bump already |
| `items` | Rust items and their line spans from `syn`, and each item's tokens for `repeats` |
| `repeats` | Families of repeated code at the revision, and what each open pull request adds or replaces |
| `classify` | Types, L0 reach (which end points a pull request's files are in, and which it adds) and machines |
| `topics` | Topics and subtopics for pull requests and issues |
| `codegraph` | Rust's crate graph and item graph at the revision, and each pull request's reach with its chains |
| `workgraph` | Stacks, series, overlaps, duplicates and clusters |
| `fixes` | `fixes` edges from closing references and text |
| `problems` | Issues that are one problem |
| `scores` | Votes, effective size and the risk tier, with their parts |
| `severity` | Which pull requests are fixes, and the severity of each |
| `claims` | What a description says about speed, hardware, benchmarks and tests |
| `order` | Lanes and the order within each lane |
| `conflicts` | `git merge-tree` of each pull request onto the revision and of pairs whose changed lines touch, cached by what each merge depends on |
| `checks` | The checks each open pull request breaks, with evidence |
| `relations` | The report's edges by pair, strongest first, for `related` |
| `proposed` | A local branch as the pull request it would open |
| `together` | Merge plans: the most valuable set that merges cleanly, its order, what is left out and why, and what then needs a rebase |
| `fork` | Building a plan's branch, bisecting failures, and the sandbox |
| `report` | The report, built once, and its text, HTML, CSV and JSON forms |
| `views` | What the page's views show and fold, for the whole backlog and for each topic, and each item's ladder with its anchors for the zoom |
| `summaries` | The line and gist of each open item: the prompt, the `Generator` trait and the `llm-labeling` transport, the size checks and the second ask, and the committed JSONL file |
| `project` | Projects board sync |
| `history` | The daily counts, as a row of a CSV |
| `site` | The targets the daily workflow runs, and the site that lists their reports |

The commands are listed in the [README](../README.md#commands).

| Need | Choice |
|---|---|
| CLI | `clap` |
| GitHub | `ureq` with hand-written GraphQL queries and `serde`. GitHub asks clients to send requests one at a time, so there is no async runtime |
| Time | `jiff` |
| Path globs, patterns | `globset`, `regex` |
| Storage | `rusqlite` with bundled SQLite |
| Git | The `git` CLI, for `patch-id`, rename detection, `merge-tree` and the built-in Rust diff driver. Spawning processes is the cost, so heads are listed with one `for-each-ref`, contents read with one `cat-file --batch`, and facts cached; `gix` if that stops being enough |
| Rust code | `syn` and `toml`, reading files at the revision so nothing is built |
| Written text | The `llm-labeling` runner (`claude -p`) behind a `Generator` trait, for the line and gist only, run locally and committed; the Anthropic API behind the same trait later, for the workflow |
| Later | `scip` for rust-analyzer's index, `tree-sitter` for other languages, `axum` for stage 2 |

## Target config

Configs for repositories this project doesn't maintain live in
`targets/<owner>-<name>.toml`. A maintainer who adopts the tool can move
theirs into their own repository. The comments in
[`targets/huggingface-candle.toml`](../targets/huggingface-candle.toml)
document the schema:

- `[repository]`: `owner`, `name` and `branch`, and `about`, the
  sentence under the report page's heading
- `[board]`: the Projects board's `url`
- `[endpoints.<kind>]`: `paths`, `exclude` and `only_in_changes`
- `[[types.<name>]]`: rules with `match`, `paths`, `files`, `adds`,
  `allow_edits` and `title`
- `[[topics.<name>]]`: rules with `kind`, `types`, `machines`, `paths`,
  `title`, `title_not`, `body`, `labels`, `authors`, `mentions` and
  `mentions_not`
- `[machines.<name>]`: `cfg` and `paths`
- `[size]`: `lines_per_hour`, `one_review`, and a `weight` and `paths` for
  each class (`tests`, `examples`, `docs`, `generated`)
- `[risk]`: `careful`, `wide`, `small`, `low_types` and `depended_on`
- `[lanes]`: `unbatched`; `[lanes.waiting]`: `drafts` and `labels`
- `[stacks]`: `phrases`
- `[fixes]`: `title`, `title_not`, `outside` and `default`;
  `[fixes.severity.<name>]`: `title` and `body`, for `wrong-results`,
  `breaks`, `error-handling` and `minor`
- `[claims]`: `hardware`
- `[rank]`: the exponents `votes`, `conflicts`, `replaced`, `hours` and
  `idle`; `fixes_first`, the least severity that puts a fix first, and `radius`;
  `[rank.severity]`: a weight for each severity
- `[repeats]`: `skip`, `similarity` and `min_tokens`
- `[fork]`: `repository` and `branch` (the fork the daily workflow
  publishes to), `keep` and `[[fork.steps]]`; `[fork.sandbox]`: `image`,
  `pull`, `setup`, `env`, `fetch` and `network`
- `[[plans]]`: `number`, `name`, `kind` (`shared`, `revamp` or
  `alternatives`), `topics`, `title`, `title_not` and `said` (see
  [May close](#may-close))

`check-config` validates a config against a revision of a local clone.

## Open questions

- **Choosing which duplicate to keep.** By rule only, or by rule plus a
  confirmation stored in the config ([verdicts](roadmap.md#verdicts-on-findings)
  in the roadmap would give the second). Clusters are families (Candle's
  largest is a set of pull requests that add KV-cache methods to different
  models), so one pull request to keep per cluster doesn't fit.
- **Edits beside an addition.** The *adds an end point and edits others*
  check treats every such edit the same way. #3458 adds Qwen3-Embedding and
  also changes six Gemma 4 files; #2813, Gemma 3 vision, edits the
  `gemma3.rs` it builds on, as most such additions do. The code graph could
  tell the two apart: an edit to an end point the addition's code uses is
  part of the addition.
- **Numbers named only in text.** `snapshot` fetches the issues GitHub says
  open pull requests close, but not numbers only named in text, which may
  be pull requests.
- **More factors in the score.** Unblocking (the pull requests stacked on
  a change, the issues it closes) isn't a factor yet, and reach is one only
  for fixes that come first. Reach is risk as well as value, so putting it
  in the score would be the blended number principle 1 rules out, unless
  the tier keeps choosing the lane, as it does for fixes.
  In a product, a constant multiplier changes no order, so weights must be
  exponents or factors of the form `1 + a log(x)`.
- **Conflicts in tests.** About half of Candle's conflicting pairs conflict
  only in test files where each appends its tests
  (`candle-onnx/tests/ops.rs` alone in dozens of pairs). Whether such a
  conflict, easy to resolve, should count less, as a test line counts less
  in effective size, is for maintainers to say.
