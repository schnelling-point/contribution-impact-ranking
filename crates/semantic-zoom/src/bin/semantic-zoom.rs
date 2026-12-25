//! `semantic-zoom check SHORT LONG` prints the alignment of one text into another;
//! `semantic-zoom prefix FILE N[,N...]` prints the prefix ladder of a text. Each
//! argument is a file, or `-` for standard input. Output is JSON, for
//! scripts in other languages that keep their ladders elsewhere.

use std::io::Read;
use std::process::ExitCode;

const USAGE: &str = "usage: semantic-zoom check SHORT LONG\n       semantic-zoom prefix FILE N[,N...]\n\
                     A file argument of - reads standard input (once).";

fn read(arg: &str) -> Result<String, String> {
    if arg == "-" {
        let mut s = String::new();
        std::io::stdin()
            .read_to_string(&mut s)
            .map_err(|e| format!("reading standard input: {e}"))?;
        return Ok(s);
    }
    std::fs::read_to_string(arg).map_err(|e| format!("reading {arg}: {e}"))
}

fn run(args: &[String]) -> Result<String, String> {
    match args {
        [cmd, short, long] if cmd == "check" => {
            let alignment = semantic_zoom::align(&read(short)?, &read(long)?);
            serde_json::to_string(&alignment).map_err(|e| e.to_string())
        }
        [cmd, file, lengths] if cmd == "prefix" => {
            let lengths: Vec<usize> = lengths
                .split(',')
                .map(|n| n.trim().parse().map_err(|_| format!("not a length: {n}")))
                .collect::<Result<_, _>>()?;
            let rungs = semantic_zoom::prefix(&read(file)?, &lengths);
            serde_json::to_string(&rungs).map_err(|e| e.to_string())
        }
        _ => Err(USAGE.to_string()),
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match run(&args) {
        Ok(out) => {
            println!("{out}");
            ExitCode::SUCCESS
        }
        Err(err) => {
            eprintln!("{err}");
            ExitCode::from(if err == USAGE { 64 } else { 1 })
        }
    }
}
