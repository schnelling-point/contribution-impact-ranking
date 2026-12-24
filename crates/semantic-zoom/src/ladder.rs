//! A ladder: one item's texts from shortest to longest, each at the zoom
//! value it rests at, with the alignment of each rung into the next.

use crate::align::{Alignment, align};
use crate::words::words;

/// One text of a ladder.
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Rung {
    /// What the rung is called: `title`, `gist`, `summary`, `full`.
    pub name: String,
    /// The zoom value the rung rests at. Rungs are kept in increasing `z`.
    pub z: f64,
    pub text: String,
}

/// The rungs of one item and how each sits inside the next.
#[derive(Debug, Clone, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Ladder {
    pub rungs: Vec<Rung>,
    /// `pairs[i]` aligns `rungs[i]` into `rungs[i + 1]`; one fewer than
    /// the rungs.
    pub pairs: Vec<Alignment>,
}

/// The two rungs that bracket a zoom value, and how far between them it
/// is: `t` is 0 at `lower` and 1 at `upper`. At or beyond either end both
/// are the same rung and `t` is 0.
#[derive(Debug, Clone, Copy, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct Bracket {
    pub lower: usize,
    pub upper: usize,
    pub t: f64,
}

impl Ladder {
    /// A ladder from its rungs, in any order; they are sorted by `z` and
    /// each is aligned into the next. Panics on no rungs.
    pub fn new(mut rungs: Vec<Rung>) -> Ladder {
        assert!(!rungs.is_empty(), "a ladder needs at least one rung");
        rungs.sort_by(|a, b| a.z.total_cmp(&b.z));
        let pairs = rungs
            .windows(2)
            .map(|pair| align(&pair[0].text, &pair[1].text))
            .collect();
        Ladder { rungs, pairs }
    }

    /// The rungs around `z`.
    pub fn bracket(&self, z: f64) -> Bracket {
        let last = self.rungs.len() - 1;
        if z <= self.rungs[0].z || last == 0 {
            return Bracket {
                lower: 0,
                upper: 0,
                t: 0.0,
            };
        }
        if z >= self.rungs[last].z {
            return Bracket {
                lower: last,
                upper: last,
                t: 0.0,
            };
        }
        let upper = self.rungs.iter().position(|r| r.z > z).unwrap_or(last);
        let lower = upper - 1;
        let (z0, z1) = (self.rungs[lower].z, self.rungs[upper].z);
        let t = if z1 > z0 { (z - z0) / (z1 - z0) } else { 0.0 };
        Bracket { lower, upper, t }
    }
}

/// The first `n` words of `text` for each `n` in `lengths`, then the whole
/// text: a ladder that is nested by construction, for an item that has no
/// written rungs yet. A length that gives the same text as the one before
/// it, or the whole text, is skipped.
pub fn prefix(text: &str, lengths: &[usize]) -> Vec<String> {
    let ws = words(text);
    let mut out: Vec<String> = Vec::new();
    for &n in lengths {
        let cut = match n {
            0 => "",
            n if n >= ws.len() => text,
            n => &text[..ws[n - 1].end],
        };
        let cut = cut.trim().to_string();
        if out.last() != Some(&cut) {
            out.push(cut);
        }
    }
    let full = text.trim().to_string();
    if out.last() != Some(&full) {
        out.push(full);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rung(name: &str, z: f64, text: &str) -> Rung {
        Rung {
            name: name.into(),
            z,
            text: text.into(),
        }
    }

    #[test]
    fn rungs_are_sorted_and_aligned() {
        let ladder = Ladder::new(vec![
            rung(
                "full",
                3.0,
                "Had a drink with Mark and talked about a reunion.",
            ),
            rung("line", 1.0, "drink with Mark"),
            rung("summary", 2.0, "a drink with Mark and a reunion"),
        ]);
        let names: Vec<&str> = ladder.rungs.iter().map(|r| r.name.as_str()).collect();
        assert_eq!(names, ["line", "summary", "full"]);
        assert_eq!(ladder.pairs.len(), 2);
        assert_eq!(ladder.pairs[0].coverage, 1.0);
        assert_eq!(ladder.pairs[1].coverage, 1.0);
    }

    #[test]
    fn bracket_finds_the_neighbours() {
        let ladder = Ladder::new(vec![
            rung("a", 1.0, "a"),
            rung("b", 2.0, "b"),
            rung("c", 4.0, "c"),
        ]);
        assert_eq!(
            ladder.bracket(0.5),
            Bracket {
                lower: 0,
                upper: 0,
                t: 0.0
            }
        );
        assert_eq!(
            ladder.bracket(1.0),
            Bracket {
                lower: 0,
                upper: 0,
                t: 0.0
            }
        );
        assert_eq!(
            ladder.bracket(1.5),
            Bracket {
                lower: 0,
                upper: 1,
                t: 0.5
            }
        );
        assert_eq!(
            ladder.bracket(2.0),
            Bracket {
                lower: 1,
                upper: 2,
                t: 0.0
            }
        );
        assert_eq!(
            ladder.bracket(3.0),
            Bracket {
                lower: 1,
                upper: 2,
                t: 0.5
            }
        );
        assert_eq!(
            ladder.bracket(4.0),
            Bracket {
                lower: 2,
                upper: 2,
                t: 0.0
            }
        );
        assert_eq!(
            ladder.bracket(9.0),
            Bracket {
                lower: 2,
                upper: 2,
                t: 0.0
            }
        );
    }

    #[test]
    fn one_rung_brackets_itself() {
        let ladder = Ladder::new(vec![rung("only", 1.0, "x")]);
        assert_eq!(
            ladder.bracket(7.0),
            Bracket {
                lower: 0,
                upper: 0,
                t: 0.0
            }
        );
        assert!(ladder.pairs.is_empty());
    }

    #[test]
    fn prefixes_are_nested_and_deduplicated() {
        let text = "one two three four five six";
        assert_eq!(
            prefix(text, &[2, 4, 10]),
            ["one two", "one two three four", text]
        );
        assert_eq!(prefix(text, &[6]), [text]);
        assert_eq!(prefix("", &[2]), [""]);
        for pair in prefix(text, &[1, 3]).windows(2) {
            assert_eq!(align(&pair[0], &pair[1]).coverage, 1.0);
        }
    }
}
