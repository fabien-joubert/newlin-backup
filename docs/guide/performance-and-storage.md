# Performance & storage

A backup can read 100 GB, add very little to storage and still take time. To estimate the cost, separate the data read from the source, the new data stored and the traffic between your computer and the repository.

## How fast does storage grow?

**Illustrative example.** Imagine ten daily snapshots of a 100 GB folder. The first contains 100 GB of distinct blocks. Each later snapshot replaces 2 GB with entirely new blocks and reuses the rest. We’ll leave compression, metadata and protection out of this example.

![Ten snapshots each show 100 GB of files. The first stores 100 GB of distinct blocks. Nine more add 2 GB each, bringing the total to 118 GB.](../figures/snapshot-growth.svg "All ten versions remain available. The 118 GB counts distinct file contents only.")

That folder represents **1,000 GB across ten snapshots** and **118 GB of distinct blocks**. Your results depend on how much content repeats. Repacking an archive or re-encrypting an export before backup can change most of its blocks even after a small edit.

Every snapshot also needs names, instructions for rebuilding files and records of its history. Large numbers of tiny files can make those records a substantial part of the total. Keeping every snapshot means that old versions can still need blocks your current files no longer use.

## Why does a repeat backup take time?

Newlin reads each source file again. It finds possible matches by fingerprint and checks the existing bytes before reuse. This saves space but can require reads from the repository too. New data is written and read back for confirmation.

Compression adds work for the processor. Plain text often shrinks considerably. JPEG photos have already been compressed, so another pass may achieve little. [Compare settings](choosing-your-settings.md#how-much-compression) with a sample of your own files.

## What does parity cost?

At 10% protection, a full group of 20 equal pieces of 1 MB each adds two 1 MB recovery pieces. A final group of just three 1 MB pieces still needs one whole recovery piece. That group adds 1 MB for 3 MB of data.

Each recovery piece is as large as the longest piece in its group. Short groups and uneven sizes can push the cost above the selected rate. [Turning on parity](../reference/PARITY.md#turn-it-on) for an existing repository can also require reading older data. Lowering the rate leaves existing recovery pieces in place.

## How much memory and disk space do I need?

Large files move through the library in blocks. A 100 GB export can pass through without needing 100 GB of memory or a second local file. The application receiving the data must also process it as it arrives to keep that benefit.

File counts, indexes, caches and recovery work affect memory use. Sorting a large folder or running a full check can also use temporary disk space. [Preview a restore](../reference/PREVIEW.md) for an estimate of the space needed at the destination. A recovered folder needs room for its full contents, even if compression made the backup much smaller.

## How much data crosses the network?

An indexed lookup can find a photo without downloading the other albums. On healthy S3 storage, a restore can request just the relevant parts of stored objects plus information needed to find and verify them. Opening the repository, checking for duplicates and handling damage can all add requests.

**Measured example.** In a [local S3 test](../reference/ALGORITHMS.md#navigation-measurements) with 931 entries, listing a folder of 30 files took 6 read requests using the index. The original approach took 938. Those counts exclude opening the repository. They measure a folder listing on one test setup, so they cannot predict your provider’s response time or bill.

## How can I estimate my own costs?

1. Choose a representative folder with both large and small files. Record its size and file count.
2. Back it up to a fresh repository. Record elapsed time, stored bytes and, for S3, requests and bytes transferred in both directions.
3. Make a typical day’s edits and repeat. Measure how much the repository grew and how long the second run took.
4. Time a single-file restore, a full restore and a repository check separately. Check the restored folder against the snapshot.

Allow for filesystem allocation, provider versions and storage fees when comparing the repository’s byte count with actual disk usage or a bill. See the [FAQ](faq.md) for ways to keep selected snapshots.
