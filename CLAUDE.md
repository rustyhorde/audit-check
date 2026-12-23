# CLAUDE.md

This file provides guidance to Claude Code (claude.ai/code) when working with code in this repository.

## Use rake targets, not bare cargo

Build, lint, test, document and measure coverage through `cargo rake <target>` (targets are in `Rakefile.toml`; `cargo rake list` shows them), not bare `cargo` commands:

| Instead of | Run |
|---|---|
| `cargo build` | `cargo rake build` |
| `cargo clippy` | `cargo rake clippy` |
| `cargo test` / `cargo nextest run` | `cargo rake test` |
| `cargo doc` | `cargo rake docs` |
| `cargo llvm-cov` | `cargo rake coverage` |
| all of the above | `cargo rake` (the `most` target) |

Rake runs each step over the project's cargo-matrix feature combinations, installs the tools it needs, and reports every run's timing to rakemond. A bare `cargo` command does none of that, so the build time is lost. Use bare `cargo` only for what no target covers, such as running one test by name, `cargo run`, `cargo add` or `cargo update`, and still finish with `cargo rake` before calling a change done.

## House rules: Rust

These rules are the same in every rust-lang project; change them everywhere or not at all. They apply to all new and changed code, even where this project's lints don't enforce them yet. Older code may still break them: fix what you touch, but don't start a wider cleanup unless asked.

- **No panics; handle every error, in tests too.** No `unwrap`, `expect`, `panic!`, `unreachable!`, `todo!`, `unimplemented!`, panicking indexing (`x[i]`) or overflow-prone arithmetic. Return `Result` and use `?`, `ok_or_else`, `.get()` and `checked_*`/`saturating_*`. Fuzz targets are exempt, since a panic is their bug signal.
- **Tests return `Result`** and use `?`, with `anyhow::bail!` or `Err(...)` for a wrong variant. `assert!` and `assert_eq!` are fine.
- **Errors:** `thiserror` for typed error enums, `anyhow` with `Context` at application boundaries.
- **Keep every `#[allow]` narrow:** on the smallest item that needs it, with a `reason = "..."`.
- **No glob imports**, including in tests and `pub use`. Name each import.
- **Imports use absolute paths:** `crate::...`, `std::...` or an external crate, never `super::`, `self::` or a bare local module. This includes test modules and re-exports.
- **Prefer leaf names:** import an item and use its short name. Write a fully qualified path only when names collide.
- **Gate imports with their code:** an import used only by `cfg`-gated code gets the same `cfg`.
- **Pin dependencies to an exact `major.minor.patch`**, with no `^`, `~`, `*` or ranges. Add new ones at their latest published version. In a workspace, declare shared dependencies in the root `[workspace.dependencies]` and use `{ workspace = true }` in members.
- **License header:** every source file starts with the MIT/Apache-2.0 dual-license comment (`// Copyright (c) <year> <project> developers`, then the license text).
- **Doc comments on every public item**, explaining why and not just what, with an `# Errors` section on functions that return `Result`.
- **Accessors use `getset`; new builders use `bon`.**
- **Lint headers:** the nightly-gated `#![cfg_attr(nightly, deny(...))]` block goes in every crate root and stays in sync across crates. It does nothing on stable, so check with nightly clippy.
- **Custom cfgs** (such as `nightly` and `coverage_nightly`) are registered with `cargo:rustc-check-cfg` in `build.rs`.
- **Every crate has an `unstable` feature**, even if nothing uses it yet; binaries forward it to their libraries. Don't remove it as unused.

**`unsafe` in this project (as of 2026-12-22):** used only in tests, to set environment variables (`src/config.rs`).

## House rules: git (GitHub-hosted)

This project is still hosted on GitHub (the `gh` remote), so it doesn't follow the other projects' rule of pushing `master` straight to every remote.

- **`gh/master` is the source of truth.** It is protected and only takes squash-merged PRs, so never push to it directly. Work on a branch pushed to `gh` and open a PR.
- **After a PR merges,** fast-forward local `master` to `gh/master` and push it to `origin`, `gh2` and `gh3`. Delete the merged branch rather than rebasing it: a squash merge makes it look diverged.
- **Verify first:** run `cargo rake` before opening or updating a PR.
- **Sign commits:** never turn off `commit.gpgsign`.

## What this is

`audit-check` is a GitHub Action that runs `cargo audit` inside a Docker container and optionally creates a GitHub issue when RustSec advisories are found. The binary is built for `x86_64-unknown-linux-musl`, copied into `binary/audit-check`, and bundled with a pre-built `cargo-audit` binary into an Alpine-based Docker image.

## Commands

```sh
# Build
cargo build

# Run tests
cargo test

# Run a single test
cargo test <test_name>

# Lint (nightly required for full lint set)
cargo clippy

# Check with nightly (activates the full deny list in main.rs)
cargo +nightly check

# Run the on-demand macOS CI pipeline against a branch
gh workflow run macos.yml --ref <branch>
```

The build script (`build.rs`) uses `rustversion` to set a `nightly` cfg flag; the massive `deny(...)` lint list in `main.rs` only activates on nightly. It includes the clippy restriction lints behind the no-panic rule.

## Architecture

### Execution flow

`main` → `runtime::run()`:
1. Reads config from environment variables (`INPUT_TOKEN`, `INPUT_DENY`, `INPUT_LEVEL`, `INPUT_CREATE_ISSUE`, `GITHUB_REPOSITORY`).
2. Checks rustc meets MSRV (1.88.0) via `check::rustc`.
3. Verifies `cargo audit` is installed via `check::installed`.
4. Spawns `cargo audit -D{deny}` as a subprocess (`audit::audit`), fanning stdout/stderr/exit-code out over three `std::sync::mpsc` channels to three reader threads.
5. If exit code is non-zero and `create_issue` is true, builds a Tokio runtime, calls `create_issue` async fn which POSTs to the GitHub Issues API.

### Key modules

| Module | Role |
|---|---|
| `config` | Reads all inputs from env vars; the only required var is `INPUT_TOKEN` |
| `audit` | Spawns `cargo audit` subprocess, streams stdout/stderr line-by-line |
| `runtime` | Orchestrates threads, parses RustSec output, calls GitHub API |
| `check::rustc` | MSRV gate |
| `check::installed` | Verifies `cargo audit --version` exits 0 |
| `log` | Initializes `tracing-subscriber` with ISO 8601 timestamps |
| `error` | `AuditCheckError` via `thiserror` |

### RustSec parsing

`runtime::parse` splits `cargo audit` stdout on double-newlines, then uses `parse_field` to pull each `Label:   value` line into a structured `Rustsec` value. Results are collected into a `BTreeMap<String, (String, Rustsec)>` keyed by advisory ID.

### Docker / deployment

The action runs via Docker (see `action.yml`). Pre-built musl binaries are committed to `binary/`. `Dockerfile` copies `binary/cargo-audit` and `binary/audit-check` into the Alpine image — no Rust toolchain is installed in the image itself.

### CI

`.github/workflows/` calls the shared `rustyhorde/workflows` reusable workflows, pinned by SHA:

- `cargo-matrix.yml` runs rustfmt, then nightly clippy, tests (1.88.0, stable, beta, nightly) and coverage on Linux and Windows (gnu + msvc).
- `macos.yml` runs the same clippy + test + coverage chain on `macos-latest`, but only on demand (`workflow_dispatch`, e.g. `gh workflow run macos.yml --ref <branch>`). GitHub-hosted macOS runners are capacity constrained, so macOS is not part of PR CI or the required checks on `master`; macOS builds are verified locally.
- `release.yml` runs when a `vX.Y.Z` tag is pushed. It builds the Linux and Windows binaries (no macOS, for the same reason), creates the GitHub release, publishes the Docker image and moves the major version tag. crates.io is published by hand.

### Git submodule

`rustsec/` is a submodule pointing to `https://github.com/rustsec/rustsec.git`. It is reference material, not compiled as part of this crate.

## Updating binaries

When bumping `cargo-audit` or rebuilding the action binary, replace the files under `binary/` with new musl-linked builds, then update the Docker image tag in `action.yml` if applicable.
