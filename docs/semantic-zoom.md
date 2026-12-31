# Semantic zoom

The page's lists can be pinched like a photo. Zoomed all the way out, a
lane is a column of tags, a few words each; then of one-line headlines.
Zooming in, each line grows into a sentence, the sentence into a few, then
the row's facts. The transition is a morph: the words the
two levels share stay where they are, and the rest fade in or out between
them.

Nothing is generated during the gesture. Each item carries a ladder of
stored texts, made once by the tool and committed beside the history, and
the gesture only picks the two rungs that bracket the zoom value and lays
them out. Alignment, checking and caching are Rust, at report time; the page's
script measures and draws, as it does for the views. This file is the
design. What the tool does today is in [design.md](design.md); the reading
behind the design is in [prior art](research/prior-art.md#semantic-zoom).

## Where it applies

| List | Rows (Candle, 2026-12-16) | Shown today | Drawn by |
|---|---|---|---|
| Review order | 547 pull requests, one lane at a time, 60 rows a page | title, why line, details on click | the script, from `rows-data` |
| Unclaimed issues | 558 issues | title, notes | Rust, as a sortable table |
| Issues with fixes | the problems and their issues | title | Rust |
| Overview | the first three of each lane | title, why line | Rust |

Every list shows a title and leaves the reader to open GitHub to learn what
the item is. The ladder adds that text, and the zoom makes a whole list
readable at any grain.

## The ladder

| Rung | z | Words | Source |
|---|---|---|---|
| tag | 0 | 2 to 4 | generated: the item's subject in its most specific terms (a model, a function, a backend), taken from the line in the line's order; shown as a chip |
| line | 1 | at most 10, about 60 characters | generated: a headline in one shape for every item, verb first for a change or a request, the subject and what it does for a failure; concrete names, sizes and numbers over general words. It stands in for the title, which is kept as the link's tooltip and in the facts |
| gist | 2 | 12 to 20 | generated: one sentence that extends the line with the why, the setup or the number the line could not carry |
| summary | 3 | 30 to 70, 2 to 4 sentences | generated: the gist word for word, then how it is done or how it fails, on what setup, the item's numbers, and the follow-up work it names |
| facts | 4 | | the row's details as today (place, fix, claims, reach, size, risk, votes, related) and the title as written; for an issue, its notes |
| full | | | the description, on GitHub; not on the page |

`z` runs from 0 to 4 and can stop between levels (see [the page](#the-page)).
The page opens at 1, where a lane is one line per
item, which fits one row on a desktop; the line replaces the title because
a column of lines written in one shape reads as a list, where a column of
titles written by hundreds of people does not. An item without a record
shows its title there. From 2 up a pull request's row also shows its why
line, which explains its place and is a different axis from what the
change is; it does not zoom. At 4 every row is open, as a clicked row is
today. The description stays
off the page: the open items' descriptions are 1.9 MB of Markdown against
a page of 6.3 MB (730 KB compressed), and would need rendering. A link is
enough at that depth.

Nesting is what makes the morph work: the shorter rung's words appear, in
order, in the longer one. It is asked for, not forced: the gist is told to
grow out of the line, keeping its words in their order, and the line to
use the item's own terms, and how far that held is measured and stored.
The wording matters: a gist asked to "carry what the line could not"
anchored the line at 0.22; asked to grow out of the line, at 1.00. Over
the 1,105 open items of the Candle snapshot (2026-12-24, prompt
`ladder-v5`) the line's content words appear in order in the gist at a
median of 1.00 (949 of the gists open with the line verbatim), and the
title's in the line at a median of 0.57, since the line rewrites the
title into one shape. The aligner does no stemming, so "Add" in a
headline and "Adds" in a sentence do not anchor. An earlier design cut
each rung from the next by deletion, which made nesting exact but the
shorter texts stiff; measured anchoring and a renderer that fades the
rest reads better. Every adjacent pair stores one number, its coverage in
[0, 1], and the renderer has one rule: anchored words move, the rest
fade, and a pair with no anchors crossfades.

Without generated rungs the ladder is title, why line, facts, and the zoom
works the same way on those. The page never depends on a model, as the
[roadmap](roadmap.md#llm-use) requires; the model adds the two rungs that
say what an item is, in one voice.

## What the model is asked

One request per item, carrying the target's `about` paragraph and the
item's kind, title, labels, description and commit headlines (for a pull
request). It returns JSON with `tag`, `line`, `gist` and `summary`, each
growing out of the one before (prompt `ladder-v6`, 2026-12-31):

- The tag is 2 to 4 words naming the item's subject, its most specific
  terms, taken from the line in the line's order, so the line grows out
  of it; no verb unless the line has no other subject.
- The line is a headline of at most ten words, about 60 characters, in
  the same shape for every item so that a column of them reads as a list:
  an imperative verb first (Add, Fix, Use, Allow) for a change or a
  request, the subject and what it does for a failure, with the setup
  when it fits. Concrete over general: a name, a size, a number, a
  backend. No framing ("Model request", "Dependabot"), no claims of
  quality.
- The gist is one sentence of 12 to 20 words that extends the line: what
  the change does and why, or what the issue reports and on what setup,
  carrying the number or detail the line could not.
- The summary is 2 to 4 sentences, 30 to 70 words: the gist word for word
  as its first sentence, then what a reviewer would want next: how it is
  done or how it fails, on what setup, the numbers the item gives, and
  the follow-up work it names.

Both are written in the item's own terms, with no judgment of quality, no
facts that are not in the text, no list of what the description leaves
out, no names of people and no remark on how the description was written.
Comments are not in the snapshot and are not read. A summary of 40 to 70
words was tried as a third rung under `ladder-v3` and dropped: cutting the
gist from it by deletion made the gist stiff. Under `ladder-v6` it comes
back the other way round: the summary grows out of the gist, which it
opens with verbatim. Asked to say "what it leaves open", a sample of 20
listed what the description left out in two of them, against the rule
above; asked for "the follow-up work it names" and told to say nothing
about what the description leaves out, none did.

The tool checks the size bands, measures the title against the line and
each rung against the next, and asks once more when a band fails, quoting
the problem. A second failure keeps the better attempt with its coverages
and a note. Nothing is checked for truth: the page marks these rungs as a
model's, by model name, in the help and in `report.json` and the CSV, so a
reader can weigh them.

Transport: the model is behind a `Generator` trait with one method, ask
these questions under these instructions and this JSON schema. The
transport in use is the `llm-labeling` runner (a separate repository of
Jesse's): the `ladders` command writes its questions as JSONL, the runner
asks each through `claude -p` on the subscription, with the fixed
instructions as the system prompt and the answer forced to the schema,
and appends a verdict per question, which it also uses as its own cache
across runs. The model is named as `claude -p` names it (`--model`,
`opus` by default). A second transport, the Anthropic Messages API and
Message Batches over `ureq` with `ANTHROPIC_API_KEY`, is planned behind
the same trait for a run that has no subscription login, such as the
daily workflow; a fake transport serves the tests.

| Run | Items | Measured |
|---|---|---|
| Eight samples, concurrency 4 | 8 | 50 seconds; about 10 cents per item at API prices |
| Whole snapshot, concurrency 8 (2026-12-24, `ladder-v5`) | 1,105 | 16 minutes; none needed the second ask; lines a median 8 words and 54 characters, at most 11 words and 72 characters; gists 12 to 23 words |
| Twenty samples, concurrency 8 (2026-12-31, `ladder-v6`) | 20 | 33 seconds; every summary opens with its gist |
| Whole snapshot, concurrency 8 (2026-12-31, `ladder-v6`) | 1,189 | 1,188 written, none needed a note; tags a median 3 words (1 to 5), lines 8 (3 to 12), gists 18 (12 to 24), summaries 62 (30 to 86); every summary opens with its gist and the tag sits in the line at a median of 1.00; one issue, #3620 (a report of a pickle reader blowing up memory), was declined twice by the model's safety filter and keeps its title with the stale mark |
| A day | 7 to 55 items updated, in December | minutes |

Cache: `ladders/<owner>-<name>.jsonl`, committed with the repository, one
record per item: repo, number, kind, a hash of the text the rungs were
made from, the prompt version, the model, the time, `tag`, `line`,
`gist`, `summary`, the four coverages (title into line, and each rung
into the next) and a note. A record from before `ladder-v6` reads with an
empty tag and summary, and the page stands its line and gist in for them. An item is asked about again only when its
text or the prompt version changed (`--force` asks anyway). The daily
workflow reads the file as it reads the history; it generates nothing
until the API transport exists. So an item opened since the last local
run (missing) or changed since (stale) shows its title, and the page
marks that title with an asterisk and the reason as its tooltip
(`data-unwritten`); the help counts both, and the workflow's run summary
prints `ladders --check`, so the gap is seen rather than silent. A target
with no ladders file marks nothing. `ladders --check` compares the file
with the snapshot and prints how many records are current, stale or
missing and the deciles of the title's coverage into the line and of
each rung's into the next.

## The Rust pieces

A workspace with the tool and one library crate, `crates/semantic-zoom`, that
knows nothing about GitHub or about any particular kind of text:

```
Ladder { rungs: Vec<Rung { name, z, text }>, pairs: Vec<Alignment> }
tokenize(text) -> words, each marked content or function
align(short, long) -> Alignment { anchors: Vec<(usize, usize)>, coverage }
prefix(text, &[n1, n2, ...]) -> Ladder      // the first n words: a valid fallback ladder
bracket(z, &Ladder) -> (lower, upper, t)
```

`align` is a longest common subsequence over content words, taking, among
the longest, the one whose matches come earliest in the longer text, so a
word the gist repeats anchors to the copy that continues the line; function
words align only within the gaps between content anchors. It is the checker the
generator uses and the alignment the page is given, computed once per pair
at report time, so the script does none. Its tests are fixtures of pairs
with their expected anchors and coverage, kept as JSON so another
implementation can be checked against the same cases. The crate has no
I/O; `serde` is a feature; a small CLI (`semantic-zoom check`, `semantic-zoom prefix`)
lets scripts elsewhere use it. It is public with the repository and can be
published when its API has settled.

In the tool:

| Module | Responsibility |
|---|---|
| `summaries` | The prompt from an `Item` and the target's `about`; the `Generator` trait, the `llm-labeling` transport and later the API one; the check and the second ask; the JSONL file; the `ladders` command |
| `report` | Each item's `rungs` (line and gist) and `written` (the models, the prompt version, how many items); `line` and `gist` columns at the end of both CSVs |
| `views` | Each pull request's `ladder` (line, gist, anchors) in `views-data`, and `issue_ladders` for the issues with a fix and the unclaimed ones |
| `report/html.rs` | Every headline is a `span.rung` with the item's kind and number, showing the line in place of the title with the title as its tooltip, so the page reads at z = 1 without the script; the help names the model |
| `report/views.js` | The zoom: input, the zoom value, measuring, the morph, the parts that come and go |

## The page

Input, all driving one zoom value shared by every list:

| Input | Mapping |
|---|---|
| Ctrl + wheel, which is a trackpad pinch | deltaY to a change in `z` |
| Two-finger pinch on touch | the distance ratio to a change in `z` |
| `-` and `=` | the previous or next level, from a stop between levels too |
| `,` and `.` | a quarter of a level down or up |
| `Esc` | stops a running zoom where it is |
| A Zoom box in the bar | the integer levels by name, for discoverability and for assistive technology |
| `#z=3` in the URL | `z`, kept like the tab and the topic; `#z=1.5` stops between the levels; without it, 1 |

On release `z` stops where it is, unless the gesture's speed carries it
on to the next level. The row under the pointer keeps its place on the
screen while the list grows or shrinks around it.

**Steps.** The way from one level to the next is a fixed run of steps
for each item, and each step ends in a state the item can stop in:

- From one written rung to the next (tag to line, line to gist, gist to
  summary), one step per edit, front to back. An edit
  is a run of words between two words the texts share: the line's words
  there leave and the gist's arrive. An edit is split after each arriving
  word that ends a clause or a sentence (a comma, semicolon, colon or
  full stop after it), since each rung grows out of the one before a
  clause at a time, and a text stopped there leaves off a clause's comma. Of Candle's 1,086 ladders, 928 differ by
  one run of about ten words, mostly a trailing clause, so without the
  split most items would have one step of text. A shared word the texts write
  differently (a comma after it) changes with the edit that follows it.
  After the edits, the parts that come with the gist (a pull request's
  why line, an issue's notes) are a step each.
- At the tags level a rung is a chip, which fades during the first step
  of the line growing out of it.
- From the summary to the facts, one step per fact, top to bottom: the
  title as written, then each term of the facts list (place, score,
  size, and so on) with what it says.

Between two levels, at fraction `t`, an item with `n` steps stands
`t x n` steps along: the steps before are done, the one it is in is
playing, the rest wait. When `z` stops, each item rounds to a whole step,
so every item on the page shows one of its states, never a word half
there or a fact half open. The same `z` gives each item its own number
of steps done, as items have different numbers of edits.

The morph, for one row and one pair:

1. The rung becomes one box per word of the two texts merged in order,
   each holding the space after it, and each box's full width is
   measured once, for the rows in the viewport and a margin.
2. Within an edit's step, an arriving word first opens its room, unseen,
   so the shared words around it move apart to their places, then fades
   in; a leaving word does the same backwards. The text reflows as the
   boxes open, so the block lengthens with it and the list reflows under
   the finger.
3. A part's step (the why line, a fact) clips it to a fraction of its
   measured height.

One `max-width` and one `opacity` per word, written directly; no CSS
transitions. Rows outside the viewport are set when `z` stops. With
`prefers-reduced-motion`, items step from state to state without a
morph. Without the script, the tables show z = 1. Budget: 60 frames a second on a 2019 laptop with 60
drawn review rows and the 558 unclaimed rows, of which only the visible
ones animate.

Weight: lines, gists and anchors for 1,105 items add about 390 KB to
the page (5.1 MB against 4.75 MB without them, uncompressed), with the
pull requests' in `views-data` and the issues' in `issue_ladders` there.
Tags and summaries for 1,188 items add about 665 KB more (7.5 MB against
6.8 MB, and 1.0 MB against 843 KB compressed).

## Later

- The same ladder for a cluster of duplicates and for a problem of several
  issues, which the roadmap already names as one-paragraph summaries.
- Comments. The snapshot has their counts, not their bodies; a summary
  that says what a thread settled needs them fetched, which `snapshot`
  could do for open items.
- A local model through candle, for a run with no key, and a small model
  trained to cut a summary down by deletion, which is a token-ranking task
  with public training data (headline-aligned sentence compression). The
  `ladder` crate's checker is what such a model is scored against.

## Order of work

Steps 1 to 4 exist as of 2026-12-24. Of step 5, the report job runs
from the checkout and reads the committed file by its default path; since
2026-12-25 the page marks the titles that stand in for a missing or stale
line and the run summary counts them. The API transport remains.

1. `crates/semantic-zoom` with tests and fixtures. No page change.
2. `summaries`, the `ladders` command and the JSONL file, with a fake
   transport for tests. Run on the Candle snapshot; read twenty ladders;
   record the coverages.
3. The report carries ladders and alignments; the CSV and JSON gain their
   columns; the help names the model. The tables show the line in place
   of the title at z = 1, with the title as the link's tooltip. No gesture
   yet.
4. The zoom in `views.js`: the unclaimed table first, as the plainest
   list, then the review rows, then the issues and the overview.
5. The workflow reads the committed file; `design.md` updated to what
   exists. The API transport and its secret, for generation in the
   workflow, after that.
