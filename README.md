<picture><source media="(prefers-color-scheme: dark)" srcset=".github/assets/banner-dark.svg?v=r4"><img src=".github/assets/banner-light.svg?v=r4" alt="TwinTree: Rust filesystem tracking, reconciliation planning, and journaled single-file execution." width="100%"></picture>

**Rust filesystem synchronization prototype with SQLite state and crash recovery.**

TwinTree implements change tracking, three-way reconciliation, dependency planning, and journaled single-file execution.

Both replicas are local directories. The remote backend is a filesystem stand-in; network synchronization is not implemented.

[Usage](#try-it) | [Capabilities](#what-works-today) | [Architecture](#how-it-works) | [Reference](#under-the-hood)

<a id="what-works-today"></a>

<picture><source media="(prefers-color-scheme: dark)" srcset=".github/assets/scope-title-dark.svg?v=r4"><img src=".github/assets/scope-title-light.svg?v=r4" alt="01 / Capabilities: Implementation status." width="100%"></picture>

<picture><source media="(prefers-color-scheme: dark)" srcset=".github/assets/scope-dark.svg?v=r4"><img src=".github/assets/scope-light.svg?v=r4" alt="Track changes and plan on Windows and Unix. Execute one new file, including parent folders, on Unix. Multiple files, overwrites, deletions, Windows execution, and cloud services remain future work." width="100%"></picture>

<details>
<summary><b>Current capabilities in plain text</b></summary>

| Capability | Current scope |
|---|---|
| Track changes | Scan two folders and remember what changed across restarts |
| Plan a sync | Compare both sides, detect conflicts, and order dependent operations |
| Save and check a plan | Keep the plan in SQLite; reject stale inputs |
| Copy a file | One new file per plan, in either direction, on Unix |
| Create its folders | Support nested paths such as `docs/notes/todo.txt` |
| Recover and clean up | Resume journaled work; explicitly remove staging links afterward |
| Still ahead | Multiple-file execution, overwrites, deletions, Windows execution, and real cloud services |

</details>

> **Experimental prototype.** Tracking and planning do not change your files. Copying requires an explicit execution command. Filesystem scans are not atomic snapshots; see the safety limits below.

<a id="try-it"></a>

<picture><source media="(prefers-color-scheme: dark)" srcset=".github/assets/try-title-dark.svg?v=r4"><img src=".github/assets/try-title-light.svg?v=r4" alt="02 / Usage: CLI workflow." width="100%"></picture>


<picture><source media="(prefers-color-scheme: dark)" srcset=".github/assets/cli-flow-dark.svg?v=r4"><img src=".github/assets/cli-flow-light.svg?v=r4" alt="CLI workflow: initialize roots, scan both replicas, save a dependency graph, validate saved inputs, execute one new file on Unix, and explicitly clean up staging." width="100%"></picture>

You need Rust with edition 2024 support and a C compiler. SQLite is bundled and built from source.

### 1. Initialize filesystem roots

Run from the repository root:

```sh
mkdir device cloud
cargo run --locked -- init --local ./device --remote-dir ./cloud
```

`device/` is the local root. `cloud/` is the filesystem remote stand-in.

### 2. Capture changes and preview operations

Create `hello.txt` inside `device`, using your editor. Then run:

```sh
cargo run --locked -- scan
cargo run --locked -- status
cargo run --locked -- plan
```

<details>
<summary><b>Observation and preview command reference</b></summary>

| Command | Recorded result |
|---|---|
| `scan` | What both folders contain now; publishes both observations together |
| `status` | What changed between the latest two completed scans |
| `plan` | What TwinTree proposes doing to reconcile both folders |

</details>

`status` reads recorded scans. Run `scan` again to see fresh edits.

### 3. Validate and execute a saved plan (Unix)

The executor accepts one new file per plan, including missing ancestor directories.

```sh
cargo run --locked -- save-plan
cargo run --locked -- show-plan 1
cargo run --locked -- validate-plan 1
cargo run --locked -- execute-new-file 1
cargo run --locked -- scan
```

Use the ID printed by `save-plan` in place of `1`.

<picture><source media="(prefers-color-scheme: dark)" srcset=".github/assets/first-sync-dark.svg?v=r4"><img src=".github/assets/first-sync-light.svg?v=r4" alt="Before execution: device/hello.txt exists and cloud is empty. After execution: both folders contain hello.txt. Put the source in cloud to try a download." width="100%"></picture>

For downloads, create the source in `cloud`. The saved plan determines the transfer direction.

**Recovery:** Repeat `execute-new-file ID`. Recovery resumes recorded work when its identity checks pass. Unclaimed or replaced artifacts stop recovery for inspection.

Once execution is done, remove its staging link:

```sh
cargo run --locked -- cleanup-execution 1
```

Windows supports tracking and planning. Execution and cleanup reject Windows requests before writing anything.

<a id="how-it-works"></a>

<picture><source media="(prefers-color-scheme: dark)" srcset=".github/assets/how-title-dark.svg?v=r4"><img src=".github/assets/how-title-light.svg?v=r4" alt="03 / Architecture: State and operation flow." width="100%"></picture>

<picture><source media="(prefers-color-scheme: dark)" srcset=".github/assets/architecture-dark.svg?v=r4"><img src=".github/assets/architecture-light.svg?v=r4" alt="Two filesystem roots, scanner and SQLite persistence, reconciler and dependency planner, Unix executor, and explicit journaled cleanup. Both roots are local." width="100%"></picture>

<picture><source media="(prefers-color-scheme: dark)" srcset=".github/assets/pipeline-dark.svg?v=r4"><img src=".github/assets/pipeline-light.svg?v=r4" alt="Scan and hash both roots, commit observations to SQLite, reconcile with the baseline, preview an operation dependency graph." width="100%"></picture>

This diagram shows tracking and planning. Copying is a separate, explicit step.

<details>
<summary><b>Pipeline stages</b></summary>

| Step | Operation |
|---|---|
| Observe | Walk both folders and hash file contents with BLAKE3 |
| Record | Save both observations together, or save neither if a scan fails |
| Compare | Check both sides against their last recorded agreement |
| Plan | Order operations so a parent folder comes before its children |
| Execute | Copy one eligible new file and record the result |

</details>

### Operation dependencies

<picture><source media="(prefers-color-scheme: dark)" srcset=".github/assets/dependencies-dark.svg?v=r5"><img src=".github/assets/dependencies-light.svg?v=r5" alt="Nested upload dependency graph: create docs, create docs/notes, then upload todo.txt. Existing parents are validated. Unix execution supports one new file and its ancestor directories." width="100%"></picture>

### Three-way reconciliation

The reconciler compares local and remote observations against a **baseline** of previously verified agreement.

<picture><source media="(prefers-color-scheme: dark)" srcset=".github/assets/reconcile-dark.svg?v=r4"><img src=".github/assets/reconcile-light.svg?v=r4" alt="Three-way rule examples: local-only edits upload, remote-only edits download, concurrent edits conflict. The executor can advance the baseline for one verified new file." width="100%"></picture>

| Since the last agreement | Planner decision |
|---|---|
| Only the local file changed | Upload |
| Only the remote file changed | Download |
| Both changed differently | Report a conflict |
| One side deleted a file while the other edited it | Report a conflict |

These are **planning decisions**. The executor currently accepts only one new file and its ancestor directories.

The baseline starts empty. Planning never advances it. Successful execution records agreement for the verified file and its parents.

### Execution states and restart recovery

<picture><source media="(prefers-color-scheme: dark)" srcset=".github/assets/recovery-dark.svg?v=r4"><img src=".github/assets/recovery-light.svg?v=r4" alt="Record intent; copy into staging; check hash and flush; publish without replacement; commit baseline and completion; explicitly clean up. Repeat execution to resume only when identity checks pass." width="100%"></picture>

The execution journal persists progress. Recovery checks file and directory identities before continuing. Publication never overwrites an existing destination.

<picture><source media="(prefers-color-scheme: dark)" srcset=".github/assets/safety-dark.svg?v=r4"><img src=".github/assets/safety-light.svg?v=r4" alt="Validate identities, stage observations, publish both together. Scan errors roll back both observations." width="100%"></picture>

### Staging cleanup

<picture><source media="(prefers-color-scheme: dark)" srcset=".github/assets/cleanup-flow-dark.svg?v=r5"><img src=".github/assets/cleanup-flow-light.svg?v=r5" alt="Cleanup journal: intent, ready, deleting, done. Quarantine and verify the staging link before journaled deletion. Preserve the published file and baseline; retain the empty private directory." width="100%"></picture>

### Filesystem and transaction safeguards

<picture><source media="(prefers-color-scheme: dark)" srcset=".github/assets/checks-dark.svg?v=r4"><img src=".github/assets/checks-light.svg?v=r4" alt="Root identities, handle-relative traversal, BLAKE3 and metadata checks, database process lock, atomic observations, and journal identity checks. Checks do not provide an atomic filesystem snapshot." width="100%"></picture>

<details>
<summary><b>Safety checks in plain text</b></summary>

| Check | Purpose |
|---|---|
| Registered root identities | Detect replacing a registered folder |
| Database process lock | Keep two TwinTree processes from changing the same database together |
| Handle-relative traversal | Walk through opened directories; reject encountered links and special files |
| Before/after file checks | Detect visible identity or metadata changes during hashing |
| Atomic observation transaction | A failed scan publishes neither side |

</details>

### Scan resource usage

<picture><source media="(prefers-color-scheme: dark)" srcset=".github/assets/resources-dark.svg?v=r5"><img src=".github/assets/resources-light.svg?v=r5" alt="Scanning streams entries through SQLite. Handles scale with depth; hash buffer is 64 KiB; SQLite cache target is 8 MiB. Planning and validation memory scale with entry count. Million-file testing remains pending." width="100%"></picture>

<a id="under-the-hood"></a>

<picture><source media="(prefers-color-scheme: dark)" srcset=".github/assets/details-title-dark.svg?v=r4"><img src=".github/assets/details-title-light.svg?v=r4" alt="04 / Reference: Implementation reference." width="100%"></picture>

Expand the sections below for command syntax, implementation guarantees, and platform limitations.

<details>
<summary><b>Command reference and database location</b></summary>

| Command | Purpose |
|---|---|
| `init --local PATH --remote-dir PATH` | Register two existing, non-overlapping roots and capture their identities |
| `scan` | Record both folders and report changes |
| `status` | Read changes from the last completed scan |
| `plan` / `plan --json` | Preview ordered operations or inspect the dependency graph |
| `save-plan` | Save the graph and its input snapshots |
| `show-plan ID` | Inspect saved operations, dependencies, and expected states as JSON |
| `validate-plan ID` | Check the baseline, root identities, and live contents against saved inputs |
| `execute-new-file ID` | Execute or resume one new file on Unix |
| `show-execution ID` | Inspect `intent`, `staged`, `published`, or `done` |
| `cleanup-execution ID` | Remove a completed execution's staging link, or resume cleanup on Unix |
| `show-cleanup ID` | Inspect `intent`, `ready`, `deleting`, or `done` |

The default database is `.twintree/state.sqlite`. Keep it outside both roots. To use a different location, place `--database` before the subcommand:

```sh
cargo run --locked -- --database ./metadata/state.sqlite init --local ./device --remote-dir ./cloud
cargo run --locked -- --database ./metadata/state.sqlite scan
```

- The first scan reports existing entries as additions. Retry failed scans in full.
- Saved plans use recorded observations and can already be stale. Validation does not publish a scan or advance the baseline.
- Validation is a point-in-time check, not permission to skip execution checks.
- JSON `executable: false` means a preview, not general executor support. Only `execute-new-file` accepts the narrow supported sequence.
- Operation identity is `(plan_id, node_id)`. Saved graphs and input snapshots are retained indefinitely and consume storage.
- Native paths preserve Unix bytes or Windows UTF-16, including non-UTF-8 filenames. Keep the database on its original operating system.
- Database format 7 adds parent-directory identities. Versions 2 through 6 migrate transactionally, preserving observations, plans, and executions. Version 1 requires fresh initialization.
- Migrations preserve execution directions. Executions older than format 6 default to a remote destination.

</details>

<details>
<summary><b>Execution, recovery, and cleanup guarantees</b></summary>

#### Copy and publication

- The journal records intent before staging.
- A private staging file is created on the destination filesystem, copied through a 64 KiB buffer, hashed, and flushed.
- Publication creates a hard link that fails if the destination exists.
- The executor flushes the directory before recording publication.
- Recovery recognizes an already-published file only when its inode identity matches the staging file.
- Source changes, replaced roots, unexpected destinations, changed artifacts, or content mismatches stop execution without advancing the baseline.

#### Nested folders and supported plans

- This command accepts one new file plus its ancestor directory operations.
- Missing parents are created in dependency order.
- Parent handles use no-follow traversal; journaled destination identities reject replacements across restarts.
- Parent baselines and file completion commit together.
- Overwrites, deletions, conflicts, unrelated paths, and multi-file plans are rejected before journaling.
- A crash after directory creation but before its identity is recorded leaves an unclaimed directory: recovery stops and preserves it for inspection.
- Directory creation uses the process umask.
- Other processes must not replace newly created directories during the mkdir-to-identity interval.
- Unix filesystems must support hard links and directory `fsync`; copied files use mode `0600`.
- Native Windows execution remains future work.

#### Staging artifacts

- Staging links named `.twintree-stage-PLAN-NODE` remain in the destination root as recovery artifacts until explicit cleanup.
- Store scans and saved-plan validation exclude only journal-owned artifact identities.
- The standalone collecting `scan()` API includes these artifacts.
- Replaced artifacts fail scans rather than hiding unrelated content.
- Retained links can keep file data allocated after the destination name is removed.

#### Explicit cleanup

After execution reaches `done`, remove its staging link explicitly:

```sh
cargo run --locked -- cleanup-execution 1
cargo run --locked -- show-cleanup 1
```

#### How cleanup works

- Cleanup creates `.twintree-cleanup-PLAN` in the journaled destination root, owned by the current user with mode `0700`.
- It records the directory identity, moves the staging link into that directory, verifies the moved inode, and flushes both directories.
- It journals `deleting` before unlinking, flushes again, then records cleanup completion.
- Repeat the command after interruption.
- Execution completion and cleanup completion remain separate; cleanup does not modify the baseline or require the published destination to remain present.

#### Private-directory assumptions

- The empty private directory remains journaled after cleanup.
- Removing it would introduce another pathname replacement race.
- Store scans exclude the verified directory and its owned staging link during recovery; unexpected entries, replaced directories, and reappearing staging names fail scans.
- Do not edit reserved artifacts.
- Cleanup relies on private-directory isolation: other processes running as the same user, privileged processes, or writers bypassing filesystem permissions must not modify these directories.
- Identity checks detect observed replacements; they do not provide an atomic conditional unlink against such writers.

#### When recovery stops

- A crash after creating a cleanup directory but before recording its identity leaves an unclaimed directory.
- Recovery preserves it and stops for inspection.
- Unexpected files are preserved, including a staging-name replacement captured by the move.
- Missing artifacts before the durable `deleting` state require inspection.
- An already-unlinked staging link in `deleting` can safely finish recovery.

- A crash between filesystem creation and recording the staging identity leaves an unclaimed artifact.
- Recovery stops and preserves it for inspection.
- Missing or replaced artifacts also require inspection.
- Automatic recovery is tested at named fault boundaries; arbitrary power-loss behavior depends on filesystem and storage durability.
- Concurrent external edits can still occur between checks: this is not an atomic snapshot of either root.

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

<details>
<summary>What the tests exercise</summary>

Tests cover restart persistence, transaction rollback, root replacement, deterministic file and directory mutations, locking, conflict rules, and graph ordering. Saved-plan tests cover migration, stale inputs, native paths, failed save boundaries, and process exit before commit. Executor tests cover both upload and download directions, nested paths with existing and missing parents, parent replacement and symlink races, unclaimed directories, and format-6 recovery. They interrupt partial copies, publication, and baseline transactions, then reopen the database and resume. Separate child processes terminate without running destructors at each named execution boundary. Mutation tests cover changed sources, destination races, replaced roots, and staging collisions. Fault hooks inject errors without timing sleeps. Unix tests include symlinks, FIFOs, native filenames, and inaccessible directories. Windows access-denial tests use temporary ACLs.

Cleanup tests cover both destination roots and interrupt quarantine, unlink, directory flushes, and journal completion using both injected errors and abrupt child-process exits. They cover repeated recovery, unclaimed directories, foreign replacements, changed permissions, unexpected children, format-4 migration, format-5 migration with an interrupted cleanup, and reclaiming the last staging link after destination deletion.

</details>

The [CI workflow](.github/workflows/ci.yml) runs formatting, Clippy, and tests on Ubuntu and Windows. Native Windows verification of this executor and cleanup milestone remains pending. Windows tests check that execution and cleanup are rejected before writes; execution and cleanup recovery tests run on Unix. Check the [latest runs](https://github.com/OnsKoukiPro/TwinTree/actions) for current results.

</details>

<details>
<summary><b>Limits and next steps</b></summary>

Filesystem traversal is not an atomic snapshot. A completed child can change before the whole scan finishes. Root parent paths must be trusted. Mount changes, inode reuse, restored timestamps, and filesystem behavior limit mutation detection. Unsupported Windows file-ID queries fail the scan. Deep trees can exhaust handles; such failures publish neither observation.

The next milestone is multiple-file execution with shared parent creation and recovery per file. Windows directory durability and broader graph execution remain future work. Cleanup currently retains an empty private directory per execution. Overwrites and deletions need recovery guarantees before implementation. HTTP remote services, filesystem watchers, conflict resolution commands, and million-file performance validation remain future work.

</details>
