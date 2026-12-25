# Semantic zoom

The page's lists can be pinched like a photo. Zoomed out, a lane is a
column of one-line headlines. Zooming in, each line grows into a sentence,
then the row's facts. The transition is a morph: the words the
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
| line | 1 | at most 10, about 60 characters | generated: a headline in one shape for every item, verb first for a change or a request, the subject and what it does for a failure; concrete names, sizes and numbers over general words. It stands in for the title, which is kept as the link's tooltip and in the facts |
| gist | 2 | 12 to 20 | generated: one sentence that extends the line with the why, the setup or the number the line could not carry |
| facts | 3 | | the row's details as today (place, fix, claims, reach, size, risk, votes, related) and the title as written; for an issue, its notes |
| full | | | the description, on GitHub; not on the page |

`z` runs from 1 to 3 and settles on integers. At 1 a lane is one line per
item, which fits one row on a desktop; the line replaces the title because
a column of lines written in one shape reads as a list, where a column of
titles written by hundreds of people does not. An item without a record
shows its title there. From 2 up a pull request's row also shows its why
line, which explains its place and is a different axis from what the
change is; it does not zoom. At 3 every row is open, as a clicked row is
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
request). It returns JSON with `line` and `gist`:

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

Both are written in the item's own terms, with no judgment of quality, no
facts that are not in the text, no list of what the description leaves
out, no names of people and no remark on how the description was written.
Comments are not in the snapshot and are not read. A summary of 40 to 70
words was tried as a third rung and dropped: it added cost and page
weight, and cutting the gist from it by deletion made the gist stiff.

The tool checks the size bands, measures the title against the line and
the line against the gist, and asks once more when a band fails, quoting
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
| A day | 7 to 55 items updated, in December | minutes |

Cache: `ladders/<owner>-<name>.jsonl`, committed with the repository, one
record per item: repo, number, kind, a hash of the text the rungs were
made from, the prompt version, the model, the time, `line`, `gist`, the
two coverages and a note. An item is asked about again only when its
text or the prompt version changed (`--force` asks anyway). The daily
workflow reads the file as it reads the history; it generates nothing
until the API transport exists. So an item opened since the last local
run (missing) or changed since (stale) shows its title, and the page
marks that title with an asterisk and the reason as its tooltip
(`data-unwritten`); the help counts both, and the workflow's run summary
prints `ladders --check`, so the gap is seen rather than silent. A target
with no ladders file marks nothing. `ladders --check` compares the file
with the snapshot and prints how many records are current, stale or
missing and the deciles of the title's coverage into the line and the
line's into the gist.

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
| `-` and `=` | the previous or next integer |
| A Zoom box in the bar | the integer levels by name, for discoverability and for assistive technology |
| `#z=3` in the URL | the level, kept like the tab and the topic |

On release `z` settles to the nearest integer with a short spring, unless
the gesture's speed carries it over. The row under the pointer keeps its
place on the screen while the list grows or shrinks around it.

The morph, for one row and one pair:

1. Lay out the lower rung and the upper rung in place, at the block's
   width, and record each word's box. Measure once per rung per width,
   lazily, for the rows in the viewport and a margin; measure again when
   the width changed.
2. At fraction `t`, each anchored word moves from its lower box to its
   upper box; an arriving word sits at its upper box with its opacity
   rising from 0; a departing word fades at its lower box. An anchor whose
   two boxes are more than two lines apart fades out and in instead of
   flying.
3. The block keeps the lower text as an invisible placeholder and grows
   by a spacer to the upper text's extra height, so the list reflows
   under the finger; the parts around the rung (the why line, an issue's
   notes, the details) clip to a fraction of their height.

One `transform` and one `opacity` per word, written directly; no CSS
transitions. Rows outside the viewport swap text at rest. With
`prefers-reduced-motion`, levels swap without a morph. Without the script,
the tables show z = 1. Budget: 60 frames a second on a 2019 laptop with 60
drawn review rows and the 558 unclaimed rows, of which only the visible
ones animate.

Weight: lines, gists and anchors for 1,105 items add about 390 KB to
the page (5.1 MB against 4.75 MB without them, uncompressed), with the
pull requests' in `views-data` and the issues' in `issue_ladders` there.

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
