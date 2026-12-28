<picture><source media="(prefers-color-scheme: dark)" srcset=".github/assets/banner-dark.svg?v=r2"><img src=".github/assets/banner-light.svg?v=r2" alt="TwinTree: two trees, one next move. Rust filesystem tracking and reconciliation planning." width="100%"></picture>

<picture><source media="(prefers-color-scheme: dark)" srcset=".github/assets/stats-dark.svg?v=r2"><img src=".github/assets/stats-light.svg?v=r2" alt="Two local roots; one atomic scan transaction; three states to reconcile; zero user-file writes." width="100%"></picture>

Two folders change independently. Which version belongs where—and what should happen first?

TwinTree is a **Rust filesystem tracker and reconciliation planner**. It combines content hashing, persistent observations, three-way conflict rules, and an operation dependency graph: the decision-making layer of a sync engine.

**Read-only prototype.** Both roots are local directories; one stands in for a remote replica. TwinTree updates its own SQLite metadata, but never copies, overwrites, or deletes user files.

<picture><source media="(prefers-color-scheme: dark)" srcset=".github/assets/pipeline-dark.svg?v=r2"><img src=".github/assets/pipeline-light.svg?v=r2" alt="Scan and hash both roots, commit observations to SQLite, reconcile with the baseline, preview an operation dependency graph." width="100%"></picture>

Scan through directory handles, hash file contents with **BLAKE3**, and stream both observations into one **SQLite transaction**. A failed scan publishes neither side. Complete observations survive restarts; `status` reports the difference between the latest two scans.

`plan` compares each path with an independent baseline, then orders proposed operations by dependency. Parent creation precedes child publication; child removal precedes parent removal. `--json` includes dependencies and expected file states for inspection.

`save-plan` persists that graph and its complete input snapshots in one SQLite transaction. Plan IDs and operation IDs survive restarts. `show-plan ID` reloads the saved preview; `validate-plan ID` checks the baseline and rescans both roots against saved inputs and registered root identities. Later scan cleanup does not remove saved inputs.

<picture><source media="(prefers-color-scheme: dark)" srcset=".github/assets/reconcile-dark.svg?v=r2"><img src=".github/assets/reconcile-light.svg?v=r2" alt="Three-way rule examples: local-only edits upload, remote-only edits download, concurrent edits conflict. Current CLI baseline remains empty." width="100%"></picture>

An observation says what was seen. A baseline says what both sides previously agreed on. Keeping those concepts separate makes concurrent edits and delete-versus-edit changes explicit conflicts, rather than silently choosing a winner.

**The CLI baseline currently starts empty and stays empty.** These rules are implemented and tested, but repeated CLI plans still describe initial reconciliation. Proposed `CommitBaseline` nodes are previews, not database updates.

<picture><source media="(prefers-color-scheme: dark)" srcset=".github/assets/safety-dark.svg?v=r2"><img src=".github/assets/safety-light.svg?v=r2" alt="Validate identities, stage observations, publish both together. Scan errors roll back both observations." width="100%"></picture>

Persisted root identities, a database process lock, overlap checks, and handle-relative traversal protect the recorded state. Traversal rejects encountered links and special files; before/after file checks detect visible identity or metadata changes during hashing.

This is **not an atomic filesystem snapshot**. Platform and mutation-detection limits are documented below, alongside the current Windows test failures. A verified executor, durable journal, crash recovery, and baseline advancement are the next stage.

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
cargo run --locked -- save-plan
cargo run --locked -- show-plan 1
cargo run --locked -- validate-plan 1
```

Add or edit files in either directory, then run `scan` again. The first scan reports existing entries as additions. `status` compares the latest two complete observations; it does not inspect live files. Failed scans must be retried in full.

| Command | Behavior |
|---|---|
| `init` | Register two existing roots and capture their identities |
| `scan` | Publish both observations and report recorded changes |
| `status` | Report changes from the last completed scan |
| `plan` | Preview the operation graph; `--json` emits structured output |
| `save-plan` | Save a non-executable plan from the last complete scan |
| `show-plan ID` | Reload saved operations, dependencies, and expected states as JSON |
| `validate-plan ID` | Reject changed baseline, changed roots, or changed filesystem contents |

The default database is `.twintree/state.sqlite`. Place `--database PATH` before the subcommand to choose another location outside both roots:

```sh
cargo run --locked -- --database ./metadata/state.sqlite init --local ./device --remote-dir ./cloud
cargo run --locked -- --database ./metadata/state.sqlite scan
```

Native paths preserve Unix bytes or Windows UTF-16, including filenames that are not valid UTF-8. Keep a database on the operating system that created it. Database format 3 adds saved plans and automatically migrates version 2 databases in a transaction. Version 1 databases need a fresh initialization.

Saving uses recorded observations, so a saved plan can already be stale. Validation checks live contents without publishing a scan or advancing the baseline. It is a point-in-time check, not an atomic snapshot or permission to skip future execution checks. Operation identity is the pair `(plan_id, node_id)`. Saved plans remain non-executable and are retained indefinitely; storage grows with saved graphs and input snapshots.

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
| [src/saved_plan.rs](src/saved_plan.rs) | Durable plan storage, schema migration, and stale-input validation |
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

Scan ingestion and CLI change reports stream through SQLite. Traversal retains handles in proportion to directory depth, uses a 64 KiB hash buffer, and configures an 8 MiB SQLite cache target. This is not a total process memory limit. Planning, saved-plan validation, and the collecting library APIs still use memory proportional to entry count.

Tests cover restart persistence, transaction rollback, root replacement, deterministic file and directory mutations, locking, conflict rules, and graph ordering. Saved-plan tests cover migration, stale inputs, native paths, failed save boundaries, and process exit before commit. Fault hooks inject scan errors without timing sleeps. Unix tests include symlinks, FIFOs, native filenames, and inaccessible directories. Windows access-denial tests use temporary ACLs.

The [CI workflow](.github/workflows/ci.yml) runs formatting, Clippy, and tests on Ubuntu and Windows. The Windows hardening suite currently has failures around directory mutation detection and the ACL test setup; cross-platform validation is not complete. Check the [latest runs](https://github.com/OnsKoukiPro/TwinTree/actions) for current results.

</details>

<details>
<summary><b>Limits and next steps</b></summary>

Filesystem traversal is not an atomic snapshot. A completed child can change before the whole scan finishes. Root parent paths must be trusted. Mount changes, inode reuse, restored timestamps, and filesystem behavior limit mutation detection. Unsupported Windows file-ID queries fail the scan. Deep trees can exhaust handles; such failures publish neither observation.

The next stage needs a verified executor, a durable operation journal, crash recovery, and baseline advancement. HTTP remote services, filesystem watchers, conflict resolution commands, and million-file performance validation remain future work.

</details>
