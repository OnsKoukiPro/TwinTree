# Scanner validation

Measured on 2026-12-13 under Ubuntu WSL, using a debug build. The fixture and SQLite database used the Linux temporary filesystem, not the Windows-mounted repository directory. Each fixture contained one flat directory of empty files and an empty remote directory. Each run generated its fixture, scanned twice, streamed differences, verified counts, and removed the fixture.

| Entries | Initial scan | Repeated scan | Peak process RSS |
| --- | --- | --- | --- |
| 10,000 | 172 ms | 154 ms | 7,200 KiB |
| 100,000 | 2.198 s | 1.813 s | 14,720 KiB |

Peak RSS was measured with `/usr/bin/time -v` around the complete example process, including fixture generation and cleanup. The SQLite cache target is 8 MiB, not a process-memory ceiling. These runs show that a tenfold increase in entry count did not require tenfold process memory in this fixture. They do not establish performance for populated files, deep trees, network filesystems, native Windows, cold caches, release builds, or a million entries.

Reproduce after building the example:

```sh
cargo build --locked --example scan_stress
/usr/bin/time -v target/debug/examples/scan_stress 10000
/usr/bin/time -v target/debug/examples/scan_stress 100000
```

Automated tests cover synchronous failures at each scan boundary on both replicas, same-content replacement with restored modification time, truncation during hashing, changes after hashing, directory replacement, persisted root replacement across restart, sink errors, wide-tree counts, and real directory access denial. Unix additionally tests a path swapped to a symlink or FIFO immediately before opening. The Unix denial test runs in a child process and drops privileges when needed. The Windows denial test uses a temporary explicit ACL deny and restores it with a guard.

Native Windows execution is pending. CI has a Windows job that compiles and runs the Windows-specific identity and ACL paths. Actual disk exhaustion, process termination during scan publication, power-loss behavior, and hostile namespace or mount manipulation need separate tests. Filesystem traversal remains an observation over time, not an atomic snapshot.
