//! # Index
//!
//! The index lookups and its sync on the scripted host.

extern crate alloc;

mod scripted;

mod index {
    use io_mbox::{coroutine::MboxFileMeta, entry::MboxEntry, index::MboxIndex};

    #[test]
    fn lookups() {
        let index = MboxIndex {
            entries: vec![
                MboxEntry {
                    id: "a".into(),
                    pseudo: true,
                    ..Default::default()
                },
                MboxEntry {
                    id: "b".into(),
                    offset: 10,
                    ..Default::default()
                },
            ],
            meta: MboxFileMeta {
                size: 20,
                ..Default::default()
            },
            ..Default::default()
        };
        assert_eq!(index.get("b").map(|e| e.offset), Some(10));
        assert!(index.get("c").is_none());
        assert_eq!(index.messages().count(), 1);
        assert_eq!(index.next_offset(0), 10);
        assert_eq!(index.next_offset(1), 20);
    }
}

mod sync {
    use alloc::vec::Vec;

    use io_mbox::{
        coroutine::MboxFileMeta,
        entry::MboxEntry,
        index::{MboxIndex, sync::*},
        path::MboxFsPath,
    };

    use crate::scripted::{Ask, IO, Reply, host};

    /// The default read size, 64 KiB.
    const CHUNK_SIZE: usize = 64 * 1024;

    /// Scans a sync makes of a file at most, as the spec says.
    const SCAN_PASSES: u32 = 3;

    const ONE: &[u8] = b"From a@b Mon Jan  1 00:00:00 2024\nSubject: one\n\nbody\n\n";
    const TWO: &[u8] = b"From c@d Mon Jan  1 00:00:00 2024\nSubject: two\n\nbody\n\n";

    fn meta(size: usize, inode: u64) -> MboxFileMeta {
        MboxFileMeta {
            size: size as u64,
            inode,
            ..Default::default()
        }
    }

    fn reply(meta: MboxFileMeta) -> Reply {
        Reply::Meta(io_free::fs::path::FsMeta {
            kind: io_free::fs::path::FsKind::File,
            len: meta.size,
            modified: None,
            inode: meta.inode,
        })
    }

    /// Runs a sync against `file`, answering every read from it.
    fn run(
        file: &[u8],
        meta: Option<MboxFileMeta>,
        index: Option<MboxIndex>,
        chunk: usize,
    ) -> Result<MboxIndexSyncOutput, MboxIndexSyncError> {
        let opts = MboxIndexSyncOptions {
            chunk_size: Some(chunk),
            ..Default::default()
        };
        let path = MboxFsPath::new("mbox");
        host(mbox_index_sync(IO, &path, index, &opts), |ask| match ask {
            Ask::Meta(_) => meta.map(reply).unwrap_or_else(Reply::not_found),
            Ask::ReadRange { offset, len, .. } => {
                let start = (offset as usize).min(file.len());
                let end = (start + len).min(file.len());
                Reply::Bytes(file[start..end].to_vec())
            }
            ask => panic!("unexpected {ask:?}"),
        })
    }

    #[test]
    fn scans_then_reuses() {
        let out = run(ONE, Some(meta(ONE.len(), 1)), None, 7).unwrap();
        assert_eq!(out.outcome, MboxIndexSyncOutcome::Rebuilt);
        assert_eq!(out.index.entries.len(), 1);

        let again = run(ONE, Some(meta(ONE.len(), 1)), Some(out.index.clone()), 7).unwrap();
        assert_eq!(again.outcome, MboxIndexSyncOutcome::Reused);
        assert_eq!(again.index, out.index);
    }

    #[test]
    fn appended_file_resumes() {
        let first = run(ONE, Some(meta(ONE.len(), 1)), None, 7).unwrap().index;
        let mut grown: Vec<u8> = ONE.to_vec();
        grown.extend_from_slice(TWO);
        grown.extend_from_slice(ONE);

        let out = run(&grown, Some(meta(grown.len(), 1)), Some(first), 5).unwrap();
        let full = run(&grown, Some(meta(grown.len(), 1)), None, 5).unwrap();
        assert_eq!(out.outcome, MboxIndexSyncOutcome::Resumed);
        assert_eq!(out.index, full.index);
        assert!(out.index.entries[2].id.ends_with("-2"));
    }

    #[test]
    fn rewritten_file_rebuilds() {
        let first = run(ONE, Some(meta(ONE.len(), 1)), None, 7).unwrap().index;

        let mut other: Vec<u8> = TWO.to_vec();
        other.extend_from_slice(TWO);
        let out = run(&other, Some(meta(other.len(), 1)), Some(first.clone()), 7).unwrap();
        assert_eq!(out.outcome, MboxIndexSyncOutcome::Rebuilt);

        let out = run(&other, Some(meta(other.len(), 2)), Some(first.clone()), 7).unwrap();
        assert_eq!(out.outcome, MboxIndexSyncOutcome::Rebuilt);

        let out = run(b"", Some(meta(0, 1)), Some(first.clone()), 7).unwrap();
        assert_eq!(out.outcome, MboxIndexSyncOutcome::Rebuilt);
        assert!(out.index.entries.is_empty());

        let mut first = first;
        first.opts.header = true;
        let out = run(ONE, Some(meta(ONE.len(), 1)), Some(first), 7).unwrap();
        assert_eq!(out.outcome, MboxIndexSyncOutcome::Rebuilt);
    }

    #[test]
    fn shrinking_reads_stop_at_eof() {
        let out = run(&ONE[..10], Some(meta(ONE.len(), 1)), None, 4).unwrap();
        assert!(out.index.entries.is_empty());
    }

    #[test]
    fn a_read_4_gib_before_the_end_is_a_whole_chunk() {
        const GIB: u64 = 1 << 30;

        let tail = run(b"tail", Some(meta(4, 1)), None, 7).unwrap().index.tail;
        let last = MboxEntry {
            offset: 2 * GIB,
            ..Default::default()
        };
        let index = MboxIndex {
            meta: MboxFileMeta {
                size: 3 * GIB,
                inode: 1,
                ..Default::default()
            },
            tail,
            entries: vec![last],
            ..Default::default()
        };
        let grown = MboxFileMeta {
            size: 6 * GIB,
            inode: 1,
            ..Default::default()
        };

        let path = MboxFsPath::new("mbox");
        let opts = MboxIndexSyncOptions::default();
        let mut reads = Vec::new();
        let result = host(
            mbox_index_sync(IO, &path, Some(index), &opts),
            |ask| match ask {
                Ask::Meta(_) => reply(grown),
                Ask::ReadRange { offset, len, .. } => {
                    reads.push((offset, len));
                    match reads.len() {
                        1 => Reply::Bytes(b"tail".to_vec()),
                        _ => Reply::Fail(io_free::fs::FsError::Interrupted),
                    }
                }
                ask => panic!("unexpected {ask:?}"),
            },
        );
        assert!(result.is_err());
        assert_eq!(reads[1], (2 * GIB, CHUNK_SIZE));
    }

    #[test]
    fn missing_file_and_bad_reply() {
        let err = run(ONE, None, None, 7).unwrap_err();
        assert!(matches!(err, MboxIndexSyncError::NotFound(_)));

        let path = MboxFsPath::new("x");
        let opts = MboxIndexSyncOptions::default();
        let sync = mbox_index_sync(IO, &path, None, &opts);
        let err = host(sync, |_| {
            Reply::Fail(io_free::fs::FsError::PermissionDenied)
        });
        assert!(matches!(err, Err(MboxIndexSyncError::Fs(err)) if err.path.as_str() == "x"));
    }

    /// A file replaced by another program during the scan, on a platform
    /// without inodes: the scan read the old file, then the new one, so the
    /// sync scans the new one again whole instead of keeping a mixed index.
    #[test]
    fn a_file_changed_during_the_scan_rebuilds() {
        let new: Vec<u8> = [TWO, ONE, TWO].concat();
        let mut file: Vec<u8> = [ONE, TWO].concat();
        let mut version = 1;
        let mut reads = 0;

        let path = MboxFsPath::new("mbox");
        let opts = MboxIndexSyncOptions {
            chunk_size: Some(16),
            ..Default::default()
        };
        let sync = mbox_index_sync(IO, &path, None, &opts);
        let out = host(sync, |ask| match ask {
            Ask::Meta(_) => Reply::Meta(io_free::fs::path::FsMeta {
                kind: io_free::fs::path::FsKind::File,
                len: file.len() as u64,
                modified: Some(core::time::Duration::from_secs(version)),
                inode: 0,
            }),
            Ask::ReadRange { offset, len, .. } => {
                let start = (offset as usize).min(file.len());
                let end = (start + len).min(file.len());
                let bytes = file[start..end].to_vec();
                reads += 1;

                if reads == 3 {
                    file = new.clone();
                    version = 2;
                }

                Reply::Bytes(bytes)
            }
            ask => panic!("unexpected {ask:?}"),
        })
        .unwrap();

        let fresh = run(&new, Some(meta(new.len(), 0)), None, 16).unwrap();
        assert_eq!(out.outcome, MboxIndexSyncOutcome::Rebuilt);
        assert_eq!(out.index.entries, fresh.index.entries);
        assert_eq!(out.index.tail, fresh.index.tail);
        assert_eq!(out.index.meta.size, new.len() as u64);
    }

    /// Runs a sync of `file`, stated with `inode`, reading 16 bytes at a
    /// time, `change` called after each read with the read count of the
    /// pass, the file and its inode; gives the result and the stats made.
    fn run_changing(
        mut file: Vec<u8>,
        mut inode: u64,
        index: Option<MboxIndex>,
        mut change: impl FnMut(usize, &mut Vec<u8>, &mut u64),
    ) -> (Result<MboxIndexSyncOutput, MboxIndexSyncError>, usize) {
        let mut stats = 0;
        let mut reads = 0;

        let path = MboxFsPath::new("mbox");
        let opts = MboxIndexSyncOptions {
            chunk_size: Some(16),
            ..Default::default()
        };
        let sync = mbox_index_sync(IO, &path, index, &opts);
        let result = host(sync, |ask| match ask {
            Ask::Meta(_) => {
                stats += 1;
                assert!(stats <= 20, "the sync never stopped scanning");
                reads = 0;
                reply(meta(file.len(), inode))
            }
            Ask::ReadRange { offset, len, .. } => {
                let start = (offset as usize).min(file.len());
                let end = (start + len).min(file.len());
                let bytes = file[start..end].to_vec();
                reads += 1;
                change(reads, &mut file, &mut inode);
                Reply::Bytes(bytes)
            }
            ask => panic!("unexpected {ask:?}"),
        });

        (result, stats)
    }

    /// A file an MTA appends to during the scan: every offset scanned
    /// stays valid, so the sync keeps its index after one pass, and the
    /// next sync resumes from its tail.
    #[test]
    fn growth_during_the_scan_keeps_the_index() {
        let file: Vec<u8> = [ONE, TWO].concat();
        let grown: Vec<u8> = [ONE, TWO, ONE].concat();

        for inode in [0, 1] {
            let (out, stats) = run_changing(file.clone(), inode, None, |reads, file, _| {
                if reads == 2 {
                    file.extend_from_slice(ONE);
                }
            });
            let out = out.unwrap();
            let fresh = run(&file, Some(meta(file.len(), inode)), None, 16).unwrap();
            assert_eq!(stats, 2, "one pass, inode {inode}");
            assert_eq!(out.outcome, MboxIndexSyncOutcome::Rebuilt);
            assert_eq!(out.index, fresh.index);

            let (next, _) = run_changing(grown.clone(), inode, Some(out.index), |_, _, _| {});
            let next = next.unwrap();
            let full = run(&grown, Some(meta(grown.len(), inode)), None, 16).unwrap();
            assert_eq!(next.outcome, MboxIndexSyncOutcome::Resumed);
            assert_eq!(next.index.entries, full.index.entries);
        }
    }

    /// A file replaced during the scan by one holding the same bytes and
    /// more, on another inode: the scan is done again whole.
    #[test]
    fn a_file_replaced_on_another_inode_during_the_scan_rebuilds() {
        let file: Vec<u8> = [ONE, TWO].concat();
        let new: Vec<u8> = [ONE, TWO, TWO].concat();
        let (out, stats) = run_changing(file, 1, None, |reads, file, inode| {
            if reads == 2 && *inode == 1 {
                *file = new.clone();
                *inode = 2;
            }
        });

        let out = out.unwrap();
        let fresh = run(&new, Some(meta(new.len(), 2)), None, 16).unwrap();
        assert_eq!(stats, 3, "two passes");
        assert_eq!(out.index, fresh.index);
    }

    /// A file rewritten in place on every pass of the scan (its stat the
    /// same, its bytes not): the sync gives up after its last pass and
    /// fails, asking for a retry, rather than scan for ever or keep a
    /// mixed index.
    #[test]
    fn a_file_changing_on_every_pass_fails_after_the_last() {
        let (result, stats) = run_changing([ONE, TWO].concat(), 0, None, |reads, file, _| {
            if reads == 1 {
                file.rotate_left(ONE.len());
            }
        });

        assert!(
            matches!(&result, Err(MboxIndexSyncError::Changing(path)) if path.as_str() == "mbox"),
            "{result:?}"
        );
        assert_eq!(stats as u32, 1 + SCAN_PASSES);
    }
}
