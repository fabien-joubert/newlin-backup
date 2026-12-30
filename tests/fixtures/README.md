# Storage fixtures

All credentials in these files are disposable and public. Never use them in a repository with real data.

The format 1 and 2 genesis objects exercise rejection before writes. The format 3 fixture exercises reading and extending an earlier repository. Keep these bytes fixed across releases.

## Windows, steady-backup 0.2.0

The [Windows build](https://github.com/fabien-joubert/steady-backup/actions/runs/52749617300) ran `examples/roundtrip.rs write` at revision `6cb5e9e2cb1a60be5dd8aab1b101c812600b733f`. It generated the synthetic artifact `synthetic-Windows` (18241317436). Its ZIP SHA-256 was `081575d051f65d0209eef1082621f8dfa8396433ac48e896f69ef550f2b33b99`.

The SHA-256 of `v3-windows-0.2.0.bin` is `62ea4519fd7fa9ef19da398b578ca9564b961ed673847fe56b938fdb47edde22`. The test container stores these bytes in order.

1. The 32-byte synthetic owner secret.
2. The 64-byte reader file containing the owner's public identity and the reader secret.
3. All original objects sorted by name. Each record contains a one-byte key length, ASCII key, four-byte big-endian payload length and unmodified payload. The last record ends at EOF.

[The compatibility test](../workflow.rs) verifies two snapshots, byte-for-byte restoration, the unprotected trailing grant and a new protected backup. It checks that the original reader can still access only the granted version. The container is a test convention and is never read by the storage library.
