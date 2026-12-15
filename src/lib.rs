//! head — faithful port of GNU coreutils head.c.
//!
//! Observable behaviour ported:
//!   - first-N lines/bytes, all-but-last-N ("elide") for both regular
//!     files (seek-based backward scan / size arithmetic) and pipes
//!     (streaming buffers), -z NUL line delimiter
//!   - obsolete `-NUM` argv[1] syntax with trailing option letters
//!   - -q/-v/--quiet/--silent/--verbose header modes
//!   - xdectoumax multiplier suffixes (b k K kB KB KiB M MB MiB G ...)
//!   - GNU diagnostics via quotef/quoteaf/quote (locale quoting)
#![forbid(unsafe_code)]

use std::collections::VecDeque;
use std::fs::{self, File};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::os::unix::ffi::OsStrExt;
use std::path::Path;
use std::sync::OnceLock;

static PROG: OnceLock<Vec<u8>> = OnceLock::new();

/// set_program_name: GNU keeps argv[0] verbatim in diagnostics.
pub fn set_prog(name: &[u8]) {
    let _ = PROG.set(name.to_vec());
}

fn prog() -> &'static [u8] {
    PROG.get().map(|v| v.as_slice()).unwrap_or(b"head")
}

fn diag_head() -> Vec<u8> {
    let mut m = prog().to_vec();
    m.push(b':');
    m.push(b' ');
    m
}

pub const BUFSIZ: usize = 8192;
pub const DEFAULT_NUMBER: u64 = 10;

// ---------------------------------------------------------------------------
// quotearg (gnulib shell-escape / locale quoting) — shared with sibling ports
// ---------------------------------------------------------------------------

/// Whether the locale codeset is UTF-8.
pub fn is_utf8_locale() -> bool {
    static UTF8: OnceLock<bool> = OnceLock::new();
    *UTF8.get_or_init(|| {
        // gnulib resolves the codeset via setlocale(LC_ALL, "") +
        // nl_langinfo(CODESET); locale names like "en_IN" carry no
        // codeset suffix yet resolve to UTF-8 through the locale
        // archive, so ask `locale charmap` when available and fall
        // back to the environment otherwise.
        if let Ok(out) = std::process::Command::new("locale")
            .arg("charmap")
            .stdin(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .output()
        {
            if out.status.success() {
                let cs = String::from_utf8_lossy(&out.stdout).to_ascii_uppercase();
                let cs = cs.trim();
                if cs.contains("UTF-8") || cs.contains("UTF8") {
                    return true;
                }
                if !cs.is_empty() {
                    return false;
                }
            }
        }
        for var in ["LC_ALL", "LC_CTYPE", "LANG"] {
            if let Ok(v) = std::env::var(var) {
                if v.is_empty() {
                    continue;
                }
                let u = v.to_ascii_uppercase();
                return u.contains("UTF-8") || u.contains("UTF8");
            }
        }
        false
    })
}

#[derive(Clone, Copy, PartialEq)]
enum QStyle {
    ShellAlways,
    CQuote,
    Locale,
}

#[derive(Default)]
struct QPass {
    out: Vec<u8>,
    encountered_sq: bool,
    all_compat: bool,
    pending_end: bool,
}

fn is_shell_safe(b: u8) -> bool {
    matches!(b,
        b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9'
        | b'@' | b'%' | b'_' | b'+' | b'=' | b':' | b',' | b'.' | b'/' | b'-')
}

fn quotearg_pass(
    arg: &[u8],
    qtt_colon: bool,
    style: QStyle,
    _cflag: bool,
    pending: bool,
) -> Result<QPass, ()> {
    let mut r = QPass {
        out: Vec::new(),
        encountered_sq: false,
        all_compat: true,
        pending_end: pending,
    };
    match style {
        QStyle::ShellAlways => r.out.push(b'\''),
        QStyle::Locale => {
            if is_utf8_locale() {
                r.out.extend_from_slice("\u{2018}".as_bytes());
            } else {
                r.out.push(b'\'');
            }
        }
        QStyle::CQuote => r.out.push(b'"'),
    }
    let mut i = 0usize;
    while i < arg.len() {
        let b = arg[i];
        if b == b'\'' && style == QStyle::ShellAlways {
            r.encountered_sq = true;
            r.out.extend_from_slice(b"'\\''");
            i += 1;
            continue;
        }
        if b == b'\n' {
            r.out.extend_from_slice(b"\\n");
        } else if b == 0x1b {
            r.out.extend_from_slice(b"\\e");
        } else if b < 0x20 || b == 0x7f {
            r.out.extend_from_slice(format!("\\{:03o}", b).as_bytes());
        } else if b >= 0x80 {
            if is_utf8_locale() {
                // pass UTF-8 sequences through when valid
                let n = utf8_len(b);
                if n > 1 && i + n <= arg.len() && arg[i + 1..i + n].iter().all(|c| c & 0xc0 == 0x80)
                {
                    r.out.extend_from_slice(&arg[i..i + n]);
                    i += n;
                    continue;
                }
            }
            r.out.extend_from_slice(format!("\\{:03o}", b).as_bytes());
        } else if b == b':' && qtt_colon {
            r.out.extend_from_slice(b"\\:");
        } else if !is_shell_safe(b) && style == QStyle::ShellAlways {
            // shell-safe set keeps most punctuation literal in '…' anyway
            r.out.push(b);
        } else {
            r.out.push(b);
        }
        i += 1;
    }
    match style {
        QStyle::ShellAlways => r.out.push(b'\''),
        QStyle::Locale => {
            if is_utf8_locale() {
                r.out.extend_from_slice("\u{2019}".as_bytes());
            } else {
                r.out.push(b'\'');
            }
        }
        QStyle::CQuote => r.out.push(b'"'),
    }
    Ok(r)
}

fn utf8_len(b: u8) -> usize {
    match b {
        0xc0..=0xdf => 2,
        0xe0..=0xef => 3,
        0xf0..=0xf7 => 4,
        0xf8..=0xfb => 5,
        0xfc..=0xfd => 6,
        _ => 1,
    }
}

fn quotearg_shell_full(arg: &[u8], qtt_colon: bool) -> Vec<u8> {
    let r = quotearg_pass(arg, qtt_colon, QStyle::ShellAlways, false, false).unwrap_or_default();
    if !r.encountered_sq {
        return r.out;
    }
    if r.all_compat {
        return quotearg_pass(arg, qtt_colon, QStyle::CQuote, false, false)
            .map(|x| x.out)
            .unwrap_or_default();
    }
    quotearg_pass(arg, qtt_colon, QStyle::ShellAlways, false, r.pending_end)
        .map(|x| x.out)
        .unwrap_or_default()
}

/// quotef(): shell-escape quoting with ':' quoted too.
pub fn quotef(name: &[u8]) -> Vec<u8> {
    match quotearg_pass(name, true, QStyle::ShellAlways, true, false) {
        Ok(v) => v.out,
        Err(()) => quotearg_shell_full(name, false),
    }
}

/// quoteaf(): shell_escape_always — always '…' quoted.
pub fn quoteaf(name: &[u8]) -> Vec<u8> {
    quotearg_shell_full(name, false)
}

/// quote(): locale_quoting_style — ‘’ under UTF-8, '' otherwise.
pub fn quote_locale(name: &[u8]) -> Vec<u8> {
    quotearg_pass(name, false, QStyle::Locale, false, false)
        .map(|x| x.out)
        .unwrap_or_default()
}

// ---------------------------------------------------------------------------
// Input source: seekable File or non-seekable stream
// ---------------------------------------------------------------------------

pub enum Src {
    F(File),
    Pipe(Box<dyn Read>),
}

impl Src {
    pub fn stdin() -> Src {
        // /proc/self/fd/0 open shares the file offset (dup semantics), so
        // seekable stdin keeps working for elide repositioning.
        if let Ok(f) = File::open("/proc/self/fd/0") {
            return Src::F(f);
        }
        Src::Pipe(Box::new(io::stdin()))
    }

    pub fn open(path: &Path) -> io::Result<Src> {
        File::open(path).map(Src::F)
    }

    fn is_regular(&self) -> bool {
        match self {
            Src::F(f) => f.metadata().map(|m| m.is_file()).unwrap_or(false),
            Src::Pipe(_) => fs::metadata("/proc/self/fd/0")
                .map(|m| m.is_file())
                .unwrap_or(false),
        }
    }

    fn blksize(&self) -> u64 {
        use std::os::unix::fs::MetadataExt;
        let md = match self {
            Src::F(f) => f.metadata().ok(),
            Src::Pipe(_) => fs::metadata("/proc/self/fd/0").ok(),
        };
        md.map(|m| m.blksize()).unwrap_or(512)
    }

    fn size(&self) -> Option<u64> {
        match self {
            Src::F(f) => f.metadata().ok().map(|m| m.len()),
            Src::Pipe(_) => fs::metadata("/proc/self/fd/0").ok().map(|m| m.len()),
        }
    }

    fn seek_to(&mut self, off: u64) -> io::Result<()> {
        match self {
            Src::F(f) => {
                f.seek(SeekFrom::Start(off))?;
                Ok(())
            }
            Src::Pipe(_) => Err(io::Error::new(io::ErrorKind::Unsupported, "not seekable")),
        }
    }

    fn seek_cur(&mut self, off: i64) -> io::Result<u64> {
        match self {
            Src::F(f) => f.seek(SeekFrom::Current(off)),
            Src::Pipe(_) => Err(io::Error::new(io::ErrorKind::Unsupported, "not seekable")),
        }
    }
}

impl Read for Src {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self {
            Src::F(f) => f.read(buf),
            Src::Pipe(p) => p.read(buf),
        }
    }
}

// ---------------------------------------------------------------------------
// Diagnostics helpers
// ---------------------------------------------------------------------------

fn stderr_write(b: &[u8]) {
    let _ = io::stderr().write_all(b);
}

fn errno_text(e: &io::Error) -> Vec<u8> {
    let s = e.to_string();
    match s.rfind(" (os error") {
        Some(i) => s.as_bytes()[..i].to_vec(),
        None => s.into_bytes(),
    }
}

/// error(0, errno, fmt, ...) → "head: fmt: strerror"
fn diag_errno_quoted(fmt_head: &[u8], name: &[u8], e: &io::Error) {
    // e.g. "error reading 'name': No such file or directory"
    let mut m = diag_head();
    m.extend_from_slice(fmt_head);
    m.push(b' ');
    m.extend_from_slice(&quoteaf(name));
    m.extend_from_slice(b": ");
    m.extend_from_slice(&errno_text(e));
    m.push(b'\n');
    stderr_write(&m);
}

/// xwrite_stdout: write failure is fatal. EPIPE mimics SIGPIPE death
/// (exit 141, silent); other errors exit 1 with a diagnostic.
fn xwrite_stdout(buf: &[u8]) {
    if buf.is_empty() {
        return;
    }
    let mut out = io::stdout().lock();
    if out.write_all(buf).is_err() {
        // Determine whether it was EPIPE.
        let e = io::Error::last_os_error();
        let kind = e.raw_os_error();
        if kind == Some(32) {
            // EPIPE: GNU dies of SIGPIPE.
            std::process::exit(141);
        }
        let mut m = diag_head();
        m.extend_from_slice(b"error writing 'standard output': ");
        m.extend_from_slice(&errno_text(&e));
        m.push(b'\n');
        stderr_write(&m);
        std::process::exit(1);
    }
    let _ = out.flush();
}

// ---------------------------------------------------------------------------
// elseek / copy_fd
// ---------------------------------------------------------------------------

/// elseek(): seek with diagnostic on failure; returns new offset or -1.
fn elseek(src: &mut Src, off: i64, whence_cur: bool, name: &[u8]) -> i64 {
    let r = if whence_cur {
        src.seek_cur(off)
    } else {
        src.seek_to(off.max(0) as u64).map(|_| off.max(0) as u64)
    };
    match r {
        Ok(v) => v as i64,
        Err(e) => {
            let mut m = diag_head();
            m.extend_from_slice(&quotef(name));
            m.extend_from_slice(if whence_cur {
                b": cannot seek to relative offset "
            } else {
                b": cannot seek to offset "
            });
            m.extend_from_slice(off.to_string().as_bytes());
            m.extend_from_slice(b": ");
            m.extend_from_slice(&errno_text(&e));
            m.push(b'\n');
            stderr_write(&m);
            -1
        }
    }
}

enum CopyStatus {
    Ok,
    ReadError,
    UnexpectedEof,
}

fn copy_fd(src: &mut Src, mut n: u64, name: &[u8]) -> CopyStatus {
    let mut buf = vec![0u8; BUFSIZ];
    while n > 0 {
        let want = n.min(BUFSIZ as u64) as usize;
        match src.read(&mut buf[..want]) {
            Ok(0) => return CopyStatus::UnexpectedEof,
            Ok(r) => {
                xwrite_stdout(&buf[..r]);
                n -= r as u64;
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => {
                diag_errno_quoted(b"error reading", name, &e);
                return CopyStatus::ReadError;
            }
        }
    }
    CopyStatus::Ok
}

fn diagnose_copy_fd_failure(err: CopyStatus, name: &[u8]) {
    match err {
        CopyStatus::ReadError => {
            // diagnostic already emitted inside copy_fd
        }
        CopyStatus::UnexpectedEof => {
            let mut m = diag_head();
            m.extend_from_slice(&quotef(name));
            m.extend_from_slice(b": file has shrunk too much\n");
            stderr_write(&m);
        }
        CopyStatus::Ok => {}
    }
}

// ---------------------------------------------------------------------------
// Elide: all but last N bytes
// ---------------------------------------------------------------------------

/// elide_tail_bytes_pipe: stream input, emit everything except the last
/// n_elide bytes. Output-equivalent to GNU's double/chunked buffering.
fn elide_tail_bytes_pipe(src: &mut Src, n_elide: u64, current_pos: i64, name: &[u8]) -> bool {
    if n_elide == u64::MAX {
        // SIZE_MAX < n_elide + READ_BUFSIZE check (u64::MAX + buf overflows)
        let mut m = diag_head();
        m.extend_from_slice(&quote_locale(n_elide.to_string().as_bytes()));
        m.extend_from_slice(b": number of bytes is too large\n");
        stderr_write(&m);
        std::process::exit(1);
    }
    let mut pending: VecDeque<u8> = VecDeque::new();
    let mut buf = vec![0u8; BUFSIZ];
    let mut emitted: u64 = 0;
    let mut ok = true;
    loop {
        match src.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                pending.extend(&buf[..n]);
                if pending.len() as u64 > n_elide {
                    let emit = pending.len() - n_elide as usize;
                    let chunk: Vec<u8> = pending.drain(..emit).collect();
                    xwrite_stdout(&chunk);
                    emitted += emit as u64;
                }
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => {
                diag_errno_quoted(b"error reading", name, &e);
                ok = false;
                break;
            }
        }
    }
    if current_pos >= 0 && elseek(src, current_pos + emitted as i64, false, name) < 0 {
        ok = false;
    }
    ok
}

/// elide_tail_bytes_file
fn elide_tail_bytes_file(
    src: &mut Src,
    n_elide: u64,
    size: u64,
    current_pos: i64,
    name: &[u8],
    presume_pipe: bool,
) -> bool {
    if presume_pipe || current_pos < 0 || size <= src.blksize() {
        return elide_tail_bytes_pipe(src, n_elide, current_pos, name);
    }
    let bytes_remaining = (size as i128 - current_pos as i128).max(0) as u64;
    if bytes_remaining <= n_elide {
        return true;
    }
    match copy_fd(src, bytes_remaining - n_elide, name) {
        CopyStatus::Ok => true,
        e => {
            diagnose_copy_fd_failure(e, name);
            false
        }
    }
}

// ---------------------------------------------------------------------------
// Elide: all but last N lines
// ---------------------------------------------------------------------------

/// elide_tail_lines_pipe: keep the last n_elide lines buffered.
fn elide_tail_lines_pipe(
    src: &mut Src,
    n_elide: u64,
    current_pos: i64,
    name: &[u8],
    line_end: u8,
) -> bool {
    let mut queue: VecDeque<Vec<u8>> = VecDeque::new(); // complete lines pending
    let mut carry: Vec<u8> = Vec::new(); // partial line
    let mut emitted: u64 = 0;
    let mut ok = true;
    let mut buf = vec![0u8; BUFSIZ];

    macro_rules! push_line {
        ($line:expr) => {{
            if n_elide == 0 {
                xwrite_stdout(&$line);
                emitted += $line.len() as u64;
            } else {
                queue.push_back($line.to_vec());
                if queue.len() as u64 > n_elide {
                    let l = queue.pop_front().unwrap();
                    emitted += l.len() as u64;
                    xwrite_stdout(&l);
                }
            }
        }};
    }

    loop {
        match src.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                carry.extend_from_slice(&buf[..n]);
                let mut start = 0usize;
                while let Some(rel) = carry[start..].iter().position(|&b| b == line_end) {
                    let end = start + rel + 1;
                    push_line!(&carry[start..end]);
                    start = end;
                }
                carry.drain(..start);
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => {
                diag_errno_quoted(b"error reading", name, &e);
                ok = false;
                break;
            }
        }
    }
    // trailing partial line counts as a line
    if !carry.is_empty() {
        push_line!(&std::mem::take(&mut carry));
    }
    // remaining queued lines are the last n_elide — not emitted
    if current_pos >= 0 && elseek(src, current_pos + emitted as i64, false, name) < 0 {
        ok = false;
    }
    ok
}

/// elide_tail_lines_seekable: backward BUFSIZ scan on a regular file.
fn elide_tail_lines_seekable(
    src: &mut Src,
    mut n_lines: u64,
    start_pos: i64,
    size: i64,
    name: &[u8],
    line_end: u8,
) -> bool {
    let mut buffer = vec![0u8; BUFSIZ];
    let mut pos = size;
    let mut bytes_read = ((pos - start_pos) % BUFSIZ as i64) as usize;
    if bytes_read == 0 {
        bytes_read = BUFSIZ;
    }
    pos -= bytes_read as i64;
    if elseek(src, pos, false, name) < 0 {
        return false;
    }
    bytes_read = match src.read(&mut buffer[..bytes_read]) {
        Ok(n) => n,
        Err(e) => {
            diag_errno_quoted(b"error reading", name, &e);
            return false;
        }
    };

    let all_lines = n_lines == 0;
    if n_lines > 0 && bytes_read > 0 && buffer[bytes_read - 1] != line_end {
        n_lines -= 1;
    }

    loop {
        let mut n = bytes_read;
        while n > 0 {
            if all_lines {
                n -= 1;
            } else {
                // memrchr: last line_end in buffer[..n]
                match buffer[..n].iter().rposition(|&b| b == line_end) {
                    Some(idx) => n = idx,
                    None => break,
                }
            }
            if n_lines == 0 {
                // found the (n_elide+1)-th newline from the end boundary
                if start_pos < pos {
                    if elseek(src, start_pos, false, name) < 0 {
                        return false;
                    }
                    match copy_fd(src, (pos - start_pos) as u64, name) {
                        CopyStatus::Ok => {}
                        e => {
                            diagnose_copy_fd_failure(e, name);
                            return false;
                        }
                    }
                }
                xwrite_stdout(&buffer[..n + 1]);
                return elseek(src, pos + n as i64 + 1, false, name) >= 0;
            }
            n_lines -= 1;
        }
        if pos == start_pos {
            return true; // not enough lines
        }
        pos -= BUFSIZ as i64;
        if elseek(src, pos, false, name) < 0 {
            return false;
        }
        match src.read(&mut buffer) {
            Ok(n) => bytes_read = n,
            Err(e) => {
                diag_errno_quoted(b"error reading", name, &e);
                return false;
            }
        }
        if bytes_read == 0 {
            return true;
        }
    }
}

fn elide_tail_lines_file(
    src: &mut Src,
    n_elide: u64,
    size: u64,
    current_pos: i64,
    name: &[u8],
    line_end: u8,
    presume_pipe: bool,
) -> bool {
    if presume_pipe || current_pos < 0 || size <= src.blksize() {
        return elide_tail_lines_pipe(src, n_elide, current_pos, name, line_end);
    }
    if (size as i128) <= current_pos as i128 {
        return true;
    }
    elide_tail_lines_seekable(src, n_elide, current_pos, size as i64, name, line_end)
}

// ---------------------------------------------------------------------------
// head_bytes / head_lines / head / head_file
// ---------------------------------------------------------------------------

fn head_bytes(src: &mut Src, mut to_write: u64, name: &[u8]) -> bool {
    let mut buffer = vec![0u8; BUFSIZ];
    let mut to_read = BUFSIZ;
    while to_write > 0 {
        if to_write < to_read as u64 {
            to_read = to_write as usize;
        }
        match src.read(&mut buffer[..to_read]) {
            Ok(0) => break,
            Ok(n) => {
                xwrite_stdout(&buffer[..n]);
                to_write -= n as u64;
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => {
                diag_errno_quoted(b"error reading", name, &e);
                return false;
            }
        }
    }
    true
}

fn head_lines(src: &mut Src, mut lines_to_write: u64, name: &[u8], line_end: u8) -> bool {
    let mut buffer = vec![0u8; BUFSIZ];
    while lines_to_write > 0 {
        let bytes_read = match src.read(&mut buffer) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => {
                diag_errno_quoted(b"error reading", name, &e);
                return false;
            }
        };
        let mut bytes_to_write = 0usize;
        while bytes_to_write < bytes_read {
            bytes_to_write += 1;
            if buffer[bytes_to_write - 1] == line_end {
                lines_to_write -= 1;
                if lines_to_write == 0 {
                    let past = bytes_read - bytes_to_write;
                    // try to seek back; only diagnose for regular files
                    if src.seek_cur(-(past as i64)).is_err() && src.is_regular() {
                        let _ = elseek(src, -(past as i64), true, name);
                    }
                    break;
                }
            }
        }
        xwrite_stdout(&buffer[..bytes_to_write]);
    }
    true
}

/// head(): dispatch after header. Returns ok.
#[allow(clippy::too_many_arguments)]
pub fn head(
    src: &mut Src,
    name: &[u8],
    n_units: u64,
    count_lines: bool,
    elide_from_end: bool,
    print_headers: bool,
    line_end: u8,
    presume_input_pipe: bool,
) -> bool {
    if print_headers {
        write_header(name);
    }
    if elide_from_end {
        // fstat + current_pos: only regular files with usable size get
        // a position (pipes stay at -1).
        let is_reg = src.is_regular();
        let st_size = if is_reg { src.size().unwrap_or(0) } else { 0 };
        let mut current_pos: i64 = -1;
        if is_reg && !presume_input_pipe {
            match src.seek_cur(0) {
                Ok(p) => current_pos = p as i64,
                Err(_) => {
                    let _ = elseek(src, 0, true, name);
                    return false;
                }
            }
        }
        return if count_lines {
            elide_tail_lines_file(
                src,
                n_units,
                st_size,
                current_pos,
                name,
                line_end,
                presume_input_pipe,
            )
        } else {
            elide_tail_bytes_file(src, n_units, st_size, current_pos, name, presume_input_pipe)
        };
    }
    if count_lines {
        head_lines(src, n_units, name, line_end)
    } else {
        head_bytes(src, n_units, name)
    }
}

fn write_header(filename: &[u8]) {
    use std::sync::atomic::{AtomicBool, Ordering};
    static FIRST: AtomicBool = AtomicBool::new(true);
    let first = FIRST.swap(false, Ordering::Relaxed);
    let prefix = if first { "" } else { "\n" };
    let mut m = prefix.as_bytes().to_vec();
    m.extend_from_slice(b"==> ");
    m.extend_from_slice(filename);
    m.extend_from_slice(b" <==\n");
    xwrite_stdout(&m);
}

/// head_file(): open (or stdin for "-"), head, close.
/// Returns ok. `filename` is the display name ("standard input" for "-").
pub fn head_file(
    path: Option<&[u8]>,
    n_units: u64,
    count_lines: bool,
    elide_from_end: bool,
    print_headers: bool,
    line_end: u8,
    presume_input_pipe: bool,
) -> bool {
    let is_stdin = path.is_none() || path == Some(b"-");
    let name: &[u8] = if is_stdin {
        b"standard input"
    } else {
        path.unwrap()
    };
    let mut src = if is_stdin {
        Src::stdin()
    } else {
        match Src::open(Path::new(std::ffi::OsStr::from_bytes(path.unwrap()))) {
            Ok(s) => s,
            Err(e) => {
                // cannot open %s for reading
                let mut m = diag_head();
                m.extend_from_slice(b"cannot open ");
                m.extend_from_slice(&quoteaf(name));
                m.extend_from_slice(b" for reading: ");
                m.extend_from_slice(&errno_text(&e));
                m.push(b'\n');
                stderr_write(&m);
                return false;
            }
        }
    };
    let ok = head(
        &mut src,
        name,
        n_units,
        count_lines,
        elide_from_end,
        print_headers,
        line_end,
        presume_input_pipe,
    );
    // close errors only apply to real files
    if !is_stdin {
        // File close errors are rare; skip explicit check (drop closes)
    }
    ok
}

// ---------------------------------------------------------------------------
// string_to_integer: xdectoumax port
// ---------------------------------------------------------------------------

#[derive(Debug, PartialEq)]
pub enum NumErr {
    Invalid,
    Overflow,
}

/// xdectoumax wrapper: prints the GNU diagnostic and exits 1 on error.
pub fn string_to_integer_or_die(count_lines: bool, s: &[u8]) -> u64 {
    match string_to_integer_inner(s) {
        Ok(v) => v,
        Err(e) => {
            let what = if count_lines {
                b"invalid number of lines".as_slice()
            } else {
                b"invalid number of bytes".as_slice()
            };
            let mut m = diag_head();
            m.extend_from_slice(what);
            m.extend_from_slice(b": ");
            m.extend_from_slice(&quote_locale(s));
            match e {
                NumErr::Overflow => {
                    m.extend_from_slice(b": Value too large for defined data type");
                }
                NumErr::Invalid => {}
            }
            m.push(b'\n');
            stderr_write(&m);
            std::process::exit(1);
        }
    }
}

/// xdectoumax parse (testable form of string_to_integer_or_die).
pub fn parse_number(s: &[u8]) -> Result<u64, NumErr> {
    string_to_integer_inner(s)
}

fn string_to_integer_inner(s: &[u8]) -> Result<u64, NumErr> {
    // skip leading C-locale isspace
    let mut i = 0usize;
    while i < s.len() && matches!(s[i], b' ' | b'\t' | b'\n' | 0x0b | 0x0c | b'\r') {
        i += 1;
    }
    if i < s.len() && s[i] == b'-' {
        return Err(NumErr::Invalid);
    }
    if i < s.len() && s[i] == b'+' {
        i += 1;
    }
    let digits_start = i;
    let mut tmp: u64 = 0;
    let mut overflow = false;
    while i < s.len() && s[i].is_ascii_digit() {
        let d = (s[i] - b'0') as u64;
        match tmp.checked_mul(10).and_then(|v| v.checked_add(d)) {
            Some(v) => tmp = v,
            None => overflow = true,
        }
        i += 1;
    }
    if i == digits_start {
        if i < s.len() && b"bkKmMGTPEZYRQ0".contains(&s[i]) {
            tmp = 1;
        } else {
            return Err(NumErr::Invalid);
        }
    }
    if i >= s.len() {
        return if overflow {
            Err(NumErr::Overflow)
        } else {
            Ok(tmp)
        };
    }
    const VALID: &[u8] = b"bkKmMGTPEZYRQ0";
    if !VALID.contains(&s[i]) {
        return Err(if overflow {
            NumErr::Overflow
        } else {
            NumErr::Invalid
        });
    }
    let mut base: u128 = 1024;
    let mut suffixes = 1usize;
    if matches!(
        s[i],
        b'E' | b'G' | b'k' | b'K' | b'M' | b'P' | b'Q' | b'R' | b'T' | b'Y' | b'Z'
    ) && i + 1 < s.len()
    {
        match s[i + 1] {
            b'i' if i + 2 < s.len() && s[i + 2] == b'B' => suffixes += 2,
            b'B' | b'D' => {
                base = 1000;
                suffixes += 1;
            }
            _ => {}
        }
    }
    let mut ov = overflow;
    let scale_pow = |tmp: &mut u64, power: u32, base: u128| -> bool {
        let mut m = *tmp as u128;
        for _ in 0..power {
            m *= base;
            if m > u64::MAX as u128 {
                return true;
            }
        }
        *tmp = m as u64;
        false
    };
    match s[i] {
        b'b' => {
            let m = (tmp as u128) * 512;
            if m > u64::MAX as u128 {
                ov = true;
            } else {
                tmp = m as u64;
            }
        }
        b'E' => ov |= scale_pow(&mut tmp, 6, base),
        b'G' => ov |= scale_pow(&mut tmp, 3, base),
        b'k' | b'K' => ov |= scale_pow(&mut tmp, 1, base),
        b'M' => ov |= scale_pow(&mut tmp, 2, base),
        b'P' => ov |= scale_pow(&mut tmp, 5, base),
        b'Q' => ov |= scale_pow(&mut tmp, 10, base),
        b'R' => ov |= scale_pow(&mut tmp, 9, base),
        b'T' => ov |= scale_pow(&mut tmp, 4, base),
        b'Y' => ov |= scale_pow(&mut tmp, 8, base),
        b'Z' => ov |= scale_pow(&mut tmp, 7, base),
        _ => unreachable!(),
    }
    i += suffixes;
    if i < s.len() {
        return Err(if ov {
            NumErr::Overflow
        } else {
            NumErr::Invalid
        });
    }
    if ov {
        Err(NumErr::Overflow)
    } else {
        Ok(tmp)
    }
}

/// Whether LC_MESSAGES resolves to an English locale. GNU suppresses
/// the --help "Report any translation bugs" line for en_* locales only.
/// Uses `locale` so invalid locale names fall back to "C" exactly like
/// setlocale(LC_ALL, "").
pub fn lc_messages_is_en() -> bool {
    use std::sync::OnceLock;
    static EN: OnceLock<bool> = OnceLock::new();
    *EN.get_or_init(|| {
        let Ok(out) = std::process::Command::new("locale")
            .stdin(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .output()
        else {
            return false;
        };
        if !out.status.success() {
            return false;
        }
        let s = String::from_utf8_lossy(&out.stdout);
        s.lines().any(|l| {
            l.strip_prefix("LC_MESSAGES=")
                .map(|v| v.trim().trim_matches('"').starts_with("en_"))
                .unwrap_or(false)
        })
    })
}
