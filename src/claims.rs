//! What a change's title and description say about its speed, the
//! hardware it was tested or measured on, benchmarks and tests.
//!
//! These are claims, not facts the tool has checked, and the report words
//! them that way ("the description says"). They don't affect the order.
//! Speed figures, benchmarks and tests are found the same way for every
//! target; the hardware names come from the target's `[claims]`.
//!
//! A speed figure compares two things: "1.9x faster", "32% slower",
//! "12 -> 9 ms", "from 20 to 43 tok/s", or the first row of a table with a
//! column before the change and one after it. A figure with nothing to
//! compare it with ("45 tok/s") isn't one, and neither is a bare ratio
//! ("4x4 tiles"). A figure shows a slowdown when it uses a word such as
//! "slower", or when a time goes up or a rate goes down.
//!
//! Speed measured by the tool itself, when there is some, belongs next to
//! these claims rather than in place of them, so that the report can show
//! both.

use std::sync::LazyLock;

use anyhow::Result;
use regex::Regex;
use serde::Serialize;

use crate::config;
use crate::fixes;
use crate::model::Item;

/// What a change's title and description say.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Claims {
    /// Speed figures, as written, title first, at most [`FIGURES`]:
    /// `1.9x faster`, `12 -> 9 ms`.
    pub speed: Vec<String>,
    /// Whether a figure shows a slowdown.
    pub slower: bool,
    /// Whether it says speed doesn't change: "no measurable regression",
    /// "within noise".
    pub unchanged: bool,
    /// The hardware it mentions, spelled as in the target's list.
    pub hardware: Vec<String>,
    /// Whether it shows or mentions a benchmark: a benchmark's output, a
    /// table of timings before and after, or the word.
    pub benchmark: bool,
    /// Whether it says tests were run or added.
    pub tests: bool,
}

impl Claims {
    /// Whether it says anything at all.
    pub fn any(&self) -> bool {
        !self.speed.is_empty()
            || self.unchanged
            || !self.hardware.is_empty()
            || self.benchmark
            || self.tests
    }
}

/// The most speed figures kept for a change.
pub const FIGURES: usize = 3;

/// A number as written in a figure: `1.9`, `12`, `1,024`.
const NUMBER: &str = r"\d+(?:[.,]\d+)?";

/// Units of time, which go down as code gets faster, alone or per step:
/// `ms`, `us/token`.
const TIMES: &str = r"(?:ns|us|\x{b5}s|ms|s|secs?|seconds?|mins?|minutes?)(?:\s*/\s*(?:iter|it|token|tok|step|call|op|run))?";

/// Units of rate, which go up as code gets faster: `tok/s`, `GB/s`.
const RATES: &str = r"(?:tok|tokens?|t|it|samples?|images?|[kmgt]?flops?|[kmgt]i?b)\s*/\s*s";

/// Units of memory, which go down as code gets leaner. They count only in
/// tables of before and after: in prose, "the pool grew from 8 to 20 GB"
/// describes the problem as often as the fix.
const MEMORY: &str = r"[kmgt]i?b|bytes";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Unit {
    Time,
    Rate,
    Memory,
}

impl Unit {
    fn of(unit: &str) -> Unit {
        static RATE: LazyLock<Regex> =
            LazyLock::new(|| Regex::new(&format!("(?i)^(?:{RATES})$")).expect("valid regex"));
        static SIZE: LazyLock<Regex> =
            LazyLock::new(|| Regex::new(&format!("(?i)^(?:{MEMORY})$")).expect("valid regex"));
        if RATE.is_match(unit) {
            Unit::Rate
        } else if SIZE.is_match(unit) {
            Unit::Memory
        } else {
            Unit::Time
        }
    }

    /// Whether going from `from` to `to` is slower (or larger).
    fn slower(self, from: f64, to: f64) -> bool {
        match self {
            Unit::Rate => to < from,
            Unit::Time | Unit::Memory => to > from,
        }
    }
}

static RATIO: LazyLock<Regex> = LazyLock::new(|| {
    let n = NUMBER;
    let words = r"faster|slower|speed-?ups?|quicker|less memory|(?:memory\s+)?(?:reduction|savings?)|fewer launches";
    // A ratio needs a word that says what it measures, after it or before
    // it, or parentheses of its own: "1.9x faster", "a speedup of 2x",
    // "(1.56x)". "4x4 tiles" has none.
    let ratio = format!(r"~?{n}(?:\s*(?:-|to)\s*~?{n})?\s*[x\x{{d7}}]");
    let after = format!(r"\s*(?:\*\*)?\s*(?:{words})\b");
    let before = r"\b(?:up to|(?:speed-?up|faster|slower)\s+of(?:\s+about)?)\s+";
    Regex::new(&format!(
        r"(?i){before}{ratio}(?:{after})?|{ratio}{after}|\(\s*{ratio}\s*\)"
    ))
    .expect("valid regex")
});

static PERCENT: LazyLock<Regex> = LazyLock::new(|| {
    let n = NUMBER;
    let words = r"faster|slower|speed-?ups?|less time|less memory|lower latency|higher throughput|more throughput|improvement|regression|slowdown|gain";
    Regex::new(&format!(
        r"(?i)[~+-]?{n}(?:\s*(?:-|to)\s*[~+-]?{n})?\s*%\s+(?:{words})\b"
    ))
    .expect("valid regex")
});

/// Two measurements of one unit, with an arrow between them or "from" and
/// "to" around the first: `12 -> 9 ms`, `from ~9 tok/s to ~32 tok/s`.
/// Without "from", "0.25 to 1 ms" is as often a range.
static ARROWS: LazyLock<[Regex; 2]> = LazyLock::new(|| {
    let n = NUMBER;
    let units = format!("{RATES}|{TIMES}");
    let pattern = |start: &str, between: &str| {
        Regex::new(&format!(
            r"(?i){start}~?(?P<from>{n})\s*(?P<first>{units})?\s*{between}\s*~?(?P<to>{n})\s*(?P<unit>{units})\b"
        ))
        .expect("valid regex")
    };
    [
        pattern("", r"(?:->|=>|\x{2192})"),
        pattern(r"\bfrom\s+", r"\bto\b"),
    ]
});

/// A cell of a table that is one measurement: `413.7 ms`, `**4.36 GB**`.
static CELL: LazyLock<Regex> = LazyLock::new(|| {
    let n = NUMBER;
    Regex::new(&format!(
        r"(?i)^[\s*`~]*(?P<number>{n})\s*(?P<unit>{RATES}|{TIMES}|{MEMORY})[\s*`]*$"
    ))
    .expect("valid regex")
});

/// Headers of a table's columns of measurements before and after the
/// change.
static BEFORE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\b(?:before|main|master|baseline|old)\b").expect("valid regex")
});
static AFTER: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\b(?:after|this (?:pr|branch|change)|pr(?: branch)?|new|fixed|patched)\b")
        .expect("valid regex")
});

/// A Markdown table's separator row: `|---|:---:|`.
static SEPARATOR: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^\s*\|?(?:\s*:?-+:?\s*\|)+\s*(?::?-+:?\s*)?$").expect("valid regex")
});

static SLOWER: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)slower|regression|slowdown").expect("valid regex"));

static UNCHANGED: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)\bno\s+(?:measurable\s+|noticeable\s+|significant\s+)?(?:regression|slowdown|performance\s+(?:cost|impact|change|regression)|speed\s+change|change\s+(?:to|in)\s+(?:decode\s+)?(?:speed|performance|throughput))\b|\b(?:performance|speed|throughput|latency)\s+(?:is\s+|stays\s+|remains\s+)?unchanged\b|\bwithin\s+(?:measurement\s+)?noise\b",
    )
    .expect("valid regex")
});

static BENCHMARK: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?im)\bbench\w*|\bhyperfine\b|\b(?:time|thrpt|change):\s+\[|^\s*\|.*\b(?:before|baseline|main)\b.*\|.*\b(?:after|this pr|pr)\b",
    )
    .expect("valid regex")
});

static TESTS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)\bcargo\s+(?:test|nextest)\b|\btests?\s+(?:pass(?:es|ed)?|added|green)\b|\b(?:add(?:s|ed|ing)?|new|includ(?:e|es|ed|ing)|wr(?:ote|ites?|itten))\b[^.\n]{0,40}\btests?\b|\b(?:unit|regression)\s+tests?\b|\btested\b",
    )
    .expect("valid regex")
});

/// A task list item whose box isn't ticked: what a template asks for, not
/// what was done.
static UNTICKED: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?m)^\s*(?:[-*+]|\d+[.)])\s+\[ \].*$").expect("valid regex"));

/// Reads claims, with the hardware names of a target's `[claims]`.
#[derive(Default)]
pub struct Reader {
    /// `None` when the target doesn't ask for claims.
    hardware: Option<Vec<(String, Regex)>>,
}

impl Reader {
    pub fn new(claims: Option<&config::Claims>) -> Result<Self> {
        let Some(claims) = claims else {
            return Ok(Self::default());
        };
        let hardware = claims
            .hardware
            .iter()
            .map(|name| Ok((name.clone(), hardware_pattern(name)?)))
            .collect::<Result<_>>()?;
        Ok(Self {
            hardware: Some(hardware),
        })
    }

    /// Whether the target asks for claims.
    pub fn reads(&self) -> bool {
        self.hardware.is_some()
    }

    /// What `item`'s title and description say, or `None` when the target
    /// doesn't ask.
    pub fn read(&self, item: &Item) -> Option<Claims> {
        let hardware = self.hardware.as_ref()?;
        let body = fixes::shown(&item.body);
        let body = UNTICKED.replace_all(&body, "");
        let texts = [item.title.as_str(), &body];
        let mut claims = Claims::default();
        for text in texts {
            for (figure, slower) in figures(text) {
                claims.slower |= slower;
                if claims.speed.len() < FIGURES && !claims.speed.contains(&figure) {
                    claims.speed.push(figure);
                }
            }
            claims.unchanged |= UNCHANGED.is_match(text);
            claims.benchmark |= BENCHMARK.is_match(text);
            claims.tests |= TESTS.is_match(text);
        }
        claims.hardware = named(&texts, hardware);
        Some(claims)
    }
}

/// A pattern for a hardware name: case is ignored, and a space or dash in
/// the name matches a space, a dash or nothing. A name that ends in a
/// letter may be followed by digits, so `Graviton` finds `Graviton2`.
fn hardware_pattern(name: &str) -> Result<Regex> {
    let words: Vec<String> = name
        .split(|c: char| c.is_whitespace() || c == '-')
        .filter(|word| !word.is_empty())
        .map(regex::escape)
        .collect();
    let digits = if name.ends_with(|c: char| c.is_alphabetic()) {
        r"\d*"
    } else {
        ""
    };
    Ok(Regex::new(&format!(
        r"(?i)\b{}{digits}\b",
        words.join(r"[\s-]*")
    ))?)
}

/// The names in `hardware` that `texts` mention. Where two names match
/// overlapping text, as `M1` and `M1 Max` do in "M1 Max", only the longer
/// counts.
fn named(texts: &[&str], hardware: &[(String, Regex)]) -> Vec<String> {
    let mut found: Vec<&str> = Vec::new();
    for text in texts {
        let mut spans: Vec<(usize, usize, &str)> = hardware
            .iter()
            .flat_map(|(name, pattern)| {
                pattern
                    .find_iter(text)
                    .map(move |m| (m.start(), m.end(), name.as_str()))
            })
            .collect();
        spans.sort_by_key(|&(start, end, _)| (start, std::cmp::Reverse(end)));
        let mut covered = 0;
        for (start, end, name) in spans {
            if start < covered {
                continue;
            }
            covered = end;
            if !found.contains(&name) {
                found.push(name);
            }
        }
    }
    found.into_iter().map(String::from).collect()
}

/// The speed figures in `text`, in order, each with whether it shows a
/// slowdown.
fn figures(text: &str) -> Vec<(String, bool)> {
    let mut found: Vec<(usize, String, bool)> = Vec::new();
    for pattern in [&*RATIO, &*PERCENT] {
        for m in pattern.find_iter(text) {
            let figure = tidy(m.as_str());
            let slower = SLOWER.is_match(&figure);
            found.push((m.start(), figure, slower));
        }
    }
    for captures in ARROWS.iter().flat_map(|arrow| arrow.captures_iter(text)) {
        let whole = captures.get(0).expect("the whole match");
        let unit = Unit::of(&captures["unit"]);
        // A unit on the first number must be the same kind as the second.
        if captures
            .name("first")
            .is_some_and(|first| Unit::of(first.as_str()) != unit)
        {
            continue;
        }
        let (Some(from), Some(to)) = (number(&captures["from"]), number(&captures["to"])) else {
            continue;
        };
        found.push((whole.start(), tidy(whole.as_str()), unit.slower(from, to)));
    }
    found.extend(tables(text));
    found.sort_by_key(|(at, _, _)| *at);
    found
        .into_iter()
        .map(|(_, figure, slower)| (figure, slower))
        .collect()
}

/// The first measurement of each table in `text` whose header has a column
/// before the change and one after it, as `413.7 ms -> 251.8 ms`, with
/// where the table starts and whether the measurement shows a slowdown.
fn tables(text: &str) -> Vec<(usize, String, bool)> {
    let cells = |line: &str| -> Vec<String> {
        let line = line.trim().trim_start_matches('|').trim_end_matches('|');
        line.split('|')
            .map(|cell| cell.trim().to_string())
            .collect()
    };
    let lines: Vec<(usize, &str)> = text
        .split_inclusive('\n')
        .scan(0, |at, line| {
            let start = *at;
            *at += line.len();
            Some((start, line.trim_end()))
        })
        .collect();
    let mut found = Vec::new();
    for (i, window) in lines.windows(2).enumerate() {
        let [(at, header), (_, separator)] = window else {
            continue;
        };
        if !header.trim_start().starts_with('|') || !SEPARATOR.is_match(separator) {
            continue;
        }
        let names = cells(header);
        let column = |pattern: &Regex| names.iter().position(|name| pattern.is_match(name));
        let (Some(before), Some(after)) = (column(&BEFORE), column(&AFTER)) else {
            continue;
        };
        if before == after {
            continue;
        }
        let rows = lines[i + 2..]
            .iter()
            .take_while(|(_, line)| line.trim_start().starts_with('|'));
        for (_, row) in rows {
            let row = cells(row);
            let measured = |column: usize| {
                let captures = CELL.captures(row.get(column)?)?;
                Some((number(&captures["number"])?, Unit::of(&captures["unit"])))
            };
            if let (Some((from, unit)), Some((to, also))) = (measured(before), measured(after))
                && unit == also
            {
                let figure = format!("{} -> {}", tidy(&row[before]), tidy(&row[after]));
                found.push((*at, figure, unit.slower(from, to)));
                break;
            }
        }
    }
    found
}

/// The value of a number written in a figure, which may have `,` between
/// thousands.
fn number(text: &str) -> Option<f64> {
    text.replace(',', "").parse().ok()
}

/// A figure without the Markdown emphasis, code marks or extra spaces in
/// it.
fn tidy(figure: &str) -> String {
    let plain = figure.replace(['*', '`'], "");
    plain.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{ItemKind, ItemState};

    fn reader(hardware: &[&str]) -> Reader {
        let claims = config::Claims {
            hardware: hardware.iter().map(|n| n.to_string()).collect(),
        };
        Reader::new(Some(&claims)).unwrap()
    }

    fn item(title: &str, body: &str) -> Item {
        Item {
            repo: "o/n".into(),
            number: 1,
            kind: ItemKind::Change,
            url: String::new(),
            title: title.into(),
            body: body.into(),
            author: None,
            state: ItemState::Open,
            state_reason: None,
            created_at: jiff::Timestamp::UNIX_EPOCH,
            updated_at: jiff::Timestamp::UNIX_EPOCH,
            closed_at: None,
            labels: Vec::new(),
            thumbs_up: 0,
            comment_count: 0,
            change: None,
        }
    }

    fn read(title: &str, body: &str) -> Claims {
        reader(&["A100", "M1", "M1 Max", "RTX 4090", "Graviton"])
            .read(&item(title, body))
            .unwrap()
    }

    #[test]
    fn without_claims_nothing_is_read() {
        assert_eq!(Reader::default().read(&item("1.9x faster", "")), None);
    }

    #[test]
    fn speed_figures_compare_two_things() {
        let claims = read(
            "perf(bert): ~32% faster attention",
            "Decode goes from ~9 tok/s to ~32 tok/s. Prefill is **1.9x faster**, and one \
             kernel takes 12 -> 9 ms. It uses 4x4 tiles and reaches 45 tok/s.",
        );
        assert_eq!(
            claims.speed,
            ["~32% faster", "from ~9 tok/s to ~32 tok/s", "1.9x faster"]
        );
        assert!(!claims.slower);
        assert_eq!(
            read("", "4x4 tiles, 45 tok/s, 100% sparse").speed,
            Vec::<String>::new()
        );
    }

    #[test]
    fn a_table_of_before_and_after_gives_its_first_measurement() {
        let table = "| | before | after |\n|---|---|---|\n| `backward()` | 413.7 ms | \
                     251.8 ms |\n| step | 0.521 s | 0.391 s |";
        let claims = read("", table);
        assert_eq!(claims.speed, ["413.7 ms -> 251.8 ms"]);
        assert!(!claims.slower);
        let leaner =
            "| model | peak before | peak after |\n|--|--|--|\n| 0.5B | **4.36 GB** | 1.54 GB |";
        assert_eq!(read("", leaner).speed, ["4.36 GB -> 1.54 GB"]);
        let slower = "| bench | `main` | this PR |\n|---|---:|---:|\n| norm | 757 us | 794 us |";
        assert!(read("", slower).slower);
        // Columns that aren't before and after, or cells that aren't
        // measurements, give nothing.
        let dtypes = "| dtype | speed |\n|---|---|\n| F32 | 7.0 ms |";
        assert!(read("", dtypes).speed.is_empty());
        let counts = "| metric | before | after |\n|---|---|---|\n| gradients | 0/6 | 6/6 |";
        assert!(read("", counts).speed.is_empty());
    }

    #[test]
    fn a_figure_says_slower_by_its_words_or_its_direction() {
        assert!(read("", "Small prompts are 2 to 4% slower.").slower);
        assert!(read("", "A step goes from 426 to 459 ms.").slower);
        assert!(read("", "Decode drops 40 -> 31 tok/s.").slower);
        assert!(!read("", "A step goes from 459 to 426 ms.").slower);
        assert!(read("", "A check made the loop up to 5x slower.").slower);
        // Without "from", two numbers and "to" are often a range.
        assert!(read("", "Calls take 0.25 to 1 ms.").speed.is_empty());
    }

    #[test]
    fn saying_speed_is_unchanged_counts() {
        assert!(read("", "No measurable regression (all deltas within noise).").unchanged);
        assert!(read("", "Throughput is unchanged.").unchanged);
        assert!(!read("", "This fixes a regression.").unchanged);
    }

    #[test]
    fn hardware_is_found_by_name_the_longest_first() {
        let claims = read(
            "Speed up matmul on Apple M1 Max",
            "Measured on an rtx4090 and a Graviton2; the M1 run was slower. M10 isn't an M1.",
        );
        assert_eq!(claims.hardware, ["M1 Max", "RTX 4090", "Graviton", "M1"]);
        assert!(read("", "A1000 and MA100").hardware.is_empty());
    }

    #[test]
    fn benchmarks_and_tests_are_what_was_done() {
        let criterion = "```\nsoftmax/1024  time:   [1.2 ms 1.3 ms 1.4 ms]\n```";
        assert!(read("", criterion).benchmark);
        assert!(read("", "| shape | main | this PR |\n|---|---|---|").benchmark);
        assert!(read("", "See the softmax bench.").benchmark);
        assert!(!read("", "A small change.").benchmark);
        assert!(read("", "Added a regression test for batch 2.").tests);
        assert!(read("", "`cargo test -p candle-core` passes.").tests);
        // A template's unticked box doesn't mean anything was done.
        assert!(!read("", "- [ ] I have added tests\n- [ ] Ran the benchmarks").tests);
        assert!(!read("", "- [ ] Ran the benchmarks").benchmark);
        assert!(read("", "- [x] I have added tests").tests);
    }
}
