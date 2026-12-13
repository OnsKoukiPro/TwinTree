<picture><source media="(prefers-color-scheme: dark)" srcset=".github/assets/banner-dark.svg"><img src=".github/assets/banner-light.svg" alt="TwinTree: read-only filesystem tracking and reconciliation planning in Rust" width="100%"></picture>

<picture><source media="(prefers-color-scheme: dark)" srcset=".github/assets/stats-dark.svg"><img src=".github/assets/stats-light.svg" alt="Two local directory roots, one atomic scan transaction, four CLI commands" width="100%"></picture>

TwinTree explores the part of a sync engine where distributed state meets the filesystem. Two directory trees change independently. The engine records what changed, detects conflicts, and plans the operations needed to bring them into agreement.

**Current stage: read-only tracking and planning.** Both roots are local directories; one simulates the remote side. TwinTree does not copy, overwrite, or delete user files.

<picture><source media="(prefers-color-scheme: dark)" srcset=".github/assets/pipeline-dark.svg"><img src=".github/assets/pipeline-light.svg" alt="01 / Pipeline: scan, record, reconcile, and preview a dependency-ordered operation graph" width="100%"></picture>

Scan both roots, hash file contents with BLAKE3, and stream observations into SQLite. Compare complete scans across restarts, reconcile each path against an independent baseline, then build a dependency graph. Directory creation precedes child publication; child removal precedes parent removal. Concurrent edits and delete-versus-edit changes become conflicts.

The baseline starts empty and no command advances it yet. Repeated scans update observations, but `plan` still describes initial reconciliation. Proposed `CommitBaseline` operations do not update the database.

<picture><source media="(prefers-color-scheme: dark)" srcset=".github/assets/safety-dark.svg"><img src=".github/assets/safety-light.svg" alt="02 / Correctness: validate identities and visible mutations; publish both observations or neither" width="100%"></picture>

Traversal opens descendants relative to directory handles and rejects encountered symbolic links, Windows reparse points, and special files. File checks compare identity and metadata before and after hashing. Root identities persist across restarts: Unix device/inode pairs or Windows volume and 128-bit file IDs. Replacement roots fail the scan.

Both observations commit in one SQLite transaction. Any scan error rolls back the transaction, preserving the previous complete observations. A process lock prevents concurrent TwinTree access to the same database. Overlapping roots and metadata inside either root are rejected.

<details>
<summary><b>Run it locally</b></summary>

Install a Rust toolchain supporting edition 2024 and a C compiler. `rusqlite` builds bundled SQLite from source. Run these commands from the repository root:

```sh
mkdir device cloud
cargo run --locked -- init --local ./device --remote-dir ./cloud
cargo run --locked -- scan
cargo run --locked -- status
cargo run --locked -- plan
cargo run --locked -- plan --json
```

Add or edit files in either directory, then run `scan` again. The first scan reports existing entries as additions. `status` compares the latest two complete observations; it does not inspect live files. Failed scans must be retried in full.

| Command | Behavior |
|---|---|
| `init` | Register two existing roots and capture their identities |
| `scan` | Publish both observations and report recorded changes |
| `status` | Report changes from the last completed scan |
| `plan` | Preview the operation graph; `--json` emits structured output |

The default database is `.twintree/state.sqlite`. Place `--database PATH` before the subcommand to choose another location outside both roots:

```sh
cargo run --locked -- --database ./metadata/state.sqlite init --local ./device --remote-dir ./cloud
cargo run --locked -- --database ./metadata/state.sqlite scan
```

Native paths preserve Unix bytes or Windows UTF-16, including filenames that are not valid UTF-8. Keep a database on the operating system that created it. Database format 2 requires recorded root identities; version 1 databases need a fresh initialization.

</details>

<details>
<summary><b>Source map</b></summary>

| File | Role |
|---|---|
| [src/main.rs](src/main.rs) | CLI commands and streamed change output |
| [src/lib.rs](src/lib.rs) | SQLite state, transactions, locking, and change queries |
| [src/scanner.rs](src/scanner.rs) | Handle-relative traversal, identity checks, and content hashing |
| [src/reconcile.rs](src/reconcile.rs) | Three-way reconciliation and conflict detection |
| [src/planner.rs](src/planner.rs) | Operation dependencies and cycle detection |
| [tests/](tests/) | CLI, persistence, tracking, and filesystem failure tests |
| [examples/scan_stress.rs](examples/scan_stress.rs) | Large-tree scan fixture and timing harness |

</details>

<details>
<summary><b>Validation and large-tree scanning</b></summary>

```sh
cargo fmt --check
cargo clippy --all-targets --locked -- -D warnings
cargo test --locked
cargo run --locked --example scan_stress -- 10000
cargo run --locked --example scan_stress -- 100000
```

The stress example creates temporary empty files, verifies initial and repeated scan counts, and removes its fixture afterward. Use a release build for performance comparisons. On Linux, run the built executable under `/usr/bin/time -v` to measure peak RSS.

Scan ingestion and CLI change reports stream through SQLite. Traversal retains handles in proportion to directory depth, uses a 64 KiB hash buffer, and configures an 8 MiB SQLite cache target. This is not a total process memory limit. Planning and the collecting library APIs still use memory proportional to entry count.

Tests cover restart persistence, transaction rollback, root replacement, deterministic file and directory mutations, locking, conflict rules, and graph ordering. Fault hooks inject scan errors without timing sleeps. Unix tests include symlinks, FIFOs, native filenames, and inaccessible directories. Windows access-denial tests use temporary ACLs.

The latest local Linux/WSL validation passed 25 tests, formatting, and Clippy. Native Windows execution remains unverified locally. The [CI workflow](.github/workflows/ci.yml) is configured to run formatting, Clippy, and tests on Ubuntu and Windows; this does not establish a successful remote run.

</details>

<details>
<summary><b>Limits and next steps</b></summary>

Filesystem traversal is not an atomic snapshot. A completed child can change before the whole scan finishes. Root parent paths must be trusted. Mount changes, inode reuse, restored timestamps, and filesystem behavior limit mutation detection. Unsupported Windows file-ID queries fail the scan. Deep trees can exhaust handles; such failures publish neither observation.

The next stage needs a verified executor, a durable operation journal, crash recovery, and baseline advancement. HTTP remote services, filesystem watchers, conflict resolution commands, and million-file performance validation remain future work.

</details>
