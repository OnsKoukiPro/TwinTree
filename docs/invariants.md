# Correctness invariants

## Enforced by the current implementation

1. Scanning never modifies source files.
2. A failed scan publishes neither tree's new observation.
3. Observations do not automatically advance the agreement baseline.
4. Concurrent differences produce an explicit conflict.
5. A conflicting ancestor suppresses descendant actions.
6. A directory deletion conflicts with concurrent descendant changes.
7. Operation graphs must be acyclic and reference existing nodes.
8. Only one cooperating TwinTree process can access a database at a time.
9. Root replacement across restarts fails scanning instead of reporting fabricated deletions.
10. Descendant traversal uses parent handles and no-follow opens; checked object identities must match before publication.
11. Streamed rows remain uncommitted until both complete scans succeed. Sink and traversal failures roll back the generation.

## Required before enabling execution

1. An incomplete observation must never imply a deletion.
2. Never silently discard concurrent content. Preserve both conflicting versions.
3. Never publish a partial transfer.
4. Revalidate the source and destination against the persisted plan.
5. Local prevalidation alone does not prevent concurrent external writers. Preserve displaced content where conditional replacement is unavailable.
6. Move destructive changes to recoverable trash; use a separate retention policy for permanent deletion.
7. Advance the baseline only after verifying the resulting state.
8. Recovery must inspect filesystem evidence rather than assume a missing completion record means failure.
9. Repeated recovery and repeated execution must be harmless.
10. Directory dependencies must preserve structure through file/directory replacements and subtree deletion.

Tests must demonstrate these properties at each durable transition before the executor becomes available.
