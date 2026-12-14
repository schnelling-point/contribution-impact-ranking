//! Lean declarations and their line spans, used to tell which declarations
//! a diff changes, as [`crate::items`] does for Rust items.
//!
//! Lean's syntax is extensible, so a file isn't parsed the way Lean parses
//! it. Instead, commands are found by where they start. As Mathlib writes
//! them, each command starts at the first column of a line, with a doc
//! comment, an attribute, a modifier, a `#` command or a command keyword. A
//! line that starts with anything else (a match arm `|`, `where`, a
//! `deriving` clause, a proof that isn't indented) continues the command
//! before it. Words inside comments and strings are skipped.
//!
//! A declaration (`theorem`, `lemma`, `def`, `instance`, `structure`,
//! `class`, `inductive`, `abbrev` and the like) is named by its full name:
//! its own name prefixed with the namespaces it is in, as `namespace` and
//! `end` open and close them, unless the name starts with `_root_`. A
//! declaration without a name, such as an anonymous `instance` or an
//! `example`, is named by its header: the words from its keyword up to
//! `:=`, `where` or `|`, as in `Nat.instance : Inhabited Foo`. When several
//! declarations in a file have the same name, as examples of the same
//! statement do, they are told apart by their order: the second is
//! `name (2)`. A declaration's span covers its doc comment, attributes and
//! modifiers, and its lines up to the last line with code before the next
//! command, so blank lines and comments between declarations belong to no
//! declaration. A command that ends with `in`, such as `open Foo in` or
//! `set_option x 1 in`, starts the span of the declaration after it.
//!
//! Other commands (`namespace`, `open`, `variable`, `attribute`, notations
//! and macros) aren't items. Their lines belong to no item, except a
//! command that ends with `in`.

use std::collections::HashMap;

use crate::items::ItemSpan;

/// Keywords that start a declaration, whether the declaration is named by
/// its own name or by its header.
const DECLARATIONS: &[&str] = &[
    "theorem",
    "lemma",
    "def",
    "instance",
    "structure",
    "class",
    "inductive",
    "coinductive",
    "abbrev",
    "example",
    "axiom",
    "opaque",
    "alias",
    "irreducible_def",
    "proof_wanted",
    "theorem_wanted",
    "def_wanted",
    "instance_wanted",
];

/// Words that may come before the keyword of a declaration or of another
/// command.
const MODIFIERS: &[&str] = &[
    "private",
    "protected",
    "public",
    "noncomputable",
    "nonrec",
    "partial",
    "unsafe",
    "meta",
    "scoped",
    "local",
];

/// Keywords of the other commands that Lean and Mathlib define and that
/// start lines in Mathlib. These commands declare nothing that a diff could
/// be reported as changing.
const COMMANDS: &[&str] = &[
    "module",
    "prelude",
    "import",
    "namespace",
    "section",
    "end",
    "mutual",
    "open",
    "export",
    "variable",
    "variable?",
    "universe",
    "include",
    "omit",
    "set_option",
    "unset_option",
    "attribute",
    "add_decl_doc",
    "deriving",
    "notation",
    "notation3",
    "infix",
    "infixl",
    "infixr",
    "prefix",
    "postfix",
    "syntax",
    "macro",
    "macro_rules",
    "elab",
    "elab_rules",
    "declare_syntax_cat",
    "binder_predicate",
    "initialize",
    "builtin_initialize",
    "run_cmd",
    "run_meta",
    "run_elab",
    "simproc",
    "simproc_decl",
    "dsimproc",
    "dsimproc_decl",
    "grind_pattern",
    "unif_hint",
    "seal",
    "unseal",
    "recall",
    "compile_inductive%",
    "compile_def%",
    "suppress_compilation",
    "unsuppress_compilation",
    "assert_not_exists",
    "assert_not_imported",
    "deprecated_module",
    "library_note",
    "register_option",
    "register_simp_attr",
    "register_label_attr",
    "register_grind_attr",
    "register_linter_set",
    "register_hint",
    "recommended_spelling",
    "initialize_simps_projections",
    "mk_iff_of_inductive_prop",
    "declare_aesop_rule_sets",
    "add_aesop_rules",
    "declare_config_elab",
    "to_dual_for",
    "to_dual_name_hint",
    "to_dual_insert_cast",
    "to_dual_insert_cast_fun",
    "insert_to_dual_translation",
    "insert_to_additive_translation",
];

/// The declarations in a Lean source file, each with its line span.
pub fn items(source: &str) -> Vec<ItemSpan> {
    let source = source.strip_prefix('\u{feff}').unwrap_or(source);
    let lexed = lex(source);
    let tokens = &lexed.tokens;
    let starts: Vec<usize> = (0..tokens.len())
        .filter(|&i| tokens[i].first && starts_command(tokens, i))
        .collect();

    let mut scopes: Vec<Scope> = Vec::new();
    let mut out = Vec::new();
    // After a command that ends with `in`, the line where that command (or
    // the run of such commands it ends) started. The next command's span
    // starts there.
    let mut prefix: Option<usize> = None;
    let mut at = 0;
    while at < starts.len() {
        let i = starts[at];
        // A command's doc comment, attributes and modifiers may each start
        // a line of their own, but they form one command with its keyword,
        // so skip the line starts inside it.
        let command = read(tokens, i);
        while at < starts.len() && starts[at] < command.next {
            at += 1;
        }
        let end = starts.get(at).copied().unwrap_or(tokens.len());
        let first_line = prefix.take().unwrap_or(tokens[i].line);
        match command.kind {
            Kind::Declaration(name) => {
                let next_line = tokens.get(end).map_or(usize::MAX, |t| t.line);
                let last = lexed.last_code_before(next_line);
                out.push(ItemSpan {
                    path: full_name(&scopes, &name),
                    start: first_line,
                    end: last,
                });
            }
            // Each part of a dotted name is a scope of its own. `end` closes
            // as many scopes as its name has parts: after `namespace A.B`,
            // `end A.B` closes both, and `end B` closes only `B`.
            Kind::Namespace(parts) => scopes.extend(parts.into_iter().map(Scope::Namespace)),
            Kind::Section(parts) => scopes.extend((0..parts.max(1)).map(|_| Scope::Section)),
            Kind::End(parts) => {
                let open = scopes.len();
                scopes.truncate(open.saturating_sub(parts.max(1)));
            }
            Kind::Other => {
                if tokens[end - 1].text == "in" {
                    prefix = Some(first_line);
                }
            }
        }
    }
    // Declarations with the same name, such as examples of the same
    // statement, are told apart by their order: the second is `name (2)`.
    let mut seen: HashMap<String, usize> = HashMap::new();
    for span in &mut out {
        let count = seen.entry(span.path.clone()).or_default();
        *count += 1;
        if *count > 1 {
            span.path = format!("{} ({count})", span.path);
        }
    }
    out
}

enum Scope {
    /// One part of a namespace's name.
    Namespace(String),
    /// A section or a `mutual` block, which adds nothing to names.
    Section,
}

/// `name` prefixed with the namespaces open in `scopes`, or, if it starts
/// with `_root_.`, the rest of it alone.
fn full_name(scopes: &[Scope], name: &str) -> String {
    if let Some(root) = name.strip_prefix("_root_.") {
        return root.to_string();
    }
    let mut parts: Vec<&str> = Vec::new();
    for scope in scopes {
        if let Scope::Namespace(part) = scope {
            parts.push(part);
        }
    }
    parts.push(name);
    parts.join(".")
}

/// Whether `tokens[i]`, the first token of a line, starts a command.
fn starts_command(tokens: &[Token], i: usize) -> bool {
    let token = &tokens[i];
    match token.text {
        _ if token.doc => true,
        "@[" => true,
        "deriving" => tokens.get(i + 1).is_some_and(|t| t.text == "instance"),
        text if token.word && text.starts_with('#') => true,
        text if token.word => {
            DECLARATIONS.contains(&text) || MODIFIERS.contains(&text) || COMMANDS.contains(&text)
        }
        _ => false,
    }
}

struct Command {
    kind: Kind,
    /// The index of a token after the command's keyword. A line that
    /// starts before this token belongs to this command (an attribute, a
    /// modifier or the keyword on a line of its own), not to a new one.
    next: usize,
}

enum Kind {
    Declaration(String),
    Namespace(Vec<String>),
    /// A section or a `mutual` block, with the number of parts in its name.
    Section(usize),
    /// `end`, which closes as many scopes as its name has parts, or one if
    /// it has no name.
    End(usize),
    Other,
}

/// Reads the command that starts at `tokens[i]`: its doc comment,
/// attributes and modifiers, then its keyword and what follows it.
fn read(tokens: &[Token], i: usize) -> Command {
    let mut j = i;
    if tokens[j].doc {
        j += 1;
    }
    loop {
        match tokens.get(j) {
            Some(t) if t.text == "@[" => j = past_brackets(tokens, j),
            Some(t) if t.word && MODIFIERS.contains(&t.text) => j += 1,
            _ => break,
        }
    }
    let Some(keyword) = tokens.get(j) else {
        return Command {
            kind: Kind::Other,
            next: j,
        };
    };
    let word = |k: usize| tokens.get(k).filter(|t| t.word).map(|t| t.text);
    // The parts of the name a scope command gives. Lean reads the name from
    // the next word unless that word starts a line. A word that does is the
    // next command's keyword, which counts as one part, just as a scope
    // without a name counts as one. Splitting on dots also splits a name
    // in guillemets that contains a dot, which is harmless: the parts are
    // joined with dots again, and `namespace` and `end` split such a name
    // the same way.
    let parts =
        || word(j + 1).map_or_else(Vec::new, |name| name.split('.').map(String::from).collect());
    match keyword.text {
        "namespace" => Command {
            kind: Kind::Namespace(parts()),
            next: j + 2,
        },
        "section" => Command {
            kind: Kind::Section(parts().len()),
            next: j + 1,
        },
        "mutual" => Command {
            kind: Kind::Section(1),
            next: j + 1,
        },
        "end" => Command {
            kind: Kind::End(parts().len()),
            next: j + 1,
        },
        "class" if matches!(word(j + 1), Some("inductive" | "abbrev")) => {
            declaration(tokens, j + 1)
        }
        text if DECLARATIONS.contains(&text) => declaration(tokens, j),
        _ => Command {
            kind: Kind::Other,
            next: j + 1,
        },
    }
}

/// Reads the declaration whose keyword is `tokens[j]`, naming it by its
/// name, or by its header if it has no name.
fn declaration(tokens: &[Token], j: usize) -> Command {
    let example = tokens[j].text == "example";
    let mut k = j + 1;
    // An instance's priority comes before its name.
    if tokens.get(k).is_some_and(|t| t.text == "(")
        && tokens.get(k + 1).is_some_and(|t| t.text == "priority")
    {
        k = past_brackets(tokens, k);
    }
    match tokens.get(k) {
        // An example has no name, though a binder after its keyword may be
        // a bare word (`example n : n + 0 = n`).
        Some(name) if name.word && !example => Command {
            kind: Kind::Declaration(name.text.trim_end_matches('.').to_string()),
            next: k,
        },
        _ => {
            // Join the header's tokens with a space wherever the source has
            // a gap between them, so that a comment inside the header
            // doesn't become part of the name. Then collapse runs of
            // whitespace, since a string in the header may contain a line
            // break.
            let header = &tokens[j..header_end(tokens, k)];
            let mut name = String::new();
            for (n, token) in header.iter().enumerate() {
                if n > 0 && token.at > header[n - 1].end {
                    name.push(' ');
                }
                name.push_str(token.text);
            }
            let words: Vec<&str> = name.split_whitespace().collect();
            Command {
                kind: Kind::Declaration(words.join(" ")),
                next: k,
            }
        }
    }
}

/// Whether `token` ends a declaration's header: `:=`, `where` or `|`.
fn is_stop(token: &Token) -> bool {
    token.text == ":=" || (token.word && matches!(token.text, "where" | "|"))
}

/// The index of the token that ends the header of a declaration without a
/// name: the first `:=`, `where` or `|` outside brackets, or the first
/// token at the first column of a line, whichever comes first.
fn header_end(tokens: &[Token], from: usize) -> usize {
    let mut depth = 0usize;
    for (k, token) in tokens.iter().enumerate().skip(from) {
        if token.first {
            return k;
        }
        if token.open {
            depth += 1;
        } else if token.close {
            depth = depth.saturating_sub(1);
        } else if depth == 0 && is_stop(token) {
            return k;
        }
    }
    tokens.len()
}

/// The index of the token after the bracket that closes the one
/// `tokens[i]` opens.
fn past_brackets(tokens: &[Token], i: usize) -> usize {
    let mut depth = 0usize;
    for (k, token) in tokens.iter().enumerate().skip(i) {
        if token.open {
            depth += 1;
        } else if token.close {
            depth = depth.saturating_sub(1);
            if depth == 0 {
                return k + 1;
            }
        }
    }
    tokens.len()
}

/// A token of Lean source and where it is: a word, a bracket (including
/// `@[`), `:=`, `,` or `:`, a string or character literal, or a doc
/// comment.
#[derive(Debug)]
struct Token<'a> {
    text: &'a str,
    /// Where it starts and ends, as byte offsets.
    at: usize,
    end: usize,
    /// Its line, counting from 1.
    line: usize,
    /// Whether it is at the first column of its line.
    first: bool,
    word: bool,
    doc: bool,
    open: bool,
    close: bool,
}

struct Lexed<'a> {
    tokens: Vec<Token<'a>>,
    /// For each line, counting from 1, whether it contains code: a token or
    /// part of one. Doc comments don't count, since a doc comment belongs
    /// to what follows it.
    code: Vec<bool>,
}

impl Lexed<'_> {
    /// The last line before `line` that contains code, or 0 if none does.
    fn last_code_before(&self, line: usize) -> usize {
        let below = line.min(self.code.len());
        (1..below).rev().find(|&l| self.code[l]).unwrap_or(0)
    }
}

const OPEN: &[char] = &['(', '[', '{', '\u{27e8}', '\u{2983}', '\u{2045}'];
const CLOSE: &[char] = &[')', ']', '}', '\u{27e9}', '\u{2984}', '\u{2046}'];

fn lex(source: &str) -> Lexed<'_> {
    let lines = source.split('\n').count();
    let mut code = vec![false; lines + 1];
    let mut tokens: Vec<Token> = Vec::new();
    let mut line = 1;
    // The byte offset where the current line starts. A token or comment
    // that spans several lines doesn't move it, so whatever follows it on
    // its last line doesn't count as starting that line.
    let mut line_start = 0;
    let mut at = 0;
    // Marks as code the lines `text` covers, starting at `line`, and
    // returns how many line breaks `text` contains.
    let mark = |code: &mut Vec<bool>, line: usize, text: &str| {
        let lines = text.matches('\n').count();
        code[line..=line + lines].fill(true);
        lines
    };
    while at < source.len() {
        let rest = &source[at..];
        let c = rest.chars().next().unwrap();
        if c == '\n' {
            line += 1;
            at += 1;
            line_start = at;
            continue;
        }
        if c.is_whitespace() {
            at += c.len_utf8();
            continue;
        }
        if rest.starts_with("--") {
            at += rest.find('\n').unwrap_or(rest.len());
            continue;
        }
        let first = at == line_start;
        let token = |len: usize, word: bool, doc: bool| Token {
            text: &source[at..at + len],
            at,
            end: at + len,
            line,
            first,
            word,
            doc,
            open: false,
            close: false,
        };
        if rest.starts_with("/-") {
            let len = block_len(rest);
            let text = &rest[..len];
            if rest.starts_with("/--") {
                tokens.push(token(len, false, true));
            }
            line += text.matches('\n').count();
            at += len;
            continue;
        }
        let len = if c == '"' {
            // A quote right after `r`, `r#`, `r##` and so on starts a raw
            // string, such as `r#"a "b" c"#`.
            let raw = (tokens.last())
                .filter(|t| t.word && t.end == at)
                .and_then(|t| t.text.strip_prefix('r'))
                .filter(|hashes| hashes.bytes().all(|b| b == b'#'));
            match raw {
                Some(hashes) => raw_string_len(rest, hashes.len()),
                None => string_len(rest),
            }
        } else if let Some(len) = char_len(rest) {
            len
        } else if rest.starts_with(":=") || rest.starts_with("@[") {
            2
        } else if OPEN.contains(&c) || CLOSE.contains(&c) || c == ',' || c == ':' {
            c.len_utf8()
        } else {
            word_len(rest)
        };
        let mut new = token(len, false, false);
        new.word = c != '"'
            && c != '\''
            && !OPEN.contains(&c)
            && !CLOSE.contains(&c)
            && !matches!(new.text, ":=" | "," | ":" | "@[");
        new.open = OPEN.contains(&c) || new.text == "@[";
        new.close = CLOSE.contains(&c);
        line += mark(&mut code, line, new.text);
        tokens.push(new);
        at += len;
    }
    Lexed { tokens, code }
}

/// The length of the block comment at the start of `text`, including any
/// block comments nested in it, or the length of `text` if the comment
/// isn't closed.
fn block_len(text: &str) -> usize {
    let bytes = text.as_bytes();
    let mut depth = 0;
    let mut at = 0;
    while at + 1 < bytes.len() {
        match (bytes[at], bytes[at + 1]) {
            (b'/', b'-') => {
                depth += 1;
                at += 2;
            }
            (b'-', b'/') => {
                depth -= 1;
                at += 2;
                if depth == 0 {
                    return at;
                }
            }
            _ => at += 1,
        }
    }
    text.len()
}

/// The length of the string literal at the start of `text`, including its
/// quotes and escapes, or the length of `text` if the string isn't closed.
fn string_len(text: &str) -> usize {
    let mut escaped = false;
    for (at, c) in text.char_indices().skip(1) {
        match c {
            _ if escaped => escaped = false,
            '\\' => escaped = true,
            '"' => return at + 1,
            _ => {}
        }
    }
    text.len()
}

/// The length of the raw string at the start of `text`, which comes after
/// its `r` and `hashes` hash signs: up to a quote followed by the same
/// number of hash signs, with no escapes, or the length of `text` if the
/// string isn't closed.
fn raw_string_len(text: &str, hashes: usize) -> usize {
    let close = format!("\"{}", "#".repeat(hashes));
    text[1..]
        .find(&close)
        .map_or(text.len(), |at| 1 + at + close.len())
}

/// The length of the character literal (`'a'` or `'\n'`) at the start of
/// `text`, if there is one. A quote inside a word, as in `foo'`, belongs to
/// the word, and no token starts there.
fn char_len(text: &str) -> Option<usize> {
    let rest = text.strip_prefix('\'')?;
    let mut chars = rest.char_indices();
    let (_, c) = chars.next()?;
    if c == '\\' {
        // An escape, which may escape a quote, so the literal ends at the
        // next quote within the following few characters.
        let close = 2 + rest
            .get(2..)?
            .char_indices()
            .take(12)
            .find(|&(_, c)| c == '\'')?
            .0;
        return Some(1 + close + 1);
    }
    let (at, next) = chars.next()?;
    (next == '\'').then_some(1 + at + 1)
}

/// The length of the word at the start of `text`: up to whitespace, a
/// bracket, `:`, `,`, a string or a comment, none of which ends a word
/// inside guillemets.
fn word_len(text: &str) -> usize {
    let mut quoted = false;
    for (at, c) in text.char_indices() {
        match c {
            '\u{ab}' => quoted = true,
            '\u{bb}' => quoted = false,
            _ if quoted => {}
            _ if at == 0 => {}
            c if c.is_whitespace() => return at,
            c if OPEN.contains(&c) || CLOSE.contains(&c) => return at,
            ',' | ':' | '"' => return at,
            '-' if text[at..].starts_with("--") => return at,
            '/' if text[at..].starts_with("/-") => return at,
            _ => {}
        }
    }
    text.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spans(source: &str) -> Vec<(String, usize, usize)> {
        items(source)
            .into_iter()
            .map(|span| (span.path, span.start, span.end))
            .collect()
    }

    fn named(source: &str) -> Vec<String> {
        items(source).into_iter().map(|span| span.path).collect()
    }

    #[test]
    fn a_declaration_spans_its_doc_attributes_and_lines_up_to_the_next() {
        let source = "\
/-
Copyright (c) 2024. All rights reserved.
theorem in_a_comment : True := trivial
-/
module

public import Mathlib.Order.Basic

/-! # Groups

theorem in_a_module_doc : True := trivial
-/

namespace Nat

/-- A doc comment. -/
@[simp,
  to_additive (attr := norm_cast) bar]
protected theorem foo (n : Nat) :
    n = n := by
  rfl

-- A comment after it.

lemma bar : 1 = 1 := rfl
end Nat
";
        assert_eq!(
            spans(source),
            [
                ("Nat.foo".to_string(), 16, 21),
                ("Nat.bar".to_string(), 25, 25),
            ]
        );
        // A byte order mark doesn't become part of the first word.
        assert_eq!(named("\u{feff}theorem a : True := trivial\n"), ["a"]);
    }

    #[test]
    fn namespaces_name_declarations_and_sections_dont() {
        let source = "\
namespace A.B
def x := 1
section Foo
variable (n : Nat)
noncomputable def y := 2
end Foo
end A.B
namespace D.E
end E
def d := 0
end D
section F.G
end F.G
section

def h := 0
end
namespace C
theorem _root_.z : True := trivial
@[expose] public section
/-- A section's name is a word. -/
structure S extends T where
  a : Nat
class inductive I
  | one
end
mutual
def even : Nat -> Bool
  | 0 => true
end
@[reducible] abbrev W.{u} := Nat
end C
namespace P.Q
def p := 0
end
  P.Q
def top := 0
";
        assert_eq!(
            named(source),
            [
                "A.B.x", "A.B.y", "D.d", "h", "z", "C.S", "C.I", "C.even", "C.W", "P.Q.p", "top"
            ]
        );
    }

    #[test]
    fn a_declaration_without_a_name_is_named_by_its_header() {
        let source = "\
namespace Foo
instance : Inhabited Foo := \u{27e8}x\u{27e9}
instance (priority := 100) [Monoid M]
    {n : Nat} : Bar M where
  bar := 1
instance (priority := low) named : Baz := {}
example : 1 + 1 = 2 := rfl
example n : n + 0 = n := rfl
example : f (n := 1) = 1 := rfl
example : True
alias \u{27e8}mp, mpr\u{27e9} := foo_iff
instance : Foo -- generalize
    Bar := sorry
instance : Foo /- why -/ Bar := sorry
example : 1 + 1 = 2 := by decide
example : \"a
  b\".length = 3 := rfl
end Foo
";
        assert_eq!(
            named(source),
            [
                "Foo.instance : Inhabited Foo",
                "Foo.instance (priority := 100) [Monoid M] {n : Nat} : Bar M",
                "Foo.named",
                "Foo.example : 1 + 1 = 2",
                "Foo.example n : n + 0 = n",
                "Foo.example : f (n := 1) = 1",
                // An unfinished declaration, as in a draft, ends at the next
                // command.
                "Foo.example : True",
                "Foo.alias \u{27e8}mp, mpr\u{27e9}",
                // Comments aren't part of a header, and a repeated header is
                // told apart by its order.
                "Foo.instance : Foo Bar",
                "Foo.instance : Foo Bar (2)",
                "Foo.example : 1 + 1 = 2 (2)",
                "Foo.example : \"a b\".length = 3",
            ]
        );
    }

    #[test]
    fn a_line_that_starts_with_no_command_continues_the_one_before() {
        let source = "\
inductive T
| a
| b
deriving Repr

def f : T -> Nat
| .a => 0
| .b => 1
termination_by 0
theorem g : True :=
by trivial
deriving instance Repr for T
";
        assert_eq!(
            spans(source),
            [
                ("T".to_string(), 1, 4),
                ("f".to_string(), 6, 9),
                ("g".to_string(), 10, 11),
            ]
        );
    }

    #[test]
    fn a_command_ending_with_in_is_the_first_line_of_the_next() {
        let source = "\
open Finset in
set_option maxHeartbeats 400000 in
theorem slow : True := trivial

open Finset
theorem fast : True := trivial
";
        assert_eq!(
            spans(source),
            [("slow".to_string(), 1, 3), ("fast".to_string(), 6, 6)]
        );
    }

    #[test]
    fn strings_chars_and_names_may_contain_comment_and_quote_marks() {
        let source = "\
def s := \"-/ /- --
theorem not_one : True\"
def c := '\"'
def q := '\\''
def n := '\\n'
theorem mul_inv_cancel\u{2080} : True := trivial
def \u{ab}term (_):_\u{bb} := 0
theorem foo' (h : a = b) : b = a := h.symm
def m := s!\"x
theorem in_m : True\"
def e := \"\\\"
theorem in_e : True\"
def z := a/-
theorem in_z : True -/
/- outer /- inner -/
theorem nested : True -/
def k := a-- \"
def raw := r\"C:\\\"
def raw2 := r#\"a\"b\"#
def re := re!\"a\\\"b\"
theorem after : True := trivial
";
        assert_eq!(
            spans(source),
            [
                ("s".to_string(), 1, 2),
                ("c".to_string(), 3, 3),
                ("q".to_string(), 4, 4),
                ("n".to_string(), 5, 5),
                ("mul_inv_cancel\u{2080}".to_string(), 6, 6),
                ("\u{ab}term (_):_\u{bb}".to_string(), 7, 7),
                ("foo'".to_string(), 8, 8),
                ("m".to_string(), 9, 10),
                ("e".to_string(), 11, 12),
                ("z".to_string(), 13, 13),
                ("k".to_string(), 17, 17),
                ("raw".to_string(), 18, 18),
                ("raw2".to_string(), 19, 19),
                ("re".to_string(), 20, 20),
                ("after".to_string(), 21, 21),
            ]
        );
    }

    #[test]
    fn a_hash_command_or_other_command_ends_a_declaration() {
        let source = "\
theorem t : True := trivial
#check t
notation \"T\" => t
attribute [simp] t
variable {x : Nat}
lemma u : True := trivial
/-- doc for nothing named -/
add_decl_doc t
";
        assert_eq!(
            spans(source),
            [("t".to_string(), 1, 1), ("u".to_string(), 6, 6)]
        );
    }
}
