// SPDX-License-Identifier: MIT OR Apache-2.0

//! I/O errors during TOC recovery (specification 1, 1.3 item 5 and 1.5.3; corpus README,
//! "Recovery manifest"): an image file cannot hold one, so a reader makes chosen reads of
//! `full-text` fail, and the outcome is compared with the recovery manifest's entries.

use std::io::{self, Cursor, Read, Seek, SeekFrom};

use scarletbook::{Disc, Error};
use scarletbook_conformance::{check_opened, corpus_dir, load_manifest};
use serde_json::Value;

const S: u64 = 2048;

/// `full-text` (plain), whose reads fail with an I/O error when they touch LSN
/// `[bad.0, bad.1)` and are longer than `min_len` bytes.
struct Failing {
    inner: Cursor<Vec<u8>>,
    bad: (u64, u64),
    min_len: usize,
}

impl Read for Failing {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let (pos, end) = (self.inner.position(), self.inner.position() + buf.len() as u64);
        if buf.len() > self.min_len && pos < self.bad.1 * S && end > self.bad.0 * S {
            return Err(scarletbook::read_at::unreadable_error());
        }
        self.inner.read(buf)
    }
}

impl Seek for Failing {
    fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
        self.inner.seek(pos)
    }
}

fn full_text(bad: (u64, u64), min_len: usize) -> Failing {
    let bytes = std::fs::read(corpus_dir().join("images/full-text.iso")).unwrap();
    Failing { inner: Cursor::new(bytes), bad, min_len }
}

fn expected(id: &str) -> Value {
    let cases = load_manifest(&corpus_dir(), "recovery-manifest.json").unwrap();
    cases.into_iter().find(|c| c["id"] == id).unwrap()["expected"].clone()
}

fn check(reader: Failing, id: &str) {
    let report = check_opened(Disc::open(reader), &expected(id));
    assert!(report.failures.is_empty(), "as {id}: {:?}", report.failures);
    assert!(report.tracks_compared > 0, "as {id}: no audio compared");
}

/// Failing LSN 510 to 519 gives `recovery-master-copy-2`, 510 to 529
/// `recovery-master-copy-3`; failing only the 10-sector reads of LSN 510 (the signature
/// still reads) gives the same.
#[test]
fn failed_reads_recover_as_the_corpus_cases() {
    check(full_text((510, 520), 0), "recovery-master-copy-2");
    check(full_text((510, 530), 0), "recovery-master-copy-3");
    check(full_text((510, 520), 8), "recovery-master-copy-2");
    check(full_text((510, 530), 8), "recovery-master-copy-3");
}

/// No usable copy after an I/O error: rejected with the I/O error visible (`Error::Io`),
/// where the corpus entries give `not-scarletbook` (every read of LSN 510 to 539 fails) and
/// `master-toc-truncated` (only the 10-sector reads fail).
#[test]
fn failed_reads_keep_the_io_error_visible() {
    for min_len in [0, 8] {
        let e = Disc::open(full_text((510, 540), min_len)).err().unwrap();
        assert!(matches!(e, Error::Io(_)), "min_len {min_len}: {e:?}");
        assert!(scarletbook::read_at::is_unreadable_error(match &e {
            Error::Io(io) => io,
            _ => unreachable!(),
        }));
    }
    // Without recovery the first I/O error is returned too.
    let e = Disc::options().with_toc_recovery(false).open(full_text((510, 520), 0)).err().unwrap();
    assert!(matches!(e, Error::Io(_)), "{e:?}");
}
