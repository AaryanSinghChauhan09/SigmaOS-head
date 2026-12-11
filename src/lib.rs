//! head — print the first part of files.
#![forbid(unsafe_code)]

use std::fs::File;
use std::io::{self, BufRead, BufReader, Read};

/// Limit: either lines or bytes.
#[derive(Debug, Clone, Copy)]
pub enum Limit {
    Lines(u64),
    Bytes(u64),
}

impl Default for Limit {
    fn default() -> Self {
        Limit::Lines(10)
    }
}

/// Read up to `limit` lines/bytes from reader, write to out.
/// Returns bytes written. Stops early (does not consume rest).
pub fn head_reader<R: BufRead, W: io::Write>(
    mut r: R,
    limit: Limit,
    out: &mut W,
) -> io::Result<u64> {
    let mut written = 0u64;
    match limit {
        Limit::Bytes(n) => {
            let mut remaining = n;
            let mut buf = [0u8; 8192];
            while remaining > 0 {
                let want = remaining.min(buf.len() as u64) as usize;
                let nread = r.read(&mut buf[..want])?;
                if nread == 0 {
                    break;
                }
                out.write_all(&buf[..nread])?;
                written += nread as u64;
                remaining -= nread as u64;
            }
        }
        Limit::Lines(n) => {
            for _ in 0..n {
                let mut line = Vec::new();
                let nread = r.read_until(b'\n', &mut line)?;
                if nread == 0 {
                    break;
                }
                out.write_all(&line)?;
                written += nread as u64;
            }
        }
    }
    out.flush()?;
    Ok(written)
}

/// Head a whole file into a Vec (convenience).
pub fn head_file(path: &str, limit: Limit) -> io::Result<Vec<u8>> {
    let f = File::open(path)?;
    let mut out = Vec::new();
    head_reader(BufReader::new(f), limit, &mut out)?;
    Ok(out)
}
