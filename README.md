<picture><source media="(prefers-color-scheme: dark)" srcset=".github/assets/banner-dark.svg?v=r7"><img src=".github/assets/banner-light.svg?v=r7" alt="TwinTree: Rust filesystem synchronization prototype. Journaled single-file execution on Unix." width="100%"></picture>

<picture><source media="(prefers-color-scheme: dark)" srcset=".github/assets/scope-dark.svg?v=r7"><img src=".github/assets/scope-light.svg?v=r7" alt="Windows and Unix: tracking, reconciliation, saved plans. Unix: one new file per plan, nested folders, recovery and cleanup. Pending: multiple files, overwrites, deletions, Windows execution and network backends." width="100%"></picture>

<a id="architecture"></a>

<picture><source media="(prefers-color-scheme: dark)" srcset=".github/assets/overview-dark.svg?v=r7"><img src=".github/assets/overview-light.svg?v=r7" alt="Both roots are local directories. Scanner records both observations atomically in SQLite. Reconciler compares local, baseline and remote state. Planner orders parent creation before file upload. Explicit Unix execution stages, verifies and publishes one new file. Journal states: intent, staged, published, done. Repeat execution to recover; clean up staging explicitly." width="100%"></picture>

<p align="center"><a href="#architecture">Architecture</a> &nbsp; / &nbsp; <a href="#usage">Usage</a> &nbsp; / &nbsp; <a href="docs/implementation.md">Technical reference</a></p>

## Usage

**Requirements:** Rust with edition 2024 support and a C compiler. SQLite is bundled.

**1. Initialize** — run from the repository root with two empty directories:

```sh
mkdir device cloud
cargo run --locked -- init --local ./device --remote-dir ./cloud
```

**2. Preview** — create `device/hello.txt` in your editor, then run:

```sh
cargo run --locked -- scan
cargo run --locked -- status
cargo run --locked -- plan
```

These commands record changes and preview operations. They do not copy files.

**3. Transfer (Unix only)** — save the plan, then use its printed ID in place of `1`:

```sh
cargo run --locked -- save-plan
cargo run --locked -- show-plan 1
cargo run --locked -- validate-plan 1
cargo run --locked -- execute-new-file 1
cargo run --locked -- cleanup-execution 1
cargo run --locked -- scan
cargo run --locked -- status
```

**Result:** `cloud/hello.txt` matches `device/hello.txt`. The refreshed status reports the destination file as added.
For a download demo, start with a fresh setup and create `cloud/hello.txt` instead in step 2.

<details>
<summary>Interrupted execution or stale status?</summary>

Repeat `execute-new-file ID` after interruption; recovery continues only when identity checks pass.
Repeat `cleanup-execution ID` if cleanup was interrupted.
`status` reads the last completed scan. Run `scan` after changing files or executing a plan.

</details>

> **Experimental.** Both roots are local; `cloud/` simulates a remote service. Execution accepts one new file and its parent directories on Unix. Scans are not atomic snapshots. Replaced or unclaimed artifacts stop recovery for inspection.

## Development

```sh
cargo fmt --check
cargo clippy --all-targets --locked -- -D warnings
cargo test --locked
```

[Commands and internals](docs/implementation.md) &nbsp; / &nbsp; [Durability](docs/durability.md) &nbsp; / &nbsp; [Invariants](docs/invariants.md) &nbsp; / &nbsp; [CI](.github/workflows/ci.yml)
