use pretty_assertions::assert_eq;
use sigmaos_head::{head_file, head_reader, Limit};
use std::io::{BufReader, Cursor};

#[test]
fn first_ten_lines_default() {
    let data = "1\n2\n3\n4\n5\n6\n7\n8\n9\n10\n11\n12\n";
    let mut out = Vec::new();
    head_reader(
        BufReader::new(Cursor::new(data)),
        Limit::default(),
        &mut out,
    )
    .unwrap();
    assert_eq!(
        String::from_utf8(out).unwrap(),
        "1\n2\n3\n4\n5\n6\n7\n8\n9\n10\n"
    );
}

#[test]
fn custom_line_count() {
    let data = "a\nb\nc\n";
    let mut out = Vec::new();
    head_reader(BufReader::new(Cursor::new(data)), Limit::Lines(2), &mut out).unwrap();
    assert_eq!(String::from_utf8(out).unwrap(), "a\nb\n");
}

#[test]
fn byte_limit() {
    let data = "hello world";
    let mut out = Vec::new();
    head_reader(BufReader::new(Cursor::new(data)), Limit::Bytes(5), &mut out).unwrap();
    assert_eq!(String::from_utf8(out).unwrap(), "hello");
}

#[test]
fn file_head() {
    let p = std::env::temp_dir().join(format!("sighead-{}", std::process::id()));
    std::fs::write(&p, b"x\ny\nz\n").unwrap();
    let out = head_file(p.to_str().unwrap(), Limit::Lines(1)).unwrap();
    assert_eq!(out, b"x\n");
    let _ = std::fs::remove_file(&p);
}
