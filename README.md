# SigmaOS-head

head(1)-compatible output tool — faithful port of GNU head.c.

- `-n/-c` line/byte limits with optional `-` elide-from-end counts
- Obsolete `-NUM` syntax, `--lines=`/`--bytes=` long options
- `-z` NUL delimiter, `-q`/`-v` header control, multi-file headers
- Multiplicative suffixes (`kB`, `K`, `KiB`, `b`, `M`, `G`, ...)
- Regular-file elide via seek; streaming buffer for pipes/`--presume-input-pipe`
- getopt_long permutation honoring `POSIXLY_CORRECT`
- Diagnostics use argv[0] verbatim; quotearg-style filename quoting

## Build & Test

```sh
cargo build
cargo test
cargo clippy --all-targets -- -D warnings
cargo fmt --check
```

Differential contract: byte-identical stdout/stderr/exit-code vs GNU
`head` 9.4 for the supported option surface (see `tests/integration_test.rs`).

## License

GPL-3.0-or-later — see [LICENSE](LICENSE).
