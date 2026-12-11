#![forbid(unsafe_code)]
use sigmaos_head::{head_file, head_reader, Limit};
use std::env;
use std::fs::File;
use std::io::{self, BufReader, Write};
use std::process::ExitCode;

fn parse_num(s: &str) -> Option<u64> {
    // support suffixes kB=1000, K=1024, MB, M, etc. (GNU)
    let (num, mult) = if let Some(stripped) = s.strip_suffix("kB") {
        (stripped, 1000u64)
    } else if let Some(stripped) = s.strip_suffix('K') {
        (stripped, 1024)
    } else if let Some(stripped) = s.strip_suffix("MB") {
        (stripped, 1000u64 * 1000)
    } else if let Some(stripped) = s.strip_suffix('M') {
        (stripped, 1024 * 1024)
    } else if let Some(stripped) = s.strip_suffix('B') {
        (stripped, 1)
    } else {
        (s, 1)
    };
    num.parse::<u64>().ok().map(|n| n.saturating_mul(mult))
}

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    if args.iter().any(|a| a == "--help" || a == "--version") {
        println!("Usage: head [OPTION]... [FILE]...\n\nPrint the first 10 lines of each FILE to standard output.\nWith more than one FILE, precede each with a header.\n\n  -n, --lines=[-]NUM   print the first NUM lines (default 10);\n                       with leading '-', print all but last NUM lines\n  -c, --bytes=[-]NUM   print the first NUM bytes; with '-', all but last\n  -q, --quiet          never print headers\n  -v, --verbose        always print headers\n      --help        display this help and exit\n      --version     output version information and exit");
        return ExitCode::SUCCESS;
    }
    let mut limit = Limit::default();
    let mut quiet = false;
    let mut verbose = false;
    let mut files: Vec<String> = Vec::new();
    let mut i = 0;
    while i < args.len() {
        let a = &args[i];
        let (kind, val) = if a == "-n" || a == "--lines" || a == "-c" || a == "--bytes" {
            i += 1;
            if i >= args.len() {
                eprintln!("head: option requires an argument");
                return ExitCode::from(1);
            }
            if a.starts_with("-n") || a == "--lines" {
                ("n", args[i].clone())
            } else {
                ("c", args[i].clone())
            }
        } else if let Some(v) = a.strip_prefix("--lines=") {
            ("n", v.to_string())
        } else if let Some(v) = a.strip_prefix("--bytes=") {
            ("c", v.to_string())
        } else if let Some(v) = a.strip_prefix("-n") {
            ("n", v.to_string())
        } else if let Some(v) = a.strip_prefix("-c") {
            ("c", v.to_string())
        } else if a.len() > 2 && a.starts_with('-') && a[1..].chars().all(|c| c.is_ascii_digit()) {
            ("n", a[1..].to_string()) // -NUM obsolete form
        } else {
            ("", String::new())
        };
        match kind {
            "n" | "c" => {
                // negative = all but last N — not supported by streaming head; approximate by reading all
                if val.starts_with('-') {
                    eprintln!("head: negative counts not supported");
                    return ExitCode::from(1);
                }
                match parse_num(&val) {
                    Some(n) => {
                        limit = if kind == "n" {
                            Limit::Lines(n)
                        } else {
                            Limit::Bytes(n)
                        }
                    }
                    None => {
                        eprintln!("head: invalid number of lines/bytes: '{val}'");
                        return ExitCode::from(1);
                    }
                }
            }
            "" => match a.as_str() {
                "-q" | "--quiet" => quiet = true,
                "-v" | "--verbose" => verbose = true,
                s if s == "-" => files.push(s.to_string()),
                s if s.starts_with('-') && s.len() > 1 => {
                    eprintln!("head: invalid option -- '{}'", &s[1..2]);
                    eprintln!("Try 'head --help' for more information.");
                    return ExitCode::from(1);
                }
                _ => files.push(a.clone()),
            },
            _ => unreachable!(),
        }
        i += 1;
    }
    let stdout = io::stdout();
    let mut out = stdout.lock();
    let show_header = verbose || (files.len() > 1 && !quiet);
    let mut status = ExitCode::SUCCESS;
    if files.is_empty() {
        let stdin = io::stdin();
        if let Err(e) = head_reader(BufReader::new(stdin.lock()), limit, &mut out) {
            eprintln!("head: {e}");
            status = ExitCode::from(1);
        }
        return status;
    }
    for (idx, f) in files.iter().enumerate() {
        if show_header {
            if idx > 0 {
                let _ = writeln!(out);
            }
            let _ = writeln!(out, "==> {f} <==");
        }
        let res = if f == "-" {
            let stdin = io::stdin();
            head_reader(BufReader::new(stdin.lock()), limit, &mut out)
        } else {
            match File::open(f) {
                Ok(file) => head_reader(BufReader::new(file), limit, &mut out),
                Err(e) => Err(e),
            }
        };
        if let Err(e) = res {
            let _ = writeln!(io::stderr(), "head: cannot open '{f}' for reading: {e}");
            status = ExitCode::from(1);
        }
    }
    status
}
