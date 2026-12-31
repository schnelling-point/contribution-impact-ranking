//! The written rungs of an item's zoom ladder: what a change does or what
//! an issue reports as a few words (`tag`), as a headline (`line`) that
//! stands in for the title, as a sentence (`gist`) and as a few sentences
//! (`summary`), each growing out of the one before, written once by a
//! model and kept in a file
//! beside the history (`ladders/<owner>-<name>.jsonl`). The page shows an
//! item at any grain by morphing between its rungs; see
//! `docs/semantic-zoom.md`.
//!
//! These rungs are the project's one use of a model, and they are
//! optional: the page works without them. Each record names the model that
//! wrote it, and an item is asked again only when its text or the prompt
//! changed. The line is written in the words of the title, the tag from
//! the line's words, the gist in the line's and the summary in the gist's,
//! and how far that held is measured
//! with the `semantic-zoom` crate and kept with the record; a rung outside
//! its size band is asked for once more.
//! The model is reached through the `llm-labeling` runner (`claude -p`, the
//! subscription lane); a Message Batches transport can be added behind the
//! same [`Generator`] trait.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::model::{Item, ItemKind, ItemState};

/// Changes when the instructions change, so that every item is asked again.
pub const PROMPT_VERSION: &str = "ladder-v6";

/// Bands. A rung outside its band is asked for again; the bands are wider
/// than what the model is asked for, so that a text a few words over is
/// kept rather than churned.
const TAG_WORDS: (usize, usize) = (1, 5);
const LINE_WORDS: usize = 12;
const LINE_CHARS: usize = 80;
const GIST_WORDS: (usize, usize) = (8, 24);
const SUMMARY_WORDS: (usize, usize) = (24, 90);

/// A description longer than this is cut before it is sent; the model is
/// told where.
const MAX_DESCRIPTION: usize = 20_000;

/// One item's generated rungs and their provenance.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Record {
    pub repo: String,
    pub number: u64,
    pub kind: ItemKind,
    /// sha256, as hex, over the text the rungs were written from
    /// ([`source_text`]).
    pub text_sha: String,
    /// [`PROMPT_VERSION`] at the time.
    pub prompt: String,
    /// The model, as the transport names it.
    pub model: String,
    /// RFC 3339, UTC.
    pub generated_at: String,
    /// Two to four of the line's words, in its order, naming the item's
    /// subject. Empty in a record from before the rung.
    #[serde(default)]
    pub tag: String,
    /// A headline that stands in for the title: at most ten words, in the
    /// same shape for every item.
    pub line: String,
    /// One sentence that extends the line: what and why, or what and on
    /// what setup.
    pub gist: String,
    /// Two to four sentences, the first the gist: how, on what setup, with
    /// what numbers, and what is left open. Empty in a record from before
    /// the rung.
    #[serde(default)]
    pub summary: String,
    pub coverage: Coverage,
    /// Why a record was kept although a check failed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

/// How each rung sits inside the next, as the `semantic-zoom` crate measures it:
/// the share of the shorter text's content words found, in order, in the
/// longer one.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Coverage {
    /// The title into the line. Measured, not required: titles are written
    /// by people and the line is written freely. A low value marks a line
    /// that says something the title does not.
    pub title: f64,
    /// The tag into the line. Measured, not required.
    #[serde(default)]
    pub tag: f64,
    /// The line into the gist. Measured, not required.
    pub line: f64,
    /// The gist into the summary. Measured, not required.
    #[serde(default)]
    pub summary: f64,
}

/// The records of one target, by item number.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct Ladders {
    pub records: BTreeMap<u64, Record>,
}

impl Ladders {
    /// Reads a JSONL file, one record per line. A missing file is empty.
    pub fn load(path: &Path) -> Result<Ladders> {
        let text = match std::fs::read_to_string(path) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Ladders::default()),
            Err(e) => return Err(e).with_context(|| format!("reading {}", path.display())),
        };
        let mut records = BTreeMap::new();
        for (i, line) in text.lines().enumerate() {
            if line.trim().is_empty() {
                continue;
            }
            let record: Record = serde_json::from_str(line)
                .with_context(|| format!("{}:{}: not a ladder record", path.display(), i + 1))?;
            records.insert(record.number, record);
        }
        Ok(Ladders { records })
    }

    /// Writes the records, one line each, by item number.
    pub fn save(&self, path: &Path) -> Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
        }
        let mut out = String::new();
        for record in self.records.values() {
            out.push_str(&serde_json::to_string(record)?);
            out.push('\n');
        }
        std::fs::write(path, out).with_context(|| format!("writing {}", path.display()))
    }

    /// The record that still describes `item`: written from the same text
    /// under the same prompt version.
    pub fn current(&self, item: &Item) -> Option<&Record> {
        self.records
            .get(&item.number)
            .filter(|r| r.prompt == PROMPT_VERSION && r.text_sha == text_sha(item))
    }
}

/// What the model is shown about an item, and what the record's hash is
/// over: its kind, title, labels, commit headlines and description.
pub fn source_text(item: &Item) -> String {
    let mut text = String::new();
    let _ = writeln!(text, "Kind: {}", kind_name(item.kind));
    let _ = writeln!(text, "Title: {}", item.title.trim());
    if !item.labels.is_empty() {
        let _ = writeln!(text, "Labels: {}", item.labels.join(", "));
    }
    if let Some(change) = &item.change
        && !change.commits.is_empty()
    {
        text.push_str("Commit headlines:\n");
        for commit in change.commits.iter().take(30) {
            let _ = writeln!(text, "- {}", commit.headline.trim());
        }
    }
    text.push_str("Description:\n");
    let body = item.body.trim();
    if body.is_empty() {
        text.push_str("(none)\n");
    } else if body.len() > MAX_DESCRIPTION {
        let mut cut = MAX_DESCRIPTION;
        while !body.is_char_boundary(cut) {
            cut -= 1;
        }
        text.push_str(&body[..cut]);
        text.push_str("\n[the description is cut here]\n");
    } else {
        text.push_str(body);
        text.push('\n');
    }
    text
}

/// The hash a record is keyed by: sha256 of [`source_text`], as hex.
pub fn text_sha(item: &Item) -> String {
    hex(&Sha256::digest(source_text(item).as_bytes()))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().fold(String::new(), |mut s, b| {
        let _ = write!(s, "{b:02x}");
        s
    })
}

fn kind_name(kind: ItemKind) -> &'static str {
    match kind {
        ItemKind::Change => "pull request",
        ItemKind::Issue => "issue",
    }
}

/// The instructions, the same for every item of a target.
pub fn system(about: Option<&str>) -> String {
    let about = about
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("a software project");
    format!(
        "You write short, factual descriptions of GitHub issues and pull requests for a page that \
         ranks a repository's open work. The repository: {about} Write only from the title, \
         labels, description and commit headlines given. Add no facts and judge no quality. Do not \
         address the reader, do not say what the description lacks, do not name people or \
         accounts, and do not remark on how the description was written. Use the item's own \
         terms: functions, models, backends, hardware, numbers. Plain prose: no Markdown, no \
         lists, no quotation marks around code. ASCII only: x for a times sign, - for a dash, us \
         for microseconds, ^2 for squared, and plain quotes. Return JSON with four fields, each \
         growing out of the one before. tag: 2 to 4 words naming the item's subject, its most \
         specific terms (a model, a function, a backend, a format), taken from the line in the \
         line's order, so that the line grows out of the tag; no verb, unless the line has no \
         other subject. line: a headline of \
         at most 10 words and about 60 characters that stands in for the title in a list, so \
         write every line in the same shape: for a pull request, or an issue that asks for \
         something, an imperative verb first (Add, Fix, Use, Allow) and then the thing; for an \
         issue that reports a failure, the subject and what it does, with the setup when it fits. \
         Prefer the concrete to the general: a name, a size, a number, a backend. Leave out \
         framing such as the kind of item, \"Model request\" or \"Dependabot\", and claims of \
         quality. gist: 12 to 20 words, one sentence that grows out of the line: it keeps the \
         line's words in their order and adds the why, the setup or the number the line could \
         not carry, so that the line is still readable inside it. summary: 2 to 4 sentences, 30 \
         to 70 words: the gist word for word as the first sentence, then what a reviewer would \
         want next: how it is done or how it fails, on what setup, the numbers the item gives, \
         and the follow-up work it names. Say nothing about what the description leaves out."
    )
}

/// The shape of an answer.
pub fn schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "tag": {"type": "string"},
            "line": {"type": "string"},
            "gist": {"type": "string"},
            "summary": {"type": "string"}
        },
        "required": ["tag", "line", "gist", "summary"],
        "additionalProperties": false
    })
}

/// One item to ask about.
#[derive(Debug, Clone, PartialEq)]
pub struct Question {
    /// Unique within a run: `pr-123`, `issue-45`.
    pub key: String,
    pub prompt: String,
}

/// What came back for one question.
#[derive(Debug, Clone, PartialEq)]
pub struct Answer {
    pub key: String,
    /// The object the model returned, or why there is none.
    pub outcome: Result<Value, String>,
}

/// Something that answers questions with a model: the `llm-labeling`
/// runner today, a Message Batches client later, a fake in tests.
pub trait Generator {
    /// The model's name, as the transport knows it; recorded with each rung.
    fn model(&self) -> &str;
    /// Asks every question once. Returns an answer for each key that was
    /// attempted; a key that is missing was not asked (the run stopped).
    fn generate(&self, system: &str, schema: &Value, questions: &[Question])
    -> Result<Vec<Answer>>;
}

/// A generator for a dry run, which asks nothing.
pub struct Dry;

impl Generator for Dry {
    fn model(&self) -> &str {
        "none"
    }

    fn generate(&self, _: &str, _: &Value, _: &[Question]) -> Result<Vec<Answer>> {
        Ok(Vec::new())
    }
}

/// The `llm-labeling` runner: questions in as JSONL, verdicts out, over
/// `claude -p` with the subscription. Its own system prompt replaces Claude
/// Code's (`CLAUDE_LABELING_SLIM=1`) so a call carries only what is asked.
pub struct Runner {
    pub bin: PathBuf,
    pub model: String,
    pub concurrency: usize,
    /// Where the questions and the verdict log go. The log is also the
    /// runner's own cache: a question it already answered is not asked
    /// again. One directory per prompt version, since the runner treats
    /// the same item under a new prompt as a re-ask and refuses it.
    pub work_dir: PathBuf,
    /// Ask again about items the log already answers (`--force`).
    pub reask: bool,
}

impl Runner {
    /// The runner named, or `$LLM_LABELING_RUNNER`, or `llm-labeling` on
    /// the path.
    pub fn find(
        bin: Option<PathBuf>,
        model: String,
        concurrency: usize,
        work_dir: PathBuf,
        reask: bool,
    ) -> Result<Runner> {
        let bin = match bin.or_else(|| std::env::var_os("LLM_LABELING_RUNNER").map(PathBuf::from)) {
            Some(bin) => bin,
            None => PathBuf::from("llm-labeling"),
        };
        let found = bin.components().count() > 1 && bin.exists()
            || Command::new(&bin)
                .arg("--version")
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .is_ok();
        if !found {
            bail!(
                "no llm-labeling runner at {}: build it in data-tools/llm-labeling with `cargo build \
                 --release`, then pass --runner or set LLM_LABELING_RUNNER",
                bin.display()
            );
        }
        Ok(Runner {
            bin,
            model,
            concurrency: concurrency.max(1),
            work_dir,
            reask,
        })
    }

    /// One line of the runner's questions file.
    pub fn question_json(&self, system: &str, schema: &Value, q: &Question) -> Value {
        let digest = hex(&Sha256::digest(
            json!({"model": self.model, "prompt": q.prompt, "schema": schema, "system": system})
                .to_string(),
        ));
        json!({
            "key": q.key,
            "digest": digest,
            "prompt": q.prompt,
            "schema": schema,
            "model": self.model,
            "system": system,
            "max_turns": 2,
            "timeout": 300.0,
            "retries": 1,
            "backoff": 3.0,
            "shown": [hex(&Sha256::digest(q.prompt.as_bytes()))],
        })
    }
}

/// A verdict line of the runner's output; see llm-labeling's `question.rs`.
#[derive(Debug, Deserialize)]
struct Verdict {
    key: String,
    outcome: String,
    #[serde(default)]
    result: Option<Value>,
    #[serde(default)]
    error: Option<String>,
}

impl Generator for Runner {
    fn model(&self) -> &str {
        &self.model
    }

    fn generate(
        &self,
        system: &str,
        schema: &Value,
        questions: &[Question],
    ) -> Result<Vec<Answer>> {
        std::fs::create_dir_all(&self.work_dir)
            .with_context(|| format!("creating {}", self.work_dir.display()))?;
        let questions_path = self.work_dir.join("questions.jsonl");
        let mut lines = String::new();
        for q in questions {
            lines.push_str(&self.question_json(system, schema, q).to_string());
            lines.push('\n');
        }
        std::fs::write(&questions_path, lines)
            .with_context(|| format!("writing {}", questions_path.display()))?;
        let verdicts_path = self.work_dir.join("verdicts.jsonl");
        let mut command = Command::new(&self.bin);
        command
            .arg("run")
            .arg("--questions")
            .arg(&questions_path)
            .arg("--verdicts")
            .arg(&verdicts_path)
            .arg("--concurrency")
            .arg(self.concurrency.to_string());
        if self.reask {
            command.arg("--allow-reask").arg("--no-reuse");
        }
        let output = command
            .env("CLAUDE_LABELING_SLIM", "1")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .output()
            .with_context(|| format!("running {}", self.bin.display()))?;
        let code = output.status.code().unwrap_or(-1);
        if code == 64 {
            bail!("{} refused the questions (exit 64)", self.bin.display());
        }
        let stdout = String::from_utf8_lossy(&output.stdout);
        let mut answers = Vec::new();
        for line in stdout.lines().filter(|l| !l.trim().is_empty()) {
            let v: Verdict = serde_json::from_str(line)
                .with_context(|| format!("unexpected line from {}: {line}", self.bin.display()))?;
            let outcome = match (v.outcome.as_str(), v.result) {
                ("ok", Some(result)) => Ok(result),
                ("ok", None) => Err("ok without a result".to_string()),
                ("paused" | "aborted", _) => continue,
                (other, _) => Err(format!("{other}: {}", v.error.unwrap_or_default())),
            };
            answers.push(Answer {
                key: v.key,
                outcome,
            });
        }
        if !matches!(code, 0 | 1) {
            eprintln!(
                "warning: {} exited {code}; {} of {} answered",
                self.bin.display(),
                answers.len(),
                questions.len()
            );
        }
        Ok(answers)
    }
}

/// The result of checking one answer.
#[derive(Debug, Clone, PartialEq)]
pub struct Check {
    pub coverage: Coverage,
    /// Empty when the answer passes.
    pub problems: Vec<String>,
}

/// The rungs of an answer, in order.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rungs<'a> {
    pub tag: &'a str,
    pub line: &'a str,
    pub gist: &'a str,
    pub summary: &'a str,
}

/// Checks the rungs' size bands, and measures how the title sits in the
/// line and each rung in the next.
pub fn check(title: &str, rungs: Rungs) -> Check {
    let Rungs {
        tag,
        line,
        gist,
        summary,
    } = rungs;
    let mut problems = Vec::new();
    let tag_words = semantic_zoom::words(tag);
    let line_words = semantic_zoom::words(line);
    let gist_words = semantic_zoom::words(gist);
    let summary_words = semantic_zoom::words(summary);
    if !(TAG_WORDS.0..=TAG_WORDS.1).contains(&tag_words.len()) {
        problems.push(format!(
            "the tag has {} words; it should have 2 to 4",
            tag_words.len()
        ));
    }
    if line_words.is_empty() || line_words.len() > LINE_WORDS {
        problems.push(format!(
            "the line has {} words; it should have at most 10",
            line_words.len()
        ));
    } else if line.chars().count() > LINE_CHARS {
        problems.push(format!(
            "the line is {} characters; it should be about 60",
            line.chars().count()
        ));
    }
    if !(GIST_WORDS.0..=GIST_WORDS.1).contains(&gist_words.len()) {
        problems.push(format!(
            "the gist has {} words; it should have 12 to 20",
            gist_words.len()
        ));
    }
    if !(SUMMARY_WORDS.0..=SUMMARY_WORDS.1).contains(&summary_words.len()) {
        problems.push(format!(
            "the summary has {} words; it should have 30 to 70",
            summary_words.len()
        ));
    }
    // The records are committed as ASCII, like the fixtures; a model
    // copies signs from the item's text otherwise.
    let odd: BTreeSet<char> = [tag, line, gist, summary]
        .iter()
        .flat_map(|text| text.chars())
        .filter(|c| !c.is_ascii())
        .collect();
    if !odd.is_empty() {
        problems.push(format!(
            "the text has characters outside ASCII ({}); write ASCII only: x for a times sign, \
             - for a dash, us for microseconds, ^2 for squared, and plain quotes",
            odd.iter()
                .map(|c| format!("U+{:04X}", *c as u32))
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }
    Check {
        coverage: Coverage {
            title: semantic_zoom::align(title, line).coverage,
            tag: semantic_zoom::align_words(&tag_words, &line_words).coverage,
            line: semantic_zoom::align_words(&line_words, &gist_words).coverage,
            summary: semantic_zoom::align_words(&gist_words, &summary_words).coverage,
        },
        problems,
    }
}

/// What a run should do.
#[derive(Debug, Clone, Default)]
pub struct Options {
    /// Only these items; empty means every open item.
    pub numbers: Vec<u64>,
    /// At most this many items asked.
    pub limit: Option<usize>,
    /// Ask again for items whose record is current.
    pub force: bool,
    /// Say what would be asked and ask nothing.
    pub dry_run: bool,
}

/// What a run did.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Outcome {
    /// Open items in scope.
    pub open: usize,
    /// Of those, with a current record before the run.
    pub current: usize,
    /// Asked this run.
    pub asked: usize,
    /// Records written, with or without a note.
    pub written: usize,
    /// Written with a note: a check still failed after a second ask.
    pub noted: usize,
    /// Not answered, with why.
    pub failed: Vec<(u64, String)>,
}

/// Writes the rungs of the open items that have none, or stale ones, into
/// `ladders`. An answer that fails its check is asked for once more, with
/// the problems quoted; if it still fails the better of the two is kept
/// with a note. The caller saves the file.
pub fn run(
    items: &[Item],
    about: Option<&str>,
    generator: &dyn Generator,
    ladders: &mut Ladders,
    options: &Options,
    out: &mut dyn Write,
) -> Result<Outcome> {
    let mut open: Vec<&Item> = items
        .iter()
        .filter(|i| i.state == ItemState::Open)
        .filter(|i| options.numbers.is_empty() || options.numbers.contains(&i.number))
        .collect();
    open.sort_by_key(|i| i.number);
    let mut outcome = Outcome {
        open: open.len(),
        ..Outcome::default()
    };
    let mut wanted: Vec<&Item> = Vec::new();
    for item in &open {
        if ladders.current(item).is_some() {
            outcome.current += 1;
            if !options.force {
                continue;
            }
        }
        wanted.push(item);
    }
    if let Some(limit) = options.limit {
        wanted.truncate(limit);
    }
    writeln!(
        out,
        "{} open items, {} with a current record; asking about {}{}",
        outcome.open,
        outcome.current,
        wanted.len(),
        if options.dry_run {
            " (dry run, asking nothing)"
        } else {
            ""
        }
    )?;
    if options.dry_run || wanted.is_empty() {
        return Ok(outcome);
    }

    let system = system(about);
    let schema = schema();
    let by_key: BTreeMap<String, &Item> = wanted.iter().map(|i| (key(i), *i)).collect();
    let questions: Vec<Question> = wanted
        .iter()
        .map(|i| Question {
            key: key(i),
            prompt: source_text(i),
        })
        .collect();
    outcome.asked = questions.len();
    let first = generator.generate(&system, &schema, &questions)?;

    // A failed check is asked once more, with the problems quoted.
    let mut best: BTreeMap<String, (Value, Check)> = BTreeMap::new();
    let mut again: Vec<Question> = Vec::new();
    let mut failed: BTreeMap<String, String> = BTreeMap::new();
    for answer in first {
        let Some(item) = by_key.get(&answer.key) else {
            continue;
        };
        match checked(item, answer.outcome) {
            Ok((value, check)) => {
                if !check.problems.is_empty() {
                    again.push(Question {
                        key: format!("{}-again", answer.key),
                        prompt: repair_prompt(&source_text(item), &value, &check.problems),
                    });
                }
                best.insert(answer.key, (value, check));
            }
            Err(why) => {
                failed.insert(answer.key, why);
            }
        }
    }
    if !again.is_empty() {
        for mut answer in generator.generate(&system, &schema, &again)? {
            let Some(first) = answer.key.strip_suffix("-again") else {
                continue;
            };
            answer.key = first.to_string();
            let Some(item) = by_key.get(&answer.key) else {
                continue;
            };
            if let Ok((value, check)) = checked(item, answer.outcome)
                && best
                    .get(&answer.key)
                    .is_none_or(|(_, earlier)| better(&check, earlier))
            {
                best.insert(answer.key, (value, check));
            }
        }
    }

    let now = jiff::Timestamp::now().to_string();
    let mut recorded: BTreeSet<String> = BTreeSet::new();
    for (k, (value, check)) in best {
        let item = by_key[&k];
        let rung = |name: &str| value[name].as_str().unwrap_or_default().trim().to_string();
        let (tag, line, gist, summary) = (rung("tag"), rung("line"), rung("gist"), rung("summary"));
        // An empty rung is never recorded: the page would show nothing
        // where it shows the title without a record.
        if [&tag, &line, &gist, &summary].iter().any(|r| r.is_empty()) {
            failed.insert(k, "the answer has an empty rung".to_string());
            continue;
        }
        let note = (!check.problems.is_empty()).then(|| check.problems.join("; "));
        outcome.noted += note.is_some() as usize;
        outcome.written += 1;
        ladders.records.insert(
            item.number,
            Record {
                repo: item.repo.clone(),
                number: item.number,
                kind: item.kind,
                text_sha: text_sha(item),
                prompt: PROMPT_VERSION.to_string(),
                model: generator.model().to_string(),
                generated_at: now.clone(),
                tag,
                line,
                gist,
                summary,
                coverage: check.coverage,
                note,
            },
        );
        recorded.insert(k);
    }
    // Every item asked about that got no usable answer in this run failed,
    // whether its answer was bad, empty or never came. A record it had
    // before stays as the fallback: a current one when the ask was forced,
    // a stale one otherwise, which the page passes over for the title.
    for q in &questions {
        if !recorded.contains(&q.key) {
            let why = failed
                .remove(&q.key)
                .unwrap_or_else(|| "not answered".to_string());
            outcome.failed.push((by_key[&q.key].number, why));
        }
    }
    writeln!(
        out,
        "{} written ({} with a note), {} failed",
        outcome.written,
        outcome.noted,
        outcome.failed.len()
    )?;
    for (number, why) in &outcome.failed {
        writeln!(out, "  #{number}: {why}")?;
    }
    Ok(outcome)
}

/// A question's key: the item, the prompt version and the start of the
/// text hash, so that a changed text or prompt is a new question to a
/// transport that remembers its answers, and an unchanged one is the same.
fn key(item: &Item) -> String {
    let kind = match item.kind {
        ItemKind::Change => "pr",
        ItemKind::Issue => "issue",
    };
    format!(
        "{kind}-{}-{PROMPT_VERSION}-{}",
        item.number,
        &text_sha(item)[..8]
    )
}

/// An answer as an object with every rung, checked against the item.
fn checked(item: &Item, outcome: Result<Value, String>) -> Result<(Value, Check), String> {
    let value = outcome?;
    let (Some(tag), Some(line), Some(gist), Some(summary)) = (
        value["tag"].as_str(),
        value["line"].as_str(),
        value["gist"].as_str(),
        value["summary"].as_str(),
    ) else {
        return Err("the answer lacks a rung".to_string());
    };
    let rungs = Rungs {
        tag: tag.trim(),
        line: line.trim(),
        gist: gist.trim(),
        summary: summary.trim(),
    };
    let check = check(&item.title, rungs);
    Ok((value, check))
}

/// Whether `a` is the better of two checked answers: fewer problems, then
/// more of each rung anchored in the next, then more of the title in the
/// line.
fn better(a: &Check, b: &Check) -> bool {
    let key = |c: &Check| {
        let nested = c.coverage.tag + c.coverage.line + c.coverage.summary;
        (c.problems.len(), -nested, -c.coverage.title)
    };
    key(a) < key(b)
}

fn repair_prompt(source: &str, previous: &Value, problems: &[String]) -> String {
    let mut prompt = source.to_string();
    prompt.push_str("\nA previous answer was:\n");
    prompt.push_str(&previous.to_string());
    prompt.push_str("\nIt had these problems:\n");
    for p in problems {
        let _ = writeln!(prompt, "- {p}");
    }
    prompt.push_str("Write the answer again, keeping to the rules.\n");
    prompt
}

/// The coverage table of a file's records against the snapshot's open
/// items: how many are current, stale or missing, and the quartiles of
/// each pair's coverage.
pub fn table(items: &[Item], ladders: &Ladders) -> String {
    let open: Vec<&Item> = items
        .iter()
        .filter(|i| i.state == ItemState::Open)
        .collect();
    let mut current = 0;
    let mut stale = 0;
    let mut missing = 0;
    let mut pairs: [Vec<f64>; 4] = Default::default();
    let mut noted = 0;
    for item in &open {
        match (ladders.current(item), ladders.records.get(&item.number)) {
            (Some(record), _) => {
                current += 1;
                pairs[0].push(record.coverage.title);
                pairs[1].push(record.coverage.tag);
                pairs[2].push(record.coverage.line);
                pairs[3].push(record.coverage.summary);
                noted += record.note.is_some() as usize;
            }
            (None, Some(_)) => stale += 1,
            (None, None) => missing += 1,
        }
    }
    let mut out = format!(
        "open items {}: current {current}, stale {stale}, missing {missing}; records with a note {noted}\n",
        open.len()
    );
    let names = [
        "title into line",
        "tag into line",
        "line into gist",
        "gist into summary",
    ];
    for (name, values) in names.iter().zip(pairs.iter_mut()) {
        values.sort_by(f64::total_cmp);
        let q = |p: f64| -> String {
            if values.is_empty() {
                return "-".to_string();
            }
            format!(
                "{:.2}",
                values[((values.len() - 1) as f64 * p).round() as usize]
            )
        };
        let _ = writeln!(
            out,
            "{name} coverage, current records: p10 {} median {} p90 {}",
            q(0.1),
            q(0.5),
            q(0.9)
        );
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Change, Commit};
    use std::cell::RefCell;

    fn item(number: u64, kind: ItemKind, title: &str, body: &str) -> Item {
        let at: jiff::Timestamp = "2026-01-01T00:00:00Z".parse().unwrap();
        let change = (kind == ItemKind::Change).then(|| Change {
            draft: false,
            merged_at: None,
            base_ref: "main".into(),
            base_sha: "b".into(),
            head_ref: "h".into(),
            head_sha: "h".into(),
            head_repo: None,
            additions: 1,
            deletions: 0,
            file_count: 1,
            commit_count: 1,
            files: vec![],
            commits: vec![Commit {
                sha: "c".into(),
                headline: "the one commit".into(),
                author: None,
                authored_at: at,
            }],
            closes: vec![],
        });
        Item {
            repo: "o/r".into(),
            number,
            kind,
            url: format!("https://github.com/o/r/{number}"),
            title: title.into(),
            body: body.into(),
            author: None,
            state: ItemState::Open,
            state_reason: None,
            created_at: at,
            updated_at: at,
            closed_at: None,
            labels: vec!["bug".into()],
            thumbs_up: 0,
            comment_count: 0,
            change,
        }
    }

    /// One round of scripted answers: key, then the object or the error.
    type Round = Vec<(String, Result<Value, String>)>;

    /// Answers each question from a script, in order of the calls.
    struct Fake {
        script: RefCell<Vec<Round>>,
        calls: RefCell<Vec<Vec<Question>>>,
    }

    impl Fake {
        fn new(script: Vec<Vec<(&str, Result<Value, String>)>>) -> Fake {
            Fake {
                script: RefCell::new(
                    script
                        .into_iter()
                        .map(|round| round.into_iter().map(|(k, v)| (k.to_string(), v)).collect())
                        .collect(),
                ),
                calls: RefCell::new(Vec::new()),
            }
        }
    }

    impl Generator for Fake {
        fn model(&self) -> &str {
            "fake"
        }
        fn generate(&self, _: &str, _: &Value, questions: &[Question]) -> Result<Vec<Answer>> {
            self.calls.borrow_mut().push(questions.to_vec());
            let mut script = self.script.borrow_mut();
            if script.is_empty() {
                return Ok(Vec::new());
            }
            // Script keys are the short `pr-1` form, matched to the
            // question whose key starts with them.
            Ok(script
                .remove(0)
                .into_iter()
                .map(|(short, outcome)| {
                    let key = questions
                        .iter()
                        .map(|q| q.key.clone())
                        .find(|k| k.starts_with(&format!("{short}-")))
                        .unwrap_or(short);
                    Answer { key, outcome }
                })
                .collect())
        }
    }

    const GIST: &str = "Adds a backward pass to the fused layer_norm, which used apply_op3_no_bwd, \
        so loss.backward() silently returned no gradient.";
    const LINE: &str = "Add a backward pass to the fused layer_norm";
    const TAG: &str = "fused layer_norm";
    /// What a summary adds to its gist in these tests.
    const MORE: &str = "The pass is a custom op with a kernel on CPU and CUDA, and a test \
        compares its gradients with the unfused layer norm's to 1e-5. Metal is left for later.";

    fn summary(gist: &str) -> String {
        format!("{gist} {MORE}")
    }

    fn rungs<'a>(line: &'a str, gist: &'a str, summary: &'a str) -> Rungs<'a> {
        Rungs {
            tag: TAG,
            line,
            gist,
            summary,
        }
    }

    fn answer(line: &str, gist: &str) -> Value {
        json!({"tag": TAG, "line": line, "gist": gist, "summary": summary(gist)})
    }

    #[test]
    fn source_text_and_hash_follow_the_text() {
        let a = item(1, ItemKind::Change, "Fix it", "Body.");
        let text = source_text(&a);
        assert!(text.starts_with("Kind: pull request\nTitle: Fix it\nLabels: bug\n"));
        assert!(text.contains("Commit headlines:\n- the one commit\n"));
        assert!(text.ends_with("Description:\nBody.\n"));
        let sha = text_sha(&a);
        assert_eq!(sha.len(), 64);
        assert_eq!(sha, text_sha(&a));
        let mut b = a.clone();
        b.body.push_str(" More.");
        assert_ne!(sha, text_sha(&b));
        let empty = item(2, ItemKind::Issue, "T", "  ");
        assert!(source_text(&empty).ends_with("Description:\n(none)\n"));
    }

    #[test]
    fn check_measures_every_pair_and_passes_texts_in_band() {
        let full = summary(GIST);
        let c = check(
            "Add backward pass to fused layer_norm",
            rungs(LINE, GIST, &full),
        );
        assert!(c.problems.is_empty(), "{:?}", c.problems);
        assert_eq!(c.coverage.title, 1.0);
        assert_eq!(c.coverage.tag, 1.0);
        // "Add" in the line against "Adds" in the gist: no stemming.
        assert!((c.coverage.line - 0.8).abs() < 1e-12, "{}", c.coverage.line);
        assert_eq!(c.coverage.summary, 1.0);
    }

    #[test]
    fn check_names_the_bands() {
        let long_line = "one two three four five six seven eight nine ten eleven twelve thirteen";
        let full = summary(GIST);
        let c = check("t", rungs(long_line, "too short", &full));
        assert_eq!(c.problems.len(), 2, "{:?}", c.problems);
        assert!(c.problems[0].contains("line has 13 words"));
        assert!(c.problems[1].contains("gist has 2 words"));
        let wide = "supercalifragilisticexpialidocious ".repeat(3);
        let c = check("t", rungs(wide.trim(), GIST, &full));
        assert_eq!(c.problems.len(), 1, "{:?}", c.problems);
        assert!(c.problems[0].contains("characters"), "{:?}", c.problems);
        let c = check(
            "t",
            Rungs {
                tag: "one two three four five six",
                ..rungs(LINE, GIST, GIST)
            },
        );
        assert_eq!(c.problems.len(), 2, "{:?}", c.problems);
        assert!(c.problems[0].contains("tag has 6 words"));
        assert!(
            c.problems[1].starts_with("the summary has") && c.problems[1].ends_with("30 to 70"),
            "{:?}",
            c.problems
        );
    }

    #[test]
    fn run_writes_current_records_and_skips_them_next_time() {
        let items = vec![
            item(
                1,
                ItemKind::Change,
                "Add backward pass to fused layer_norm",
                "b",
            ),
            item(2, ItemKind::Issue, "Something else", "b"),
        ];
        let fake = Fake::new(vec![vec![
            ("pr-1", Ok(answer(LINE, GIST))),
            ("issue-2", Err("failed: timed out".into())),
        ]]);
        let mut ladders = Ladders::default();
        let mut out = Vec::new();
        let outcome = run(
            &items,
            Some("Candle."),
            &fake,
            &mut ladders,
            &Options::default(),
            &mut out,
        )
        .unwrap();
        assert_eq!(outcome.open, 2);
        assert_eq!(outcome.asked, 2);
        assert_eq!(outcome.written, 1);
        assert_eq!(outcome.failed, vec![(2, "failed: timed out".to_string())]);
        let record = &ladders.records[&1];
        assert_eq!(record.model, "fake");
        assert_eq!(record.prompt, PROMPT_VERSION);
        assert_eq!(record.gist, GIST);
        assert_eq!(record.line, LINE);
        assert!(record.note.is_none());
        assert_eq!(ladders.current(&items[0]).map(|r| r.number), Some(1));
        let text = String::from_utf8(out).unwrap();
        assert!(text.contains("asking about 2"), "{text}");
        assert!(text.contains("#2: failed: timed out"), "{text}");

        // The second run asks only about the item without a record.
        let fake = Fake::new(vec![vec![("issue-2", Ok(answer(LINE, GIST)))]]);
        let outcome = run(
            &items,
            None,
            &fake,
            &mut ladders,
            &Options::default(),
            &mut Vec::new(),
        )
        .unwrap();
        assert_eq!((outcome.current, outcome.asked, outcome.written), (1, 1, 1));
        let calls = fake.calls.borrow();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].len(), 1);
        assert!(
            calls[0][0]
                .key
                .starts_with(&format!("issue-2-{PROMPT_VERSION}-")),
            "{}",
            calls[0][0].key
        );

        // A changed body makes the record stale.
        let mut changed = items.clone();
        changed[0].body.push_str(" more");
        let outcome = run(
            &changed,
            None,
            &Fake::new(vec![]),
            &mut ladders,
            &Options {
                dry_run: true,
                ..Options::default()
            },
            &mut Vec::new(),
        )
        .unwrap();
        assert_eq!((outcome.current, outcome.asked), (1, 0));
    }

    #[test]
    fn run_asks_again_after_a_failed_check_and_keeps_the_better_answer() {
        let items = vec![item(7, ItemKind::Change, "Add backward pass", "b")];
        let bad = answer(LINE, "Far too short");
        let good = answer(LINE, GIST);
        let fake = Fake::new(vec![
            vec![("pr-7", Ok(bad.clone()))],
            vec![("pr-7", Ok(good))],
        ]);
        let mut ladders = Ladders::default();
        let outcome = run(
            &items,
            None,
            &fake,
            &mut ladders,
            &Options::default(),
            &mut Vec::new(),
        )
        .unwrap();
        assert_eq!((outcome.written, outcome.noted), (1, 0));
        assert_eq!(ladders.records[&7].gist, GIST);
        let calls = fake.calls.borrow();
        assert_eq!(calls.len(), 2);
        assert!(
            calls[1][0]
                .prompt
                .contains("It had these problems:\n- the gist has 3 words"),
            "{}",
            calls[1][0].prompt
        );
        assert!(calls[1][0].key.ends_with("-again"), "{}", calls[1][0].key);

        // Still failing: the record is kept with a note.
        let fake = Fake::new(vec![
            vec![("pr-7", Ok(bad.clone()))],
            vec![("pr-7", Ok(bad))],
        ]);
        let mut ladders = Ladders::default();
        let outcome = run(
            &items,
            None,
            &fake,
            &mut ladders,
            &Options::default(),
            &mut Vec::new(),
        )
        .unwrap();
        assert_eq!((outcome.written, outcome.noted), (1, 1));
        assert!(
            ladders.records[&7]
                .note
                .as_deref()
                .unwrap()
                .contains("3 words")
        );
    }

    #[test]
    fn run_counts_a_forced_refresh_that_got_no_answer_as_failed() {
        let items = vec![item(
            1,
            ItemKind::Change,
            "Add backward pass to fused layer_norm",
            "b",
        )];
        let mut ladders = Ladders::default();
        ladders.records.insert(
            1,
            Record {
                repo: items[0].repo.clone(),
                number: 1,
                kind: ItemKind::Change,
                text_sha: text_sha(&items[0]),
                prompt: PROMPT_VERSION.into(),
                model: "opus".into(),
                generated_at: "2026-01-01T00:00:00Z".into(),
                tag: TAG.into(),
                line: LINE.into(),
                gist: GIST.into(),
                summary: summary(GIST),
                coverage: Coverage {
                    title: 1.0,
                    tag: 1.0,
                    line: 1.0,
                    summary: 1.0,
                },
                note: None,
            },
        );
        let before = ladders.records[&1].clone();
        assert!(ladders.current(&items[0]).is_some());
        let forced = Options {
            force: true,
            ..Options::default()
        };
        let mut out = Vec::new();
        // A bad answer to a forced ask: the item failed, and the record it
        // had stays as the fallback.
        let fake = Fake::new(vec![vec![("pr-1", Err("failed: timed out".into()))]]);
        let outcome = run(&items, None, &fake, &mut ladders, &forced, &mut out).unwrap();
        assert_eq!(outcome.asked, 1);
        assert_eq!(outcome.written, 0);
        assert_eq!(outcome.failed, vec![(1, "failed: timed out".to_string())]);
        assert_eq!(ladders.records[&1], before);
        // No answer at all counts the same way.
        let fake = Fake::new(vec![vec![]]);
        let outcome = run(&items, None, &fake, &mut ladders, &forced, &mut out).unwrap();
        assert_eq!(outcome.failed, vec![(1, "not answered".to_string())]);
        assert_eq!(ladders.records[&1], before);
    }

    #[test]
    fn ladders_round_trip_through_a_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ladders").join("o-r.jsonl");
        assert_eq!(Ladders::load(&path).unwrap(), Ladders::default());
        let mut ladders = Ladders::default();
        ladders.records.insert(
            3,
            Record {
                repo: "o/r".into(),
                number: 3,
                kind: ItemKind::Issue,
                text_sha: "abc".into(),
                prompt: PROMPT_VERSION.into(),
                model: "opus".into(),
                generated_at: "2026-01-01T00:00:00Z".into(),
                tag: "t".into(),
                line: "l".into(),
                gist: "g".into(),
                summary: "s".into(),
                coverage: Coverage {
                    title: 0.5,
                    tag: 1.0,
                    line: 1.0,
                    summary: 1.0,
                },
                note: None,
            },
        );
        ladders.save(&path).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert_eq!(text.lines().count(), 1);
        assert!(!text.contains("note"));
        assert_eq!(Ladders::load(&path).unwrap(), ladders);
        // A record from before the tag and the summary reads with them
        // empty.
        let old = text
            .replace(r#""tag":"t","#, "")
            .replace(r#","summary":"s""#, "")
            .replace(r#""tag":1.0,"#, "")
            .replace(r#","summary":1.0"#, "");
        assert!(!old.contains("summary") && !old.contains("tag"), "{old}");
        std::fs::write(&path, old).unwrap();
        let record = &Ladders::load(&path).unwrap().records[&3];
        assert_eq!((record.tag.as_str(), record.summary.as_str()), ("", ""));
        assert_eq!(record.coverage.tag, 0.0);
    }

    #[test]
    fn runner_questions_have_the_fields_the_runner_wants() {
        let runner = Runner {
            bin: "llm-labeling".into(),
            model: "opus".into(),
            concurrency: 4,
            work_dir: "x".into(),
            reask: false,
        };
        let q = Question {
            key: "pr-1".into(),
            prompt: "p".into(),
        };
        let line = runner.question_json("sys", &schema(), &q);
        for field in [
            "key",
            "digest",
            "prompt",
            "schema",
            "model",
            "system",
            "max_turns",
            "timeout",
            "retries",
            "backoff",
            "shown",
        ] {
            assert!(line.get(field).is_some(), "{field}");
        }
        assert_eq!(line["digest"].as_str().unwrap().len(), 64);
        assert_eq!(line["shown"].as_array().unwrap().len(), 1);
        let other = runner.question_json(
            "sys",
            &schema(),
            &Question {
                key: "pr-1".into(),
                prompt: "q".into(),
            },
        );
        assert_ne!(line["digest"], other["digest"]);
    }

    #[test]
    fn table_counts_records_against_items() {
        let items = vec![
            item(1, ItemKind::Change, "A", "b"),
            item(2, ItemKind::Issue, "B", "b"),
            item(3, ItemKind::Issue, "C", "b"),
        ];
        let mut ladders = Ladders::default();
        let fake = Fake::new(vec![vec![("pr-1", Ok(answer(LINE, GIST)))]]);
        run(
            &items,
            None,
            &fake,
            &mut ladders,
            &Options {
                numbers: vec![1],
                ..Options::default()
            },
            &mut Vec::new(),
        )
        .unwrap();
        let mut stale = ladders.records[&1].clone();
        stale.number = 2;
        stale.text_sha = "old".into();
        ladders.records.insert(2, stale);
        let text = table(&items, &ladders);
        assert!(
            text.starts_with("open items 3: current 1, stale 1, missing 1;"),
            "{text}"
        );
    }
}
