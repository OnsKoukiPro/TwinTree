<picture><source media="(prefers-color-scheme: dark)" srcset=".github/assets/banner-dark.svg?v=r6"><img src=".github/assets/banner-light.svg?v=r6" alt="TwinTree: Rust filesystem synchronization prototype. Journaled single-file execution on Unix." width="100%"></picture>

**Rust sync engine prototype.** Tracks filesystem changes, plans operations, and recovers interrupted single-file transfers.

<p align="center"><a href="#architecture">Architecture</a> &nbsp; / &nbsp; <a href="#usage">Usage</a> &nbsp; / &nbsp; <a href="docs/implementation.md">Technical reference</a></p>

<picture><source media="(prefers-color-scheme: dark)" srcset=".github/assets/scope-dark.svg?v=r6"><img src=".github/assets/scope-light.svg?v=r6" alt="Windows and Unix: tracking, reconciliation, saved plans. Unix: one new file per plan, nested folders, recovery and cleanup. Pending: multiple files, overwrites, deletions, Windows execution and network backends." width="100%"></picture>

## Architecture

<picture><source media="(prefers-color-scheme: dark)" srcset=".github/assets/overview-dark.svg?v=r6"><img src=".github/assets/overview-light.svg?v=r6" alt="Both roots are local directories. Scanner records both observations atomically in SQLite. Reconciler compares local, baseline and remote state. Planner orders parent creation before file upload. Explicit Unix execution stages, verifies and publishes one new file. Journal states: intent, staged, published, done. Repeat execution to recover; clean up staging explicitly." width="100%"></picture>

## Usage

Requires Rust with edition 2024 support and a C compiler. SQLite is bundled.
Run from the repository root with two new directories:

```sh
mkdir device cloud
cargo run --locked -- init --local ./device --remote-dir ./cloud
```

Create `device/hello.txt` in your editor, then inspect the proposed transfer:

```sh
cargo run --locked -- scan
cargo run --locked -- status
cargo run --locked -- plan
```

**Unix: execute one new file.** Replace `1` with the ID printed by `save-plan`:

```sh
cargo run --locked -- save-plan
cargo run --locked -- validate-plan 1
cargo run --locked -- execute-new-file 1
cargo run --locked -- cleanup-execution 1
```

The file now exists in both roots. Create the source in `cloud/` to test a download.
Repeat `execute-new-file ID` after interruption; recovery continues only when identity checks pass.
`status` reads recorded observations: run `scan` again after edits or execution.

> **Experimental.** Both roots are local; `cloud/` simulates a remote service. Execution accepts one new file and its parent directories on Unix. Scans are not atomic snapshots. Replaced or unclaimed artifacts stop recovery for inspection.

## Development

```sh
cargo fmt --check
cargo clippy --all-targets --locked -- -D warnings
cargo test --locked
```

[Commands and internals](docs/implementation.md) &nbsp; / &nbsp; [Durability](docs/durability.md) &nbsp; / &nbsp; [Invariants](docs/invariants.md) &nbsp; / &nbsp; [CI](.github/workflows/ci.yml)
