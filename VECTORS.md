# Reference vectors

These examples use **public, disposable keys**. Never reuse them with real data. The [text fixture](tests/fixtures/v5.txt) contains all 43 objects of a V5 repository. It includes the randomness of that run. Compare an independent decoder with these values before attempting a real restore.

## Load the example

Skip lines starting with `#`. Split each other line once at the space. The left side is an ASCII storage key and the right side is the complete value as hex, two digits per byte. Reject duplicate keys. The text container and its keys are test conventions. Only the decoded objects belong to V5.

The four publications are genesis, explicit parity policy, one streams backup and one grant. Protection was finalized at positions 3 and 4. A reader must report **one** user backup. No external state is required.

1. Read `c0000000000000001`. Its size is 237 bytes. Check its signature and the repository identity.
2. Use the 32-byte owner seed below. Follow the [key hierarchy](FORMAT.md#key-hierarchy) to derive the verification key and the view seed.
3. Decrypt the private root. `84 05 0e 40 40` is a four-item array with tag 5, kind 14 and two empty byte strings.
4. Authenticate all four publications. The final [position](FORMAT.md#publication-and-replay) is 80 bytes. Its last 32 bytes are the digest of the complete fourth signed root.

```text
repository = c195044c10d252da4c75d8f2fa9eaf73ef0f1ebcacf07150a26aed56c18752b7
owner = 3535353535353535353535353535353535353535353535353535353535353535
view = 83675574bca1369ca74b798dcb1fadfad7f6e6e054aecc4335a80e195bcca319
position = 8505015820c195044c10d252da4c75d8f2fa9eaf73ef0f1ebcacf07150a26aed56c18752b74800000000000000045820d27d8b4b04c0ae17e022377e2b28d67f24ee3c2bda5aaeb4e6ab72585aa88dca
```

## Resolve the catalog

Table 4 has two leaf roots. The first contains the policy. The second contains a header and four member rows. The header starts `86 05 18 2b 58 20` (six items, format 5, kind 43, 32-byte ID). Its flags `42 02 0a` mean a two-byte field, streams, 10 percent. Decode the timestamp and count as eight-byte integers.

```text
policy = 84051832480000000000000002410a
header = 8605182b582000000000000000033fdf68af82ce2a1700558097ba1f877a8d7dbe06930b380c42020a48000000006b3795e8480000000000000004
snapshot = 00000000000000033fdf68af82ce2a1700558097ba1f877a8d7dbe06930b380c
log = 319f1be313d7910a9ad7692527b5de51fca77923aed53d0e0bbb9c71474fe227
copy = 319f1be31c735038d713813eb5972fa3f48e89c98a30258a2e64826eaa3113b7
empty = 319f1be3f2096f42dd7885ece4dde17f2711499786e8f7f3fb49379b1d766327
runs = 319f1be3f96141391a248ffd2b6fc6e932eac431de417e16c84eb70b84d94552
pack = 319f1be335d7797a0cdc5a6ec6107ce9421dc340037aa4447163b3048185a749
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

Look up `log` in the versions table. Its 112-byte value below starts with the complete segment digest. The version ID starts with `319f1be3` from the pack ID in place of `e61ce940`. The next two integers after the pack ID decode to 64 and 265. Authenticate that exact interval with the last 32 bytes as key and `83 05 08 58 20` followed by the repository identity as AAD.

```text
log_capability = e61ce94013d7910a9ad7692527b5de51fca77923aed53d0e0bbb9c71474fe227319f1be335d7797a0cdc5a6ec6107ce9421dc340037aa4447163b3048185a74900000000000000400000000000000109339e7344124ee3709325623c65971aa4bc347827959afe6c568147b2c702adfb
log_manifest = 8805094200ff583284051828582000000000000000033fdf68af82ce2a1700558097ba1f877a8d7dbe06930b380c4b850518294103436c6f67404800000000000000095820729fd7788cc443ccd75ad65d4ac21acc232ff68c6a44b988392e249debee3aec410058780000000000000009b77c5005cbcb4237130126cd156acea435e24854517102f203a406f518c51113319f1be335d7797a0cdc5a6ec6107ce9421dc340037aa4447163b3048185a74900000000000000000000000000000040fc27f69222cbeb946a788108ac3fd17dfddabe0902dbaade16c9efea6ae7c14f
```

The resulting 225 bytes start with `88 05 09`. Read two metadata bytes (`00 ff`), a 50-byte context, length nine, the plaintext digest, and depth zero. The final `58 78` introduces a 120-byte row. Its exclusive end is nine and its block capability points to the first 64 bytes of the same pack. Change the AAD kind to 7 to open the block.

For `log` the decoded block starts `85 05 0a`, then `41 00` selects raw bytes. `48` introduces an eight-byte length of nine. `49` introduces the nine data bytes. For `runs` the codec is 1 and `53` introduces one 19-byte Zstandard frame. The empty stream has depth zero and no entries.

```text
raw_block = 85050a41004800000000000000094953746561647900ff0a
compressed_block = 85050a41014800000000000004005328b52ffd6000034d00001041410100fb2b8005
log_digest = 729fd7788cc443ccd75ad65d4ac21acc232ff68c6a44b988392e249debee3aec
empty_digest = 0e5751c026e543b2e8ab2eb06099daa1d1e5df47778f7787faab45cdf12fe3a8
runs_digest = 1683e1e4df98103ded4d4ed818bc5baaefa878bdac802c4201dd6a62ffd8c3fb
```

Strict verification finds four versions, two distinct blocks and 1,042 logical bytes. Another writer can choose a different compression frame and still restore identical bytes.

## Recover a missing pack

Remove the single `p` object from a copy. Strict verification must fail. To [reconstruct it](READER.md#reconstruct-a-missing-object), follow the signed `q` directory at position 4, rate 10, copy 0. Walk the authenticated protection catalog to find the group containing the pack.

```text
pack_parity = e7aee34e22cae3a5108830478ac41b81909abbc05b0e1b91695b64354f086950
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
recipient = b3b13f2924ff4994931b67bf84d55769f019fcd97f8482b5790f0d79f55a564a
mailbox = d943ac7b738abc1e40540f87102154316130ec616638491cee85c20f4cb26dfe
```

Fetch `g` followed by `mailbox`. [Check the signed decision](READER.md#read-a-restricted-grant) and decrypt the delivery. It contains exactly the `log_capability` bytes [above](#open-one-manifest). Reading `copy` through that grant must fail even though it shares the data block. Requiring two deliveries must fail.

## Reject malformed positions

Each line changes the valid journal position above. Reject an invalid record tag (`00` instead of `05`), an indefinite array, a trailing byte and a kind encoded with an unnecessary extra byte, respectively. Also reject every truncated prefix of the 80-byte position. Parsing a position alone cannot establish trust.

```text
wrong_format = 8500015820c195044c10d252da4c75d8f2fa9eaf73ef0f1ebcacf07150a26aed56c18752b74800000000000000045820d27d8b4b04c0ae17e022377e2b28d67f24ee3c2bda5aaeb4e6ab72585aa88dca
indefinite = 9f05015820c195044c10d252da4c75d8f2fa9eaf73ef0f1ebcacf07150a26aed56c18752b74800000000000000045820d27d8b4b04c0ae17e022377e2b28d67f24ee3c2bda5aaeb4e6ab72585aa88dcaff
trailing = 8505015820c195044c10d252da4c75d8f2fa9eaf73ef0f1ebcacf07150a26aed56c18752b74800000000000000045820d27d8b4b04c0ae17e022377e2b28d67f24ee3c2bda5aaeb4e6ab72585aa88dca00
wide_kind = 850518015820c195044c10d252da4c75d8f2fa9eaf73ef0f1ebcacf07150a26aed56c18752b74800000000000000045820d27d8b4b04c0ae17e022377e2b28d67f24ee3c2bda5aaeb4e6ab72585aa88dca
```
