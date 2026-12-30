# Storage fixtures

All credentials in these files are disposable and public. Never use them in a repository with real data.

The format 1 and 2 genesis objects exercise rejection before writes. The format 3 fixture exercises reading and extending an earlier repository. Keep these bytes fixed across releases.

## Reference repository, steady-backup 0.6.0

[The text fixture](v3-0.6.0.txt) holds one frozen run of the unmodified writer at `ca5246c76d0ba52f13f8c73ee9067db9c251460f`. The [worked examples](../../VECTORS.md) specify inputs, IDs and expected results. Each object occupies one line with its ASCII name and hex payload. Ignore lines starting with `#`. SHA-256 with LF endings is `89878b29b277edf5ca71ebe55602025a56c758b894dba20db6e49166ef7c7fce`.

To produce an equivalent example, initialize with the test password, call `configure_parity(Parity::Ten)`, back up the four streams in order, grant only the first version to the test recipient and call `protect(Parity::Ten)`. Never replace the frozen file with fresh random ciphertext.

## Original format 3 parity vectors

`rs8-v1.bin` contains 13,450 bytes produced with `reed-solomon-erasure` 6.0.0, SHA-256 `e44cf94f10d9f226d4bc84317195f86009fe0e7ffdce0f559b680c0d9f294965`. Keep this independent reference when updating the codec.

For each group size n from 1 through 20, use data rows i from 0 through n−1. Start with n zero bytes and put a 1 at offset i. Append the 256 bytes `(b × (2 × i + 1) + i × 31) mod 256` for b from 0 through 255. See the [compatibility test](../../src/parity/codec.rs). Call the original GF(256) `encode_sep` with n data rows and ceil(n/5) parity rows. Concatenate the parity rows in order with no framing. The test checks the exact prefix for every supported rate and reconstructs the maximum number of missing data rows from the recorded bytes.

## Windows, steady-backup 0.2.0

The [Windows build](https://github.com/fabien-joubert/steady-backup/actions/runs/52749617300) ran `examples/roundtrip.rs write` at revision `6cb5e9e2cb1a60be5dd8aab1b101c812600b733f`. It generated the synthetic artifact `synthetic-Windows` (18241317436). Its ZIP SHA-256 was `081575d051f65d0209eef1082621f8dfa8396433ac48e896f69ef550f2b33b99`.

The SHA-256 of `v3-windows-0.2.0.bin` is `62ea4519fd7fa9ef19da398b578ca9564b961ed673847fe56b938fdb47edde22`. The test container stores these bytes in order.

1. The 32-byte synthetic owner secret.
2. The 64-byte reader file containing the owner's public identity and the reader secret.
3. All original objects sorted by name. Each record contains a one-byte key length, ASCII key, four-byte big-endian payload length and unmodified payload. The last record ends at EOF.

[The compatibility test](../workflow.rs) verifies two snapshots, byte-for-byte restoration, the unprotected trailing grant and a new protected backup. It checks that the original reader can still access only the granted version. The container is a test convention and is never read by the storage library.
