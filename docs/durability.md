# Durability and failure model

SQLite stores observations in WAL mode with `synchronous=FULL`. Each completed scan inserts both trees and prunes old generations in one transaction. A failure before commit retains the preceding complete generation. The process lock is held for the lifetime of the store.

This establishes transaction atomicity for metadata. It does not establish an atomic filesystem snapshot or a cross-filesystem transaction. No power-loss guarantee has been measured on the user's hardware, storage stack, or WSL filesystem.

Database version 2 records root filesystem identities at initialization. Each scan checks the opened root against its persisted identity. Unix identities use device and inode numbers; Windows identities use volume serial numbers and 128-bit file IDs. Metadata checks additionally compare length, modification time, type, and Unix change time. Identity values can be reused by filesystems and are not cryptographic incarnation tokens.

Traversal retains directory handles and iterators along the current depth-first path. Observations stream directly into the SQLite transaction with an 8 MiB cache target. CLI differences use indexed joins, so neither command requires an in-memory snapshot. The database/WAL still needs storage proportional to the scan. Failure hooks run synchronously before directory reads and object opens, after opens and file reads, and before directory validation. Tests verify rollback for every boundary on both replicas and detect deterministic object replacement. Injected sink errors test propagation; actual storage exhaustion and power-loss testing remain separate work.

Future execution must persist operation identity, source and destination expectations, dependencies, staging location, trash location, and recovery evidence before touching user files. Planned states are `Planned`, `Staged`, `Published`, `Verified`, and `Committed`.

Staging must occur on the destination filesystem. Flush file content before publication. Publication, directory persistence, file replacement, and sharing semantics require platform-specific implementation. SQLite commit and filesystem replacement are separate events. Recovery must cover a completed filesystem effect whose database completion record never committed.

Fault tests must terminate a child process after each transition, including immediately after publication and before its completion record. Restart recovery repeatedly, then verify convergence, retained conflicting content, and absence of partial published files. Disk-full, permission, truncation, cancellation, and concurrent-writer failures require separate coverage.
