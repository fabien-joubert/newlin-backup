# Inside a V5 repository

A **repository** is the collection of objects Newlin writes to a dedicated directory or S3 prefix. An **object** is a name and a sequence of bytes. On disk, each object is a file. On S3, each is a single S3 object. Newlin adds objects as you save new versions. Several snapshots can share the same bytes.

This tour follows a real [V5 example](../reference/VECTORS.md) with **43 objects, four journal entries and one snapshot**. The [storage specification](../reference/FORMAT.md) defines the exact byte layout for implementers.

## What appears on disk?

Here are selected files from the example as the disk backend would lay them out. Only the long names are abbreviated.

```text
objects/
  00/b0000000000000000
  01/b0000000000000001
  01/c0000000000000001
  02/c0000000000000002
  03/c0000000000000003
  04/c0000000000000004
  49/p319f1be3…a749
  51/o07b6d1f8…6c51
  fe/gd943ac7b…6dfe
```

The last two hexadecimal digits of the object name select one of 256 possible directories. The full name stays intact. For example, the first journal entry lives at `objects/01/c0000000000000001`. With the S3 prefix `objects`, the same bytes live at `objects/c0000000000000001`. S3 skips the two-digit directory.

The first letter tells you the object's role. The rest of the name can be a sequence number, a random identifier or a value derived from data or a secret. The original filenames live inside encrypted metadata.

| Prefix | What the object holds |
| --- | --- |
| `c` | A signed journal entry with a public header and an encrypted private part |
| `o` | An encrypted index page or an overflow page listing packs |
| `p` | A pack of encrypted segments containing data blocks, manifests or lists of references |
| `g` | A delivery of encrypted access rights for a particular reader |
| `i`, `j` | An optional signed navigation root and data for browsing a snapshot |
| `b` | A redundant copy of the first signed journal entry |
| `q`, `k`, `y` | A signed protection directory, encrypted parity catalog pages and recovery data |
| `r` | Records for operations, attempts or recovery |
| `v5t` | A temporary S3 write probe outside the journal |

See [object names and lengths](../reference/FORMAT.md#encoding-and-addressing) for the full naming rules.

## Where is the format version?

The first journal entry, called **genesis**, establishes the repository identity. In the example its 237 bytes start with `84 05 02`. In CBOR, `84` opens a four-item array, `05` identifies storage protocol **V5**, and `02` identifies a signed container. The encoded body and signature follow.

The format version is independent of the Rust crate version. Each V5 record carries the version as its first integer. A pack is a concatenation of encrypted segments, so you cannot identify the format by looking for those three bytes at the start of every file.

## How does a snapshot get stored?

Read the `c` names in sequence order. Each signed entry after genesis includes a digest of the previous entry. In this example the four entries record these events.

| Sequence | Event | Effect on the snapshot list |
| --- | --- | --- |
| 1 | Initialize the repository | Empty |
| 2 | Set the parity policy | Still empty |
| 3 | Back up four streams | One snapshot with four members |
| 4 | Grant a reader access | Still the same snapshot |

Newlin writes and reads back the new packs and index pages before it publishes the signed journal entry. An interrupted write can leave extra objects behind. Counting packs or journal entries will therefore give you the wrong snapshot count in this example.

The encrypted directory in the journal points to indexes in `o` objects. The [snapshot catalog](../reference/FORMAT.md#snapshot-catalog) stores a header with the snapshot ID, time, type and member count. Each member row gives a version ID. The first eight bytes of the 32-byte snapshot ID encode the publication sequence, here 3. The remaining 24 bytes are random. Use the complete ID to select the snapshot.

## How do four streams fit in one file?

Follow the first member, `log`, through the example's single 1,075-byte pack. Offsets start at zero.

1. Look up the member's version ID in the versions index. The result gives the pack ID, byte offset, length, digest and secret key for its **manifest**.
2. Read 265 bytes starting at offset 64 in `49/p319f1be3…a749`. Verify and decrypt the manifest. It describes the stream, its length, its content digest and how to find its blocks.
3. Follow its single block reference to the first 64 bytes of the same pack. Authenticate and decode that segment to recover the nine original bytes.

Here is the whole pack in physical order. Both endpoints in the table are inclusive.

| Stored bytes | Contents |
| --- | --- |
| 0–63 | One data block shared by `log` and `copy` |
| 64–328 | Manifest for `log` |
| 329–592 | Manifest for `copy` |
| 593–736 | Manifest for `empty`, which has no data blocks |
| 737–810 | Compressed data block for `runs`, which expands to 1,024 bytes |
| 811–1,074 | Manifest for `runs` |

For a folder backup, each file or directory gets a manifest with its relative path and timestamp. Large files can span packs and use additional pages of block references. A later snapshot can point to blocks in older packs. Deleting a pack by age can break several snapshots. See [how block reuse works](how-it-works.md#saving-a-second-version).

## Where are the keys?

A **storage key** is an object name such as `c0000000000000001`. A **cryptographic key** lets someone sign, decrypt or verify data. Knowing the name of a pack gives you no permission to decrypt it.

| Material | Where it lives |
| --- | --- |
| Owner key | A unique random 32-byte seed kept by the application outside the repository. Newlin stores no copy, even encrypted. |
| Public identity | The verification key in the signed journal headers. Newlin checks it against the identity derived from the owner key. |
| Signing and reading keys | Derived from the owner seed when needed using separate [key derivation contexts](../reference/FORMAT.md#key-hierarchy). |
| Segment keys | Random keys for individual manifests, reference pages and blocks. Encrypted indexes and references carry them alongside the locations of the bytes they unlock. |
| Reader key | A separate seed kept by the reader. A [grant](../reference/READER.md#read-a-restricted-grant) delivers access to selected manifests through a `g` object. |

To continue on another machine, keep the complete repository and a separate copy of the owner key. For S3 you also need credentials to reach the bucket. A directory listing alone cannot tell you whether every referenced byte is intact. [Check the repository](../reference/INTEGRITY.md) and [test a restore](restore.md#check-the-restored-folder).
