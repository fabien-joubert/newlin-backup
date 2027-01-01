# Storage fixtures

The [V5 fixture](v5.txt) holds one fixed repository with public, disposable keys. Never use these keys for real data. See the [worked examples](../../docs/reference/VECTORS.md) for decoding and expected results. Each line contains a storage name and a hex payload. SHA-256 with LF endings is `1c9db651fce07eb58317655db6d2c8372b9240837452def6498c36bef8ebb68f`. The rejection tests vary the format tag on a valid signed record and check that failed opens leave storage unchanged.

## Parity vectors

`rs8-v1.bin` contains 13,450 bytes produced with `reed-solomon-erasure` 6.0.0, SHA-256 `e44cf94f10d9f226d4bc84317195f86009fe0e7ffdce0f559b680c0d9f294965`. Keep this independent reference when updating the codec.

For each group size n from 1 through 20, use data rows i from 0 through n−1. Start with n zero bytes and put a 1 at offset i. Append the 256 bytes `(b × (2 × i + 1) + i × 31) mod 256` for b from 0 through 255. See the [compatibility test](../../src/parity/codec.rs). Call the original GF(256) `encode_sep` with n data rows and ceil(n/5) parity rows. Concatenate the parity rows in order with no framing. The test checks the exact prefix for every supported rate and reconstructs the maximum number of missing data rows from the recorded bytes.
