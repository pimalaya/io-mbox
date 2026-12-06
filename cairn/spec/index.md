---
cairn: spec
capability: index
status: current
---

# Index

How the entries of a file are kept and brought up to date.

### Requirement: An index describes one file state

An index SHALL carry the entries, the scanner options they were produced with, the file stat (size, modification time, inode) and a hash of the last 4 KiB of the file, and SHALL be serialisable with the `serde` feature. The crate SHALL NOT store it anywhere itself.

### Requirement: Sync scans only what changed

Syncing SHALL reuse an index whose stat matches the file and whose options match the requested ones. A file that only grew, on the same inode, with the old last 4 KiB unchanged SHALL be scanned from the last entry of the index onwards. Any other change SHALL trigger a full scan. A scan SHALL read the file up to the size stated before it, so growth during the scan leaves every offset scanned valid and SHALL keep the index, the next sync resuming from its tail. Once scanned, the file SHALL be stated again and the last 4 KiB scanned read again: a file whose part already scanned may have changed (another inode where the platform has inodes, a size below the end scanned, or those bytes no longer what the scan read) SHALL be scanned again whole, three passes at most in all, and a file still changing so after the last pass SHALL fail the sync (`MboxIndexSyncError::Changing`), for the caller to retry later, so an index never mixes two contents of the file. Where the platform has no inodes, a file replaced before the scan reached its last 4 KiB by one holding the same bytes there is not seen, as the resume does not see it. The result SHALL equal a full scan as long as nothing before the last entry of the index was rewritten in place. Such a rewrite followed by growth is not seen: the entries before keep the flags and field places the index held, which is why reads and rewrites check the entries they touch. Each read SHALL ask for the read size or for what is left of the file, whichever is smaller, whatever the file size and the word size of the target.

#### Scenario: A delivery during the scan

- GIVEN an MTA appending a message to the file during a scan
- WHEN the scan ends
- THEN the sync keeps its index after one pass, as a full scan of the file before the delivery, and the next sync resumes from its tail

#### Scenario: A file replaced during the scan

- GIVEN another program replacing the file after the third read of a scan, on a platform without inodes, or by a file on another inode holding the same bytes and more
- WHEN the sync ends
- THEN its index equals a full scan of the new file, and the outcome is `Rebuilt`

#### Scenario: A file rewritten on every pass

- GIVEN another program rewriting the file in place during each scan of a sync, its stat the same
- WHEN the third pass ends with the bytes scanned last no longer in the file
- THEN the sync fails as the file kept changing, after three scans, and gives no index

### Requirement: Reads check the entry

Reading a message SHALL scan its bytes again and fail as stale, asking for a sync, when they no longer hold a message with the entry's content id and length.
