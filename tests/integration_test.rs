use pretty_assertions::assert_eq;
use sigmaos_head::{parse_number, NumErr};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

// ---------------------------------------------------------------------------
// parse_number (xdectoumax port) unit tests
// ---------------------------------------------------------------------------

#[test]
fn parse_plain() {
    assert_eq!(parse_number(b"10"), Ok(10));
    assert_eq!(parse_number(b" 5"), Ok(5));
    assert_eq!(parse_number(b"+5"), Ok(5));
    assert_eq!(parse_number(b"0"), Ok(0));
}

#[test]
fn parse_suffixes() {
    assert_eq!(parse_number(b"1k"), Ok(1024));
    assert_eq!(parse_number(b"1K"), Ok(1024));
    assert_eq!(parse_number(b"1kB"), Ok(1000));
    assert_eq!(parse_number(b"1KB"), Ok(1000));
    assert_eq!(parse_number(b"1KiB"), Ok(1024));
    assert_eq!(parse_number(b"1b"), Ok(512));
    assert_eq!(parse_number(b"2b"), Ok(1024));
    assert_eq!(parse_number(b"1M"), Ok(1024 * 1024));
    assert_eq!(parse_number(b"1MB"), Ok(1_000_000));
    assert_eq!(parse_number(b"1MiB"), Ok(1024 * 1024));
    assert_eq!(parse_number(b"1G"), Ok(1024u64.pow(3)));
    assert_eq!(parse_number(b"k"), Ok(1024)); // bare suffix = 1
}

#[test]
fn parse_invalid() {
    assert!(matches!(parse_number(b"10x"), Err(NumErr::Invalid)));
    assert!(matches!(parse_number(b"5 "), Err(NumErr::Invalid)));
    assert!(matches!(parse_number(b"0x10"), Err(NumErr::Invalid)));
    assert!(matches!(parse_number(b"-5"), Err(NumErr::Invalid)));
    assert!(matches!(parse_number(b"5B"), Err(NumErr::Invalid)));
    assert!(matches!(parse_number(b""), Err(NumErr::Invalid)));
}

#[test]
fn parse_overflow() {
    assert!(matches!(
        parse_number(b"99999999999999999999999"),
        Err(NumErr::Overflow)
    ));
    assert!(matches!(
        parse_number(b"18446744073709551615"),
        Ok(u64::MAX)
    ));
    assert!(matches!(
        parse_number(b"18446744073709551616"),
        Err(NumErr::Overflow)
    ));
}

// ---------------------------------------------------------------------------
// Binary-level differential tests vs GNU head
// ---------------------------------------------------------------------------

fn head_shim_dir(gnu: bool) -> PathBuf {
    static OURS: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
    static GNU: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
    let slot = if gnu { &GNU } else { &OURS };
    slot.get_or_init(|| {
        let tag = if gnu { "gnu" } else { "sigmaos" };
        let dir =
            std::env::temp_dir().join(format!("sigmaos-head-{tag}-shim-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let link = dir.join("head");
        let _ = std::fs::remove_file(&link);
        let target = if gnu {
            "/usr/bin/head"
        } else {
            env!("CARGO_BIN_EXE_head")
        };
        std::os::unix::fs::symlink(target, &link).unwrap();
        dir
    })
    .clone()
}

fn run_head(shim: &Path, args: &[&str], input: &[u8]) -> (Option<i32>, Vec<u8>, Vec<u8>) {
    let mut child = Command::new("head")
        .args(args)
        .current_dir("/tmp")
        .env("PATH", format!("{}:/usr/bin:/bin", shim.display()))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(input).unwrap();
    let out = child.wait_with_output().unwrap();
    (out.status.code(), out.stdout, out.stderr)
}

fn fixture(name: &str, data: &[u8]) -> String {
    let p = std::env::temp_dir().join(format!("sigmaos-head-test-{}", name));
    std::fs::write(&p, data).unwrap();
    p.to_string_lossy().into_owned()
}

#[test]
fn gnu_differential_matrix() {
    let lines = fixture(
        "lines",
        b"l1\nl2\nl3\nl4\nl5\nl6\nl7\nl8\nl9\nl10\nl11\nl12\n",
    );
    let bytes = fixture("bytes", b"abcdefghij");
    let big = fixture(
        "big",
        &(0..50000u32).map(|i| (i % 251) as u8).collect::<Vec<u8>>(),
    );
    let cases: Vec<Vec<String>> = vec![
        vec![],
        vec!["-n".into(), "3".into()],
        vec!["-c".into(), "4".into()],
        vec!["-n".into(), "-2".into(), lines.clone()],
        vec!["-c".into(), "-3".into(), lines.clone()],
        vec!["-n-2".into(), lines.clone()],
        vec!["--lines=-2".into(), lines.clone()],
        vec!["--bytes=-4".into(), bytes.clone()],
        vec!["-2".into(), lines.clone()],
        vec!["-2c".into(), bytes.clone()],
        vec!["-c2".into(), bytes.clone()],
        vec!["-z".into(), "-n".into(), "2".into()],
        vec!["-v".into(), "-n1".into(), lines.clone(), bytes.clone()],
        vec!["-q".into(), lines.clone(), bytes.clone()],
        vec!["-n".into(), "0".into(), lines.clone()],
        vec!["-c".into(), "0".into(), lines.clone()],
        vec!["-n".into(), "-0".into(), lines.clone()],
        vec!["-c".into(), "-0".into(), lines.clone()],
        vec!["-c".into(), "1k".into(), big.clone()],
        vec!["-c".into(), "1kB".into(), big.clone()],
        vec!["-c".into(), "2b".into(), big.clone()],
        vec!["-n".into(), "-10".into(), big.clone()],
        vec!["-c".into(), "-100".into(), big.clone()],
        vec!["-c".into(), "-49999".into(), big.clone()],
        vec!["-c".into(), "-50000".into(), big.clone()],
        vec!["--presume-input-pipe".into()],
        vec![
            "---presume-input-pipe".into(),
            "-n".into(),
            "-3".into(),
            lines.clone(),
        ],
        vec!["/nonexistent-head-test".into(), lines.clone()],
        vec!["/tmp".into(), lines.clone()],
        vec!["--".into(), lines.clone(), "-n".into()],
        vec![lines.clone(), "--".into(), "-n".into()],
        vec!["h5-posix".into(), "-n".into(), "2".into()],
    ];
    for args in cases {
        let argrefs: Vec<&str> = args.iter().map(|s| s.as_str()).collect();
        let gnu = run_head(&head_shim_dir(true), &argrefs, b"");
        let ours = run_head(&head_shim_dir(false), &argrefs, b"");
        assert_eq!(
            (gnu.0, &gnu.1, &gnu.2),
            (ours.0, &ours.1, &ours.2),
            "mismatch for args {:?}",
            argrefs
        );
    }
}

#[test]
fn gnu_differential_stdin() {
    let input = b"a b c\nl2\nl3\nl4\nl5\n";
    let cases: Vec<Vec<String>> = vec![
        vec![],
        vec!["-n".into(), "2".into()],
        vec!["-c".into(), "5".into()],
        vec!["-n".into(), "-2".into()],
        vec!["-c".into(), "-3".into()],
        vec!["-z".into(), "-n".into(), "-1".into()],
        vec!["-v".into()],
    ];
    for args in cases {
        let argrefs: Vec<&str> = args.iter().map(|s| s.as_str()).collect();
        let gnu = run_head(&head_shim_dir(true), &argrefs, input);
        let ours = run_head(&head_shim_dir(false), &argrefs, input);
        assert_eq!(
            (gnu.0, &gnu.1, &gnu.2),
            (ours.0, &ours.1, &ours.2),
            "args {:?}",
            argrefs
        );
    }
}

#[test]
fn gnu_differential_errors() {
    let cases: Vec<Vec<String>> = vec![
        vec!["--help".into()],
        vec!["--version".into()],
        vec!["-x".into()],
        vec!["--bogus".into()],
        vec!["--lines".into()],
        vec!["-c".into()],
        vec!["-n".into(), "10x".into()],
        vec!["-c".into(), "99999999999999999999999".into()],
        vec!["-5x".into()],
        vec![
            "-c".into(),
            "-18446744073709551615".into(),
            "/tmp/sigmaos-head-test-lines".into(),
        ],
        vec!["--ambiguous-prefix".into()],
        vec!["--quiet=1".into()],
    ];
    for args in cases {
        let argrefs: Vec<&str> = args.iter().map(|s| s.as_str()).collect();
        let gnu = run_head(&head_shim_dir(true), &argrefs, b"");
        let ours = run_head(&head_shim_dir(false), &argrefs, b"");
        assert_eq!(
            (gnu.0, &gnu.1, &gnu.2),
            (ours.0, &ours.1, &ours.2),
            "args {:?}",
            argrefs
        );
    }
}
