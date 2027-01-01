# `jog`

A single-binary, Rust-based static file code generator inspired by Ned Batchelder's
[`cog`](https://github.com/nedbat/cog).

`jog` scans static source files for embedded JavaScript blocks, executes them with the pure-Rust
[Boa](https://boajs.dev/) engine, and writes the generated output directly beneath each block inside
the same file—with zero runtime dependencies in CI/CD.

## Example

```markdown
<!-- [[[jog
jog.outl();
for (const name of ["alpha", "beta", "gamma"]) {
  jog.outl(`- ${name}`);
}
]]] -->

- alpha
- beta
- gamma
<!-- [[[end]]] -->
```

## Usage

```bash
# Process a file and print to stdout
jog README.md

# Replace files in-place
jog -r src/ README.md

# Verify files are up-to-date in CI (exits with status 5 on drift)
jog --check src/ README.md

# Enable checksum protection on generated blocks
jog -r -c src/
```

## Project Layout

- `crates/jog/src/cli.rs` & `crates/jog/src/options.rs` — CLI argument parsing (`clap`) and runtime configuration
- `crates/jog/src/runner.rs` — `.gitignore`-aware file discovery, parallel execution, atomic writes, `--check`
- `crates/jog/src/parser.rs` — Fast-path (`memmem`) + 3-state marker parser (`Outside` → `InCode` → `InOutput`)
- `crates/jog/src/whitespace.rs` — Common prefix stripping, dedent/reindent, blank-line trimming
- `crates/jog/src/checksum.rs` — SHA-256 `(sum: ...)` verification and formatting
- `crates/jog/src/host_api.rs` — Sandboxed `jog` global API (`out`, `outl`, `readFile`, `readJson`, etc.)
- `crates/jog/src/engine/` — `JsEngine` trait and `BoaEngine` implementation
- `docs/architecture.md` — High-level architecture report

## License

MIT
