# Reference vectors

These examples use **public, disposable credentials**. Never reuse them with real data. The [text fixture](tests/fixtures/v3-0.6.0.txt) contains all 41 objects of one repository produced by the unmodified v0.6.0 writer at `ca5246c`. It includes the randomness of that run. Compare an independent decoder with these values before attempting a real restore.

## Load the example

Skip lines starting with `#`. Split each other line once at the space. The left side is an ASCII storage key and the right side is the complete value as hex, two digits per byte. Reject duplicate keys. The text container and its credentials are test conventions. Only the decoded objects belong to V4.

The four publications are genesis, explicit parity policy, one streams backup and one grant. Protection was finalized at positions 3 and 4. A reader must report **one** user backup. No external state is required.

1. Read `c0000000000000001`. Its size is 335 bytes. Check the signature. The repository identity and salt must match below.
2. Use the exact ASCII password `v3-example-only` without a newline. Follow [unlock and key derivation](FORMAT.md#unlock-record-and-discovery). Compare the unwrapped owner seed and derived view seed.
3. Decrypt the private root. `84 03 0e 40 40` is a four-item array with tag 3, kind 14 and two empty byte strings.
4. Authenticate all four publications. The final [position](FORMAT.md#publication-and-replay) is 80 bytes. Its last 32 bytes are the digest of the complete fourth signed root.

```text
repository = 628f2e1517028047ecbfafc4eb0494e7116193d964ee5d5e10c9deeebeb4f6b8
salt = d4ec07a87e34f44c9f3d46ea7697b9d4
owner = 8fbd227f2953c1afc75b29f3bcf40627de3ee944f71150c002230304909c3e1e
view = 53db56522e7c006ee28654c27e40feb099c1876b086c8f3a7c3f8cd42de987fc
position = 8503015820628f2e1517028047ecbfafc4eb0494e7116193d964ee5d5e10c9deeebeb4f6b84800000000000000045820255377f046a32e35c2d3cc34b8a3e54b672d0ac10ffbde08e21e4e599b38227f
```

## Resolve the catalog

Table 4 has two leaf roots. The first contains the policy. The second contains a header and four member rows. The header starts `86 03 18 2b 58 20` (six items, format 3, kind 43, 32-byte ID). Its flags `42 02 0a` mean a two-byte field, streams, 10 percent. Decode the timestamp and count as eight-byte integers.

```text
policy = 84031832480000000000000002410a
header = 8603182b582000000000000000035bc6a546bcb5b34f9a3e014aa8c02ab651b792c3037f1b4f42020a48000000006b354c2c480000000000000004
snapshot = 00000000000000035bc6a546bcb5b34f9a3e014aa8c02ab651b792c3037f1b4f
log = 5fb4a3e88f768dcde462788799e95ffda4759ac480cd09caf69d62a46932a4af
copy = 5fb4a3e8b980837533bc245d900f8e727727aaf4d4fbd774845718d84e0a953b
empty = 5fb4a3e8d4c1579b06b39c567ab5826ee7a4c524f864bbe436c5a8d0022797fa
runs = 5fb4a3e843c7dfdfc98207fb063462fd23af39f08e4a0b0aa1f2ebcb3714727b
pack = 5fb4a3e89e8d509bc51e9bcbf25d46e5e6d2443fc802f0b6f9ca546caaa4d199
```

Use these four version IDs in table 0. All refer to the same 1,075-byte object, named `p` followed by `pack` above. Ranges below are half-open ciphertext offsets. Compare the decrypted stream name, application metadata and logical output separately.

![The log and copy manifests share bytes 0 through 63. Empty has no data. Runs points to the second block at offset 737.](scripts/manual/figures/vectors.svg "The six encrypted segments of the reference pack, drawn to scale.")

| Ordinal | Name | Manifest | Content segment | Expected output | Metadata |
| --- | --- | --- | --- | --- | --- |
| 1 | log | [64,329) | [0,64) | `53746561647900ff0a` | `00ff` |
| 2 | copy | [329,593) | [0,64) | same nine bytes | empty |
| 3 | empty | [593,737) | none | zero bytes | empty |
| 4 | runs | [811,1075) | [737,811) | 1,024 copies of byte `41` | empty |

## Open one manifest

Look up `log` in the versions table. Its 112-byte value below starts with the complete segment digest. The version ID starts with `5fb4a3e8` from the pack ID in place of `5e467930`. The next two integers after the pack ID decode to 64 and 265. Authenticate that exact interval with the last 32 bytes as key and `83 03 08 58 20` followed by the repository identity as AAD.

```text
log_capability = 5e4679308f768dcde462788799e95ffda4759ac480cd09caf69d62a46932a4af5fb4a3e89e8d509bc51e9bcbf25d46e5e6d2443fc802f0b6f9ca546caaa4d19900000000000000400000000000000109747883ecdcf603cb9b69ef8968c24b7885ab972bf3f2bcab1c02bb864aafa9fc
log_manifest = 8803094200ff583284031828582000000000000000035bc6a546bcb5b34f9a3e014aa8c02ab651b792c3037f1b4f4b850318294103436c6f67404800000000000000095820729fd7788cc443ccd75ad65d4ac21acc232ff68c6a44b988392e249debee3aec410058780000000000000009d89479c13f57a9c82920982b8b2ce5b312237d4742f94167348847b99a50d3a75fb4a3e89e8d509bc51e9bcbf25d46e5e6d2443fc802f0b6f9ca546caaa4d199000000000000000000000000000000402af48b5881eeaefc8a6ba8a47c4128e139aead4d2edd27ae6fae71a3c4954217
```

The resulting 225 bytes start with `88 03 09`. Read two metadata bytes (`00 ff`), a 50-byte context, length nine, the plaintext digest, and depth zero. The final `58 78` introduces a 120-byte row. Its exclusive end is nine and its block capability points to the first 64 bytes of the same pack. Change the AAD kind to 7 to open the block.

For `log` the decoded block starts `85 03 0a`, then `41 00` selects raw bytes. `48` introduces an eight-byte length of nine. `49` introduces the nine data bytes. For `runs` the codec is 1 and `53` introduces one 19-byte Zstandard frame. The empty stream has depth zero and no entries.

```text
raw_block = 85030a41004800000000000000094953746561647900ff0a
compressed_block = 85030a41014800000000000004005328b52ffd6000034d00001041410100fb2b8005
log_digest = 729fd7788cc443ccd75ad65d4ac21acc232ff68c6a44b988392e249debee3aec
empty_digest = 0e5751c026e543b2e8ab2eb06099daa1d1e5df47778f7787faab45cdf12fe3a8
runs_digest = 1683e1e4df98103ded4d4ed818bc5baaefa878bdac802c4201dd6a62ffd8c3fb
```

Strict verification finds four versions, two distinct blocks and 1,042 logical bytes. Another writer can choose a different compression frame and still restore identical bytes.

## Recover a missing pack

Remove the single `p` object from a copy. Strict verification must fail. To [reconstruct it](READER.md#reconstruct-a-missing-object), follow the signed `q` directory at position 4, rate 10, copy 0. The newest page covers four metadata units. Its predecessor covers the pack and a separate group of seven metadata units.

```text
tail = fccbc9c34a813628297391e3356e9dceade13c6f0aa382a294b63793af79764d
previous = a79feb2c139273501532a681ba97df533a76f17118ee2b3db24e091a2481fc78
pack_parity = fd3b31fb01cff7c10393af196f5007052a92e057d978d09595c173ae5277d6df
```

The pack group has one input. Its sole check object, `y` followed by `pack_parity`, contains exactly the original ciphertext. Verify its digest before parsing any segments. Owner restore yields the same nine bytes and reports reconstruction. The source still lacks the pack. Remove that check as well and the group can no longer supply the data.

For a small arithmetic example, group two metadata objects `01` and `0203` into data unit A and use `0405` as unit B. Extend B with one virtual zero. For two inputs the first check row has coefficients `03 02` in the field defined in [the format](FORMAT.md#optional-protection-records).

```text
unit_a = 010203
unit_b = 0405
check = 0b0c05
```

For the first byte, `(03 × 01) XOR (02 × 04) = 0b`. With A missing, compute `(check XOR 02 × B) / 03` byte by byte in the field. Split the result after byte one and authenticate each recovered object. Discard virtual padding.

## Original parity vectors

The [original rs8-v1 check bytes](tests/fixtures/rs8-v1.bin) are also useful for testing other group sizes. For each k from 1 through 20, construct k data units of width k + 256. For unit i (zero-based), start with k zero bytes and set byte i to 1. Append `(b × (2 × i + 1) + i × 31) mod 256` for b from 0 through 255. This exercises the full byte range and makes each leading coefficient visible.

Read `ceil(k / 5)` consecutive check units of that width from the file in order for each k, without headers. Compare the prefix of `ceil(k × p / 100)` units at rate p. Stop exactly at 13,450 bytes. SHA-256 is `e44cf94f10d9f226d4bc84317195f86009fe0e7ffdce0f559b680c0d9f294965`.

## Open a grant

Start again from the intact example. Take the repository identity from the trusted value above. The reader seed contains 32 bytes of hex `42`. Derive the recipient descriptor and use ordinal 1. Its delivery is 1,371 bytes and names decision 4.

```text
recipient = adfdd605e6b45dbe89ec02df2194a58193e1435b9edd115a6032cc9fa22a273e
mailbox = 4b52a446522aaa5d2dd9d5af709aecf736f3e4250135a1ca08fa836832e01e1e
```

Fetch `g` followed by `mailbox`. [Check the signed decision](READER.md#read-a-restricted-grant) and decrypt the delivery. It contains exactly the `log_capability` bytes [above](#open-one-manifest). Reading `copy` through that grant must fail even though it shares the data block. Requiring two deliveries must fail.

## Reject malformed positions

Each line changes the valid journal position above. Reject a protocol number used as the record tag (`04` instead of `03`), an indefinite array, a trailing byte and a kind encoded with an unnecessary extra byte, respectively. Also reject every truncated prefix of the 80-byte position. Parsing a position alone cannot establish trust.

```text
wrong_format = 8504015820628f2e1517028047ecbfafc4eb0494e7116193d964ee5d5e10c9deeebeb4f6b84800000000000000045820255377f046a32e35c2d3cc34b8a3e54b672d0ac10ffbde08e21e4e599b38227f
indefinite = 9f03015820628f2e1517028047ecbfafc4eb0494e7116193d964ee5d5e10c9deeebeb4f6b84800000000000000045820255377f046a32e35c2d3cc34b8a3e54b672d0ac10ffbde08e21e4e599b38227fff
trailing = 8503015820628f2e1517028047ecbfafc4eb0494e7116193d964ee5d5e10c9deeebeb4f6b84800000000000000045820255377f046a32e35c2d3cc34b8a3e54b672d0ac10ffbde08e21e4e599b38227f00
wide_kind = 850318015820628f2e1517028047ecbfafc4eb0494e7116193d964ee5d5e10c9deeebeb4f6b84800000000000000045820255377f046a32e35c2d3cc34b8a3e54b672d0ac10ffbde08e21e4e599b38227f
```
