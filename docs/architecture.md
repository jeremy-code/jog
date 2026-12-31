# `jog` — High-Level Architecture Report

## 1. Executive Summary

`jog` is a single-binary, Rust-based static file code generator inspired by Ned Batchelder's [`cog`](https://github.com/nedbat/cog) (`cogapp`). Like `cog`, `jog` scans static source files (Markdown, C/C++, Rust, TypeScript, config files, etc.) for embedded code blocks, executes them, and writes the generated output directly beneath the generator block inside the same file.

Where `cog` relies on a Python installation (`pip install cogapp`) and executes Python snippets, `jog` compiles to a standalone native binary and executes JavaScript using the pure-Rust **Boa** engine (`boa_engine`). It is purpose-built for lightweight, inline code generation—such as lookup tables, enum mappings, and auto-updated README snippets—with zero runtime dependencies in CI/CD environments.

## 2. Reference Analysis: Lessons from `nedbat/cog`

`cog` has survived for over two decades because its core model is remarkably simple and predictable. Translating it to Rust means preserving its proven mechanics while shedding Python-specific baggage.

### What `cog` Gets Right (Keep)

* **Stateful Line-by-Line Processing (`CogGenerator`):** `cog` does not parse the host language's AST. It treats every file as plain text and scans line-by-line for three configurable markers:

  * Start of code: `[[[cog` (in `jog`: `[[[jog`)

  * End of code / start of output: `]]]`

  * End of output: `[[[end]]]`

* **Per-File Execution Scope:** All generator blocks within a single file share the same global execution context (variables/functions defined in block 1 are available in block 2), while separate files are isolated from one another.

* **Whitespace & Comment-Prefix Normalization (`whiteutils.py`):** `cog` automatically detects and strips common leading whitespace and comment prefixes (e.g., `//`, `#`, `<!--`) from generator blocks before execution, and supports clean dedenting/re-indenting of output.

* **Checksums (`-c`):** `cog` can append a hash of the generated output to the `[[[end]]]` line (e.g., `[[[end]]] (sum: ...)`). If a human manually edits the generated section, `cog` detects the mismatch and refuses to overwrite it.

* **CI-Friendly Flags:** `--check` (exit non-zero if any file would change), `-r` (replace in-place), `-d` (delete generator code from output), `-p` (prologue code injected before every file), and `-D key=val` (inject globals from the CLI).

### What to Drop or Defer for `jog` v1

* **Python-specific flags:** `-I` (`sys.path` manipulation), `-e` (Python-specific empty warnings), and `exec`-style arbitrary module imports.

* **Shelling out / Subprocesses:** Since `jog` targets simple inline codegen, omitting `exec()` / subprocess spawning by default keeps execution fast, deterministic, and safer in CI.

## 3. System Architecture & Data Flow

`jog` is structured as a clean, linear pipeline. A key performance optimization is **lazy runtime initialization**: files that do not contain a `[[[jog` marker are skipped without ever spinning up a Boa JavaScript context.

```
                       ┌──────────────────────────┐
                       │     CLI (clap) & Args    │
                       │  --check, -r, -c, -D, -p │
                       └────────────┬─────────────┘
                                    │
                                    ▼
                       ┌──────────────────────────┐
                       │   File Walker (ignore)   │
                       │  Respects .gitignore,    │
                       │  supports stdin/stdout   │
                       └────────────┬─────────────┘
                                    │ (parallelizable via rayon)
                                    ▼
                       ┌──────────────────────────┐
                       │   Marker State Machine   │
                       │  Outside -> InCode ->    │
                       │  InOutput (fast-path     │
                       │  skip if no markers)     │
                       └────────────┬─────────────┘
                                    │
                  ┌─────────────────┴─────────────────┐
                  ▼                                   ▼
   ┌─────────────────────────────┐     ┌─────────────────────────────┐
   │  Whitespace / Prefix Util   │     │   JS Engine Trait (Boa)     │
   │  Strip comment prefixes &   │────▶│  1 Context per file         │
   │  dedent before eval         │     │  Injects `jog` host API     │
   └─────────────────────────────┘     └──────────────┬──────────────┘
                                                      │
                                                      ▼
                                       ┌─────────────────────────────┐
                                       │  Output Assembly & Checksum │
                                       │  Verify old sum, compute    │
                                       │  new sum, format output     │
                                       └──────────────┬──────────────┘
                                                      │
                                                      ▼
                                       ┌─────────────────────────────┐
                                       │   Writer / Drift Checker    │
                                       │  Write in-place (-r),       │
                                       │  stdout, or fail (--check)  │
                                       └─────────────────────────────┘

```

## 4. Proposed Rust Module Layout

```
jog/
├── Cargo.toml
└── src/
    ├── main.rs            # Entry point, exit code handling
    ├── cli.rs             # clap definitions & CLI-to-Options mapping
    ├── options.rs         # JogOptions struct (equivalent to CogOptions)
    ├── runner.rs          # File discovery, stdin/stdout, atomic writes, --check
    ├── parser.rs          # Line-by-line state machine for [[[jog / ]]] / [[[end]]]
    ├── whitespace.rs      # Port of cog's whiteutils (common prefix, dedent, reindent)
    ├── checksum.rs        # Checksum parsing, verification, and generation
    ├── host_api.rs        # `jog` JS global object (out, outl, readFile, readJson, etc.)
    └── engine/
        ├── mod.rs         # JsEngine trait definition
        └── boa.rs         # Boa (`boa_engine`) implementation

```

## 5. Core Component Design

### 5.1 Marker Parser State Machine (`parser.rs`)

The parser operates as a simple 3-state machine over the lines of an input file. Because it matches markers as substrings on plain text lines, `jog` stays completely language-agnostic.

#### States & Transitions

```
                  sees `[[[jog` (without `]]]`)
   ┌───────────┐ ───────────────────────────────▶ ┌───────────┐
   │  Outside  │                                  │  InCode   │
   └─────▲─────┘ ◀── (error: unexpected EOF)      └─────┬─────┘
         │                                              │
         │ sees `[[[end]]]`                             │ sees `]]]`
         │ (execute code,                               ▼
         │  emit output)                          ┌───────────┐
         └────────────────────────────────────────│ InOutput  │
                                                  └───────────┘
```

1. **`Outside`:** Echoes lines verbatim to the output buffer.
   * On encountering a line containing `[[[jog`:
     * Records the current line number (`code_start_line`) for accurate JS error reporting.
     * Emits the marker line verbatim (unless `-d` / delete-code mode is active).
     * If the same line also contains `]]]` (a single-line generator block), it extracts the inline code between the markers and transitions directly to `InOutput`.
     * Otherwise, it clears the code buffer and transitions to `InCode`.

2. **`InCode`:** Buffers each line into `code_lines` and echoes it verbatim (unless `-d` is active).
   * On encountering a line containing `]]]`: transitions to `InOutput` and resets the `previous_output` buffer.
   * On encountering another `[[[jog` or `[[[end]]]`: returns a parse error (nested/malformed block).
   * On EOF: returns an error (unterminated generator block).

3. **`InOutput`:** Captures existing generated lines into `previous_output` instead of echoing them immediately.
   * On encountering a line containing `[[[end]]]`:
     1. **Verify checksum** (if `-c` is enabled and a `(sum: ...)` token is present on the end marker).
     2. **Normalize code** via `whitespace.rs` (strip shared leading whitespace/comment prefix).
     3. **Lazy-init `BoaEngine`** if this is the first generator block in the file, and run any `-p` prologue first.
     4. **Set `jog.previous`** to the captured `previous_output` string.
     5. **Evaluate** the buffered JS code with `code_start_line` as the offset.
     6. **Emit** the newly generated output followed by the `[[[end]]]` line (updating its checksum if `-c` is enabled).
     7. **Reset** buffers and transition back to `Outside`.
   * On EOF: returns an error (missing `[[[end]]]`).

#### Edge Cases to Handle Early

* **Line endings (`\n` vs `\r\n`):** Preserve the file's original line-ending style when echoing lines and writing generated output so `--check` doesn't produce false diffs on Windows.
* **Nested marker text inside JS strings:** Just like `cog`, matching `]]]` anywhere on a line in `InCode` can trip over JS array literals like `const a = [[[1]]];`. Documenting this (and supporting custom `--markers`) matches `cog`'s pragmatic trade-off.
* **Delete-code mode (`-d`):** Drops the `[[[jog ... ]]]` block and `[[[end]]]` markers while keeping only the generated output.

### 5.2 Whitespace & Comment-Prefix Normalization (`whitespace.rs`)

A direct port of `cogapp/whiteutils.py`:

* **`common_prefix(lines)`:** Finds the longest shared leading whitespace (and optional comment prefix) across non-blank lines in a code block.

* **`reindent_block(lines, new_indent)`:** Strips the common prefix before passing code to Boa, and optionally normalizes indentation on `jog.out()` / `jog.outl()` calls so generated code aligns cleanly with the surrounding file.

### 5.3 JavaScript Engine Abstraction (`engine/`)

To keep the door open for alternative runtimes later (e.g., `rquickjs` for smaller binaries or an opt-in external Node.js runner) without coupling the parser to Boa, define a minimal trait:

```
pub trait JsEngine {
    fn set_global_string(&mut self, name: &str, value: &str) -> Result<()>;
    fn eval(&mut self, code: &str, filename: &str, line_offset: usize) -> Result<()>;
    fn take_output(&mut self) -> String;
}

```

* **`BoaEngine`:** Wraps `boa_engine::Context`. Because Boa is 100% pure Rust, `jog` can be cross-compiled to static binaries (`x86_64-unknown-linux-musl`, `aarch64-apple-darwin`, Windows) with zero C/C++ toolchain dependencies.

* **Error Reporting:** Track the starting line number of each `[[[jog` block in the host file so JS syntax/runtime errors report the exact file and line number in the user's document.

### 5.4 Minimal Host API (`host_api.rs`)

Because ECMAScript has no built-in I/O standard library, `jog` injects a global `jog` object into the Boa context. Keeping this API small and focused on inline codegen avoids reinventing Node.js:

| Property / Method | Description | 
| ----- | ----- | 
| `jog.out(text, opts?)` | Appends `text` to the current block's output buffer. Supports `{ dedent, trimblanklines }`. | 
| `jog.outl(text, opts?)` | Same as `jog.out`, automatically appending a newline (`\n`). | 
| `jog.inFile` / `jog.outFile` | Path to the current input/output file. | 
| `jog.previous` | String containing the previously generated output (useful for incremental updates). | 
| `jog.msg(text)` | Prints a diagnostic message to `stderr`. | 
| `jog.error(text)` | Aborts processing with a user-defined error message. | 
| `jog.readFile(path)` | Reads a UTF-8 file relative to the current file or project root (read-only). | 
| `jog.readJson(path)` | Convenience helper: reads and parses a JSON file directly into a JS object. | 

*(Optional v1.1 additions: `jog.readToml(path)`, `jog.readYaml(path)`, and `jog.glob(pattern)` for data-driven table/index generation.)*

### 5.5 Checksums & CI Ergonomics (`checksum.rs` & `runner.rs`)

* **Checksums (`-c`):** When enabled, `jog` appends a short hash (e.g., first 10 hex chars of SHA-256 or MD5 for `cog` familiarity) to the `[[[end]]]` line: `[[[end]]] (sum: a1b2c3d4e5)`. On subsequent runs, it verifies the existing output against that hash before overwriting.

* **Drift Detection (`--check`):** Processes files in memory and compares the generated string against the original file content. If any file differs, `jog` prints the list of out-of-date files and exits with status code `1` (or `5`, matching `cog`), making it a drop-in CI check.

## 6. Key Trade-offs & Considerations

| Decision | Trade-off | Mitigation | 
| ----- | ----- | ----- | 
| **Boa (`boa_engine`)** | Larger binary size and slower raw JS throughput than QuickJS/V8. | Pure-Rust static cross-compilation is painless; inline codegen snippets are tiny and I/O-bound, not compute-bound. | 
| **No `node_modules` / npm** | Users cannot `import` arbitrary npm packages inside `[[[jog` blocks. | Intentional for v1: keeps `jog` zero-dependency and reproducible. Provide built-in helpers (`readJson`, etc.) for common needs. | 
| **Sandboxing** | Reading arbitrary files via `jog.readFile` could be risky on untrusted repos. | Default to restricting `readFile` to the current working directory (with an opt-in flag to relax if needed), and omit shell execution. | 

## 7. Suggested MVP Roadmap

1. **Phase 1 — Core Loop:** Implement `parser.rs`, `whitespace.rs`, `BoaEngine`, and `jog.out` / `jog.outl`. Support reading from a file or `stdin` and writing to `stdout`.

2. **Phase 2 — `cog` Parity for CI:** Add `-r` (in-place), `--check` (drift detection), `-c` (checksums), `-D` (CLI globals), `-p` (prologue), and `--markers` (custom delimiters).

3. **Phase 3 — Data-Driven Helpers & Distribution:** Add `jog.readFile` / `jog.readJson`, wire up `ignore` for recursive directory scanning, and set up automated single-binary releases via GitHub Actions (`cargo-dist` / Homebrew / `cargo-binstall`).