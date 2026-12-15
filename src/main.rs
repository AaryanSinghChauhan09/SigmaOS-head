//! head — faithful port of GNU coreutils head.c CLI.
#![forbid(unsafe_code)]

use sigmaos_head::{head_file, quote_locale, string_to_integer_or_die, DEFAULT_NUMBER};
use std::env;
use std::ffi::{OsStr, OsString};
use std::io::Write;
use std::os::unix::ffi::OsStrExt;
use std::process::ExitCode;

const VERSION: &str = "head (GNU coreutils) 9.4\n\
Copyright (C) 2023 Free Software Foundation, Inc.\n\
License GPLv3+: GNU GPL version 3 or later <https://gnu.org/licenses/gpl.html>.\n\
This is free software: you are free to change and redistribute it.\n\
There is NO WARRANTY, to the extent permitted by law.\n\
\n\
Written by David MacKenzie and Jim Meyering.\n";

fn help_text() -> Vec<u8> {
    let mut v = Vec::new();
    v.extend_from_slice(b"Usage: ");
    v.extend_from_slice(std::env::args_os().next().unwrap_or_default().as_bytes());
    v.extend_from_slice(
        br#" [OPTION]... [FILE]...
Print the first 10 lines of each FILE to standard output.
With more than one FILE, precede each with a header giving the file name.

With no FILE, or when FILE is -, read standard input.

Mandatory arguments to long options are mandatory for short options too.
  -c, --bytes=[-]NUM       print the first NUM bytes of each file;
                             with the leading '-', print all but the last
                             NUM bytes of each file
  -n, --lines=[-]NUM       print the first NUM lines instead of the first 10;
                             with the leading '-', print all but the last
                             NUM lines of each file
  -q, --quiet, --silent    never print headers giving file names
  -v, --verbose            always print headers giving file names
  -z, --zero-terminated    line delimiter is NUL, not newline
      --help        display this help and exit
      --version     output version information and exit

NUM may have a multiplier suffix:
b 512, kB 1000, K 1024, MB 1000*1000, M 1024*1024,
GB 1000*1000*1000, G 1024*1024*1024, and so on for T, P, E, Z, Y, R, Q.
Binary prefixes can be used, too: KiB=K, MiB=M, and so on.

GNU coreutils online help: <https://www.gnu.org/software/coreutils/>
Full documentation <https://www.gnu.org/software/coreutils/head>
or available locally via: info '(coreutils) head invocation'
"#,
    );
    with_translation_note_bytes(v)
}

/// emit_ancillary_info translation-bugs note placement.
fn with_translation_note_bytes(mut out: Vec<u8>) -> Vec<u8> {
    if !sigmaos_head::lc_messages_is_en() {
        let marker = b"\nFull documentation";
        if let Some(i) = out.windows(marker.len()).position(|w| w == marker) {
            let tail = out.split_off(i + 1);
            out.extend_from_slice(
                b"Report any translation bugs to <https://translationproject.org/team/>\n",
            );
            out.extend_from_slice(&tail);
        }
    }
    out
}

fn try_help() -> Vec<u8> {
    let mut v = b"Try '".to_vec();
    v.extend_from_slice(std::env::args_os().next().unwrap_or_default().as_bytes());
    v.extend_from_slice(b" --help' for more information.\n".as_slice());
    v
}

fn diag_head_main() -> Vec<u8> {
    let mut m = std::env::args_os()
        .next()
        .unwrap_or_default()
        .as_bytes()
        .to_vec();
    m.extend_from_slice(b": ");
    m
}

fn usage_fail(msg: Option<&[u8]>) -> ! {
    if let Some(m) = msg {
        let mut e = diag_head_main();
        e.extend_from_slice(m);
        e.push(b'\n');
        let _ = std::io::stderr().write_all(&e);
    }
    let _ = std::io::stderr().write_all(&try_help());
    std::process::exit(1);
}

#[derive(Clone, Copy, PartialEq)]
enum HeaderMode {
    Multiple,
    Always,
    Never,
}

struct LongOpt {
    name: &'static str,
}

const LONGS: &[LongOpt] = &[
    LongOpt { name: "bytes" },
    LongOpt { name: "lines" },
    LongOpt {
        name: "-presume-input-pipe",
    },
    LongOpt { name: "quiet" },
    LongOpt { name: "silent" },
    LongOpt { name: "verbose" },
    LongOpt {
        name: "zero-terminated",
    },
    LongOpt { name: "help" },
    LongOpt { name: "version" },
];

struct State {
    n_units: u64,
    count_lines: bool,
    elide_from_end: bool,
    header_mode: HeaderMode,
    line_end: u8,
    presume_input_pipe: bool,
    operands: Vec<OsString>,
}

fn os_bytes(s: &OsStr) -> &[u8] {
    s.as_bytes()
}

fn main() -> ExitCode {
    let argv0 = env::args_os().next().unwrap_or_default();
    sigmaos_head::set_prog(argv0.as_bytes());
    let argv: Vec<OsString> = env::args_os().skip(1).collect();
    let mut st = State {
        n_units: DEFAULT_NUMBER,
        count_lines: true,
        elide_from_end: false,
        header_mode: HeaderMode::Multiple,
        line_end: b'\n',
        presume_input_pipe: false,
        operands: Vec::new(),
    };

    // ---- obsolete argv[1] -NUM[opts] syntax ----
    let mut args: Vec<OsString> = argv;
    if !args.is_empty() {
        let a0 = os_bytes(&args[0]);
        if a0.len() >= 2 && a0[0] == b'-' && a0[1].is_ascii_digit() {
            let orig = a0.to_vec();
            // digits then option letters
            let mut di = 1usize;
            while di < orig.len() && orig[di].is_ascii_digit() {
                di += 1;
            }
            let end_n = di; // first non-digit
            let mut count_lines = true;
            let mut multiplier = 0u8;
            let mut j = di;
            while j < orig.len() {
                match orig[j] {
                    b'c' => {
                        count_lines = false;
                        multiplier = 0;
                    }
                    b'b' | b'k' | b'm' => {
                        count_lines = false;
                        multiplier = orig[j];
                    }
                    b'l' => count_lines = true,
                    b'q' => st.header_mode = HeaderMode::Never,
                    b'v' => st.header_mode = HeaderMode::Always,
                    b'z' => st.line_end = 0,
                    c => {
                        let m = format!("invalid trailing option -- {}", c as char).into_bytes();
                        usage_fail(Some(&m));
                    }
                }
                j += 1;
            }
            // rebuild n_string = digits + optional multiplier
            let mut n_string = orig[1..end_n].to_vec();
            if multiplier != 0 {
                n_string.push(multiplier);
            }
            st.n_units = string_to_integer_or_die(count_lines, &n_string);
            st.count_lines = count_lines;
            // consume argv[1]
            args.remove(0);
        }
    }

    // ---- getopt_long "c:n:qvz0123456789" (permuting unless POSIXLY_CORRECT)
    let posix = env::var_os("POSIXLY_CORRECT").is_some();
    run_getopt(&mut st, &args, posix);

    // ---- post-parse ----
    let print_headers = st.header_mode == HeaderMode::Always
        || (st.header_mode == HeaderMode::Multiple && st.operands.len() > 1);

    if !st.count_lines && st.elide_from_end && st.n_units > i64::MAX as u64 {
        let mut m = b"invalid number of bytes: ".to_vec();
        m.extend_from_slice(&quote_locale(st.n_units.to_string().as_bytes()));
        m.extend_from_slice(b": Value too large for defined data type");
        // error(EXIT_FAILURE, EOVERFLOW, ...) → message + exit 1
        let mut e = diag_head_main();
        e.extend_from_slice(&m);
        e.push(b'\n');
        let _ = std::io::stderr().write_all(&e);
        return ExitCode::from(1);
    }

    let mut ok = true;
    if st.operands.is_empty() {
        ok &= head_file(
            None,
            st.n_units,
            st.count_lines,
            st.elide_from_end,
            print_headers,
            st.line_end,
            st.presume_input_pipe,
        );
    } else {
        for o in &st.operands {
            let b = os_bytes(o);
            let path = if b == b"-" { None } else { Some(b) };
            ok &= head_file(
                path,
                st.n_units,
                st.count_lines,
                st.elide_from_end,
                print_headers,
                st.line_end,
                st.presume_input_pipe,
            );
        }
    }
    ExitCode::from(if ok { 0 } else { 1 })
}

/// getopt_long emulation for head.
fn run_getopt(st: &mut State, args: &[OsString], posix: bool) {
    let n = args.len();
    let mut operands: Vec<OsString> = Vec::new();
    let mut i = 0usize;
    // permutation: collect non-options, options processed in order;
    // POSIXLY_CORRECT stops at first non-option.
    while i < n {
        let a = os_bytes(&args[i]);
        let is_opt = a.len() >= 2 && a[0] == b'-';
        if !is_opt {
            if posix {
                operands.extend_from_slice(&args[i..]);
                break;
            }
            operands.push(args[i].clone());
            i += 1;
            continue;
        }
        if a == b"--" {
            operands.extend_from_slice(&args[i + 1..]);
            break;
        }
        if a.len() > 2 && a[1] == b'-' {
            // long option
            let body = &a[2..];
            let (name, attached) = match body.iter().position(|&c| c == b'=') {
                Some(p) => (&body[..p], Some(body[p + 1..].to_vec())),
                None => (body, None),
            };
            let matches: Vec<&LongOpt> = LONGS
                .iter()
                .filter(|l| l.name.as_bytes().starts_with(name))
                .collect();
            if matches.is_empty() {
                let mut m = b"unrecognized option '--".to_vec();
                m.extend_from_slice(name);
                m.push(b'\'');
                usage_fail(Some(&m));
            }
            if matches.len() > 1 {
                let mut m = b"option '--".to_vec();
                m.extend_from_slice(name);
                m.extend_from_slice(b"' is ambiguous; possibilities:");
                for mm in &matches {
                    m.extend_from_slice(b" '--");
                    m.extend_from_slice(mm.name.as_bytes());
                    m.push(b'\'');
                }
                usage_fail(Some(&m));
            }
            let lo = matches[0];
            match lo.name {
                "help" => {
                    if attached.is_some() {
                        usage_fail(Some(b"option '--help' doesn't allow an argument"));
                    }
                    let _ = std::io::stdout().write_all(&help_text());
                    std::process::exit(0);
                }
                "version" => {
                    if attached.is_some() {
                        usage_fail(Some(b"option '--version' doesn't allow an argument"));
                    }
                    let _ = std::io::stdout().write_all(VERSION.as_bytes());
                    std::process::exit(0);
                }
                "bytes" | "lines" => {
                    let val = match attached {
                        Some(v) => v,
                        None => {
                            i += 1;
                            if i >= n {
                                let mut m = b"option '--".to_vec();
                                m.extend_from_slice(lo.name.as_bytes());
                                m.extend_from_slice(b"' requires an argument");
                                usage_fail(Some(&m));
                            }
                            os_bytes(&args[i]).to_vec()
                        }
                    };
                    apply_cn(st, lo.name == "bytes", &val);
                }
                "-presume-input-pipe" => {
                    if attached.is_some() {
                        usage_fail(Some(
                            b"option '--presume-input-pipe' doesn't allow an argument",
                        ));
                    }
                    st.presume_input_pipe = true;
                }
                "quiet" | "silent" => {
                    if attached.is_some() {
                        let mut m = b"option '--".to_vec();
                        m.extend_from_slice(lo.name.as_bytes());
                        m.extend_from_slice(b"' doesn't allow an argument");
                        usage_fail(Some(&m));
                    }
                    st.header_mode = HeaderMode::Never;
                }
                "verbose" => {
                    if attached.is_some() {
                        usage_fail(Some(b"option '--verbose' doesn't allow an argument"));
                    }
                    st.header_mode = HeaderMode::Always;
                }
                "zero-terminated" => {
                    if attached.is_some() {
                        usage_fail(Some(
                            b"option '--zero-terminated' doesn't allow an argument",
                        ));
                    }
                    st.line_end = 0;
                }
                _ => unreachable!(),
            }
            i += 1;
            continue;
        }
        // short option cluster
        let bytes = a.to_vec();
        let mut j = 1usize;
        while j < bytes.len() {
            let c = bytes[j];
            match c {
                b'c' | b'n' => {
                    // required arg: rest of cluster or next argv
                    let val: Vec<u8> = if j + 1 < bytes.len() {
                        bytes[j + 1..].to_vec()
                    } else {
                        i += 1;
                        if i >= n {
                            let m = format!("option requires an argument -- '{}'", c as char)
                                .into_bytes();
                            usage_fail(Some(&m));
                        }
                        os_bytes(&args[i]).to_vec()
                    };
                    apply_cn(st, c == b'c', &val);
                    j = bytes.len();
                }
                b'q' => st.header_mode = HeaderMode::Never,
                b'v' => st.header_mode = HeaderMode::Always,
                b'z' => st.line_end = 0,
                b'0'..=b'9' => {
                    let m = format!("invalid trailing option -- {}", c as char).into_bytes();
                    usage_fail(Some(&m));
                }
                _ => {
                    let m = format!("invalid option -- '{}'", c as char).into_bytes();
                    usage_fail(Some(&m));
                }
            }
            j += 1;
        }
        i += 1;
    }
    st.operands = operands;
}

fn apply_cn(st: &mut State, is_bytes: bool, val: &[u8]) {
    if is_bytes {
        st.count_lines = false;
    }
    let mut v = val;
    st.elide_from_end = v.first() == Some(&b'-');
    if st.elide_from_end {
        v = &v[1..];
    }
    st.n_units = string_to_integer_or_die(st.count_lines, v);
}
