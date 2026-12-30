# Implementation roadmap

This project is designed for roughly 12–16 weeks at 8–12 hours per week. Completion gates matter more than dates.

## 1. Observation and persistent tracking — implemented

`init`, `scan`, and `status`; validated roots; streaming hashes; SQLite generations; atomic publication; native filenames; restart persistence; failed-scan protection; process locking.

Scanner hardening implemented: handle-relative descendant traversal, Unix device/inode and Windows 128-bit file identity checks, persisted root identity, deterministic mutation injection, native permission-denial tests on Unix and Windows, and direct SQLite insertion with streamed CLI differences. Scanner handles scale with depth and SQLite uses an 8 MiB cache target. Planning still materializes snapshots. Native Windows execution, very deep trees, actual storage exhaustion, and million-entry profiling need separate verification. Traversal does not provide an atomic filesystem snapshot.

## 2. Three-way reconciliation — implemented foundation

Pure baseline/local/remote decisions: agreement, upload, download, recoverable deletion, conflict. Directory conflicts suppress unsafe descendant work.

Before execution: add generated tree histories, stable conflict identities, deterministic collision-safe conflict filenames, and explicit per-platform name compatibility rules.

## 3. Dependency planning — implemented preview

In-memory operation nodes include directory creation, staging, publication, trash moves, baseline commits, and conflict reporting. Validate dependency references and cycles. Parent creation precedes child publication; child deletion precedes parent deletion.

The versioned JSON preview includes expected local and remote entries, lossless native path bytes, and dependencies. Its operation IDs are stable only within that preview. Before execution: persist immutable operation IDs, expected revisions, destination assumptions, dependencies, and recovery artifacts; reject stale plans.

## 4. Safe one-way executor

Implement a directory backend interface. Persist intent, stage to the destination filesystem, stream and verify hashes, flush, revalidate, preserve replaced content, publish, verify, and commit the baseline. Start with one-way new-file creation. Extend to replacement and recoverable deletion only after fault tests pass.

Gate: concurrent destination edits, full disks, permission errors, and interrupted transfers never silently lose content.

## 5. Durable recovery

Implement journal states and startup recovery. Inspect actual files and verified hashes to distinguish a completed effect from a pending effect. Never infer failure solely from a missing completion record. Clean only artifacts proven unnecessary.

Gate: kill a real child process after every durable transition. Repeated recovery converges without losing versions.

## 6. Bidirectional local-directory synchronization

Add `sync --once`, `conflicts`, `resolve ID --keep local|remote|both`, and `recover`. Repeat observation, reconciliation, planning, execution, and verification until stable. Conflict resolution must verify that the selected versions remain current.

Gate: repeated sync is idempotent; quiescent roots converge; conflicting content remains recoverable.

## 7. Simulated remote service

Run a separate HTTP server with its own database and content storage. Implement paginated listing, immutable blobs, staged uploads, revision-conditional writes and deletes, tombstones, idempotency keys, and a durable change feed.

Persist each ingested change batch before advancing its cursor. Applied state and ingested state are separate. Expired cursors trigger a complete scan.

Inject latency, disconnects, truncation, rate limits, server errors, lost successful-write responses, and concurrent edits.

Gate: retries cannot duplicate effects or overwrite newer revisions; cursor recovery cannot skip changes.

## 8. Resource limits and notifications

Treat watchers as hints. Coalesce events, mark dirty directories, bound queues and worker counts, and rescan on overflow. Add bandwidth limits, cancellation, backoff with jitter, and storage-pressure handling. Batch metadata work rather than materializing every entry and edge.

Gate: large bursts remain within configured memory and concurrency limits and eventually drain.

## 9. Filesystem edge cases

Add rename detection as an optimization over correct copy/delete behavior. Cover case-only renames, case collisions, Unicode differences, Windows sharing violations, long/reserved names, timestamp precision, links, and permissions. Document unsupported cases rather than silently mapping names.

## 10. Simulation, profiling, and engineering evidence

Build a seeded simulator for edits, deletions, moves, partitions, and restarts. Assert convergence after quiescence, idempotence, preserved conflicts, verified baselines, and replayable recovery.

Measure 10,000 entries before one million. Separate cold and warm scans. Record initial scan time, idle CPU, edit latency, peak memory, transferred-to-changed bytes, burst drain time, and recovery time. Use Windows WPR/WPA, Linux perf, or macOS Instruments where available.

Write three debugging reports with reproduction, hypothesis, evidence, root cause, fix, regression coverage, and performance impact. Use AI to propose tests and review changes, while keeping explicit human reasoning for data-loss-sensitive decisions.
