<picture><source media="(prefers-color-scheme: dark)" srcset=".github/assets/banner-dark.svg?v=r2"><img src=".github/assets/banner-light.svg?v=r2" alt="TwinTree: two trees, one next move. Rust filesystem tracking and reconciliation planning." width="100%"></picture>

<picture><source media="(prefers-color-scheme: dark)" srcset=".github/assets/stats-dark.svg?v=r2"><img src=".github/assets/stats-light.svg?v=r2" alt="Two local roots; one atomic scan transaction; three states to reconcile; an explicit, narrow file executor." width="100%"></picture>

Two folders change independently. Which version belongs where—and what should happen first?

TwinTree is a **Rust filesystem tracker, reconciliation planner, and experimental file executor**. It combines content hashing, persistent observations, three-way conflict rules, and an operation dependency graph: the decision-making layer of a sync engine.

**Experimental prototype.** Both roots are local directories; one stands in for a remote replica. Tracking and planning remain read-only. On Unix, `execute-new-file ID` explicitly copies one new file in either direction, without replacing an existing destination. The diagrams show the original tracking and planning pipeline; the executor scope is described below.

<picture><source media="(prefers-color-scheme: dark)" srcset=".github/assets/pipeline-dark.svg?v=r2"><img src=".github/assets/pipeline-light.svg?v=r2" alt="Scan and hash both roots, commit observations to SQLite, reconcile with the baseline, preview an operation dependency graph." width="100%"></picture>

Scan through directory handles, hash file contents with **BLAKE3**, and stream both observations into one **SQLite transaction**. A failed scan publishes neither side. Complete observations survive restarts; `status` reports the difference between the latest two scans.

`plan` compares each path with an independent baseline, then orders proposed operations by dependency. Parent creation precedes child publication; child removal precedes parent removal. `--json` includes dependencies and expected file states for inspection.

`save-plan` persists that graph and its complete input snapshots in one SQLite transaction. Plan IDs and operation IDs survive restarts. `show-plan ID` reloads the saved preview; `validate-plan ID` checks the baseline and rescans both roots against saved inputs and registered root identities. Later scan cleanup does not remove saved inputs.

<picture><source media="(prefers-color-scheme: dark)" srcset=".github/assets/reconcile-dark.svg?v=r2"><img src=".github/assets/reconcile-light.svg?v=r2" alt="Three-way rule examples: local-only edits upload, remote-only edits download, concurrent edits conflict. The executor can advance the baseline for one verified new file." width="100%"></picture>

An observation says what was seen. A baseline says what both sides previously agreed on. Keeping those concepts separate makes concurrent edits and delete-versus-edit changes explicit conflicts, rather than silently choosing a winner.

**The baseline starts empty.** Planning does not change it. The narrow executor records agreement for its single file only after publication and content verification. It commits baseline advancement and journal completion in one SQLite transaction. Run `scan` afterward to refresh observations before planning again.

<picture><source media="(prefers-color-scheme: dark)" srcset=".github/assets/safety-dark.svg?v=r2"><img src=".github/assets/safety-light.svg?v=r2" alt="Validate identities, stage observations, publish both together. Scan errors roll back both observations." width="100%"></picture>

Persisted root identities, a database process lock, overlap checks, and handle-relative traversal protect the recorded state. Traversal rejects encountered links and special files; before/after file checks detect visible identity or metadata changes during hashing.

This is **not an atomic filesystem snapshot**. Platform and mutation-detection limits are documented below. The first executor supports journaled staging, no-replace publication, restart recovery, and baseline advancement for one new file. Windows execution is disabled before any journal or filesystem writes.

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
| `execute-new-file ID` | Execute or resume one new file in either direction on Unix |
| `show-execution ID` | Inspect durable state: `intent`, `staged`, `published`, or `done` |
| `cleanup-execution ID` | Remove a completed execution's staging link, or resume interrupted cleanup on Unix |
| `show-cleanup ID` | Inspect cleanup state: `intent`, `ready`, `deleting`, or `done` |

The default database is `.twintree/state.sqlite`. Place `--database PATH` before the subcommand to choose another location outside both roots:

```sh
cargo run --locked -- --database ./metadata/state.sqlite init --local ./device --remote-dir ./cloud
cargo run --locked -- --database ./metadata/state.sqlite scan
```

Native paths preserve Unix bytes or Windows UTF-16, including filenames that are not valid UTF-8. Keep a database on the operating system that created it. Database format 7 adds journaled parent-directory identities to the execution and cleanup journals. Migrations preserve recorded execution directions; executions older than format 6 default to a remote destination. Opening a version 2, 3, 4, 5, or 6 database automatically applies the required transactional migrations, preserving observations, saved plans, and executions. Version 1 databases need a fresh initialization.

Saving uses recorded observations, so a saved plan can already be stale. Validation checks live contents without publishing a scan or advancing the baseline. It is a point-in-time check, not an atomic snapshot or permission to skip future execution checks. Operation identity is the pair `(plan_id, node_id)`. The JSON `executable: false` field still denotes a preview, not general executor support. Only the explicit `execute-new-file` command accepts the narrow operation sequence described below. Saved plans are retained indefinitely; storage grows with saved graphs and input snapshots.

</details>

<details>
<summary><b>Execute one new file on Unix</b></summary>

Start with empty registered roots. Add exactly one regular file inside either root, optionally under nested directories. A local-only file uploads; a remote-only file downloads. The same command selects the direction from the saved plan. Then run:

```sh
cargo run --locked -- scan
cargo run --locked -- save-plan
cargo run --locked -- show-plan 1
cargo run --locked -- execute-new-file 1
cargo run --locked -- show-execution 1
cargo run --locked -- scan
```

Use the actual saved plan ID. Repeat `execute-new-file ID` after an interrupted run; recovery uses the same journal entry and staging identity. A completed execution returns successfully without repeating publication. Only one unfinished execution is allowed per database.

The journal records intent before staging. A private staging file is created on the destination filesystem, copied through a 64 KiB buffer, hashed, and flushed. Publication creates a hard link that fails if the destination exists. The executor flushes the directory before recording publication. Recovery recognizes an already-published file only when its inode identity matches the staging file. Source changes, replaced roots, unexpected destinations, changed artifacts, or content mismatches stop execution without advancing the baseline.

This command accepts one new file plus its ancestor directory operations. Missing parents are created in dependency order. Parent handles use no-follow traversal; journaled destination identities reject replacements across restarts. Parent baselines and file completion commit together. Overwrites, deletions, conflicts, unrelated paths, and multi-file plans are rejected before journaling. A crash after directory creation but before its identity is recorded leaves an unclaimed directory: recovery stops and preserves it for inspection. Directory creation uses the process umask. Other processes must not replace newly created directories during the mkdir-to-identity interval. Unix filesystems must support hard links and directory `fsync`; copied files use mode `0600`. Native Windows execution remains future work.

Staging links named `.twintree-stage-PLAN-NODE` remain in the destination root as recovery artifacts until explicit cleanup. Store scans and saved-plan validation exclude only journal-owned artifact identities. The standalone collecting `scan()` API includes these artifacts. Replaced artifacts fail scans rather than hiding unrelated content. Retained links can keep file data allocated after the destination name is removed.

After execution reaches `done`, remove its staging link explicitly:

```sh
cargo run --locked -- cleanup-execution 1
cargo run --locked -- show-cleanup 1
```

Cleanup creates `.twintree-cleanup-PLAN` in the journaled destination root, owned by the current user with mode `0700`. It records the directory identity, moves the staging link into that directory, verifies the moved inode, and flushes both directories. It journals `deleting` before unlinking, flushes again, then records cleanup completion. Repeat the command after interruption. Execution completion and cleanup completion remain separate; cleanup does not modify the baseline or require the published destination to remain present.

The empty private directory remains journaled after cleanup. Removing it would introduce another pathname replacement race. Store scans exclude the verified directory and its owned staging link during recovery; unexpected entries, replaced directories, and reappearing staging names fail scans. Do not edit reserved artifacts. Cleanup relies on private-directory isolation: other processes running as the same user, privileged processes, or writers bypassing filesystem permissions must not modify these directories. Identity checks detect observed replacements; they do not provide an atomic conditional unlink against such writers.

A crash after creating a cleanup directory but before recording its identity leaves an unclaimed directory. Recovery preserves it and stops for inspection. Unexpected files are preserved, including a staging-name replacement captured by the move. Missing artifacts before the durable `deleting` state require inspection. An already-unlinked staging link in `deleting` can safely finish recovery.

A crash between filesystem creation and recording the staging identity leaves an unclaimed artifact. Recovery stops and preserves it for inspection. Missing or replaced artifacts also require inspection. Automatic recovery is tested at named fault boundaries; arbitrary power-loss behavior depends on filesystem and storage durability. Concurrent external edits can still occur between checks: this is not an atomic snapshot of either root.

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
| [src/executor.rs](src/executor.rs) | Narrow file executor, durable journal, identity checks, and restart recovery |
| [src/cleanup.rs](src/cleanup.rs) | Private staging quarantine, durable cleanup journal, and restart recovery |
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

Tests cover restart persistence, transaction rollback, root replacement, deterministic file and directory mutations, locking, conflict rules, and graph ordering. Saved-plan tests cover migration, stale inputs, native paths, failed save boundaries, and process exit before commit. Executor tests cover both upload and download directions, nested paths with existing and missing parents, parent replacement and symlink races, unclaimed directories, and format-6 recovery. They interrupt partial copies, publication, and baseline transactions, then reopen the database and resume. Separate child processes terminate without running destructors at each named execution boundary. Mutation tests cover changed sources, destination races, replaced roots, and staging collisions. Fault hooks inject errors without timing sleeps. Unix tests include symlinks, FIFOs, native filenames, and inaccessible directories. Windows access-denial tests use temporary ACLs.

Cleanup tests cover both destination roots and interrupt quarantine, unlink, directory flushes, and journal completion using both injected errors and abrupt child-process exits. They cover repeated recovery, unclaimed directories, foreign replacements, changed permissions, unexpected children, format-4 migration, format-5 migration with an interrupted cleanup, and reclaiming the last staging link after destination deletion.

The [CI workflow](.github/workflows/ci.yml) runs formatting, Clippy, and tests on Ubuntu and Windows. Native Windows verification of this executor and cleanup milestone remains pending. Windows tests check that execution and cleanup are rejected before writes; execution and cleanup recovery tests run on Unix. Check the [latest runs](https://github.com/OnsKoukiPro/TwinTree/actions) for current results.

</details>

<details>
<summary><b>Limits and next steps</b></summary>

Filesystem traversal is not an atomic snapshot. A completed child can change before the whole scan finishes. Root parent paths must be trusted. Mount changes, inode reuse, restored timestamps, and filesystem behavior limit mutation detection. Unsupported Windows file-ID queries fail the scan. Deep trees can exhaust handles; such failures publish neither observation.

Next steps include Windows directory durability and broader graph execution. Cleanup currently retains an empty private directory per execution. Overwrites and deletions need recovery guarantees before implementation. HTTP remote services, filesystem watchers, conflict resolution commands, and million-file performance validation remain future work.

</details>
