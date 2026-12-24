// SPDX-License-Identifier: MIT OR Apache-2.0

//! I/O errors during TOC recovery (specification 1, 1.3 item 5 and 1.5.3; corpus README,
//! "Recovery manifest"): an image file cannot hold one, so a reader makes chosen reads of
//! `full-text` fail, and the outcome is compared with the recovery manifest's entries.

use std::io::{self, Cursor, Read, Seek, SeekFrom};

use scarletbook::{Disc, Error, ErrorClass};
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

/// Opens `reader` and compares it with `expected`, rejections by code, as for an image file.
fn check(reader: Failing, expected: &Value, what: &str) {
    let report = check_opened(Disc::open(reader), expected);
    assert!(report.failures.is_empty(), "{what}: {:?}", report.failures);
}

/// The I/O error a rejection keeps visible: its source, the injected error.
fn source_is_injected(e: &Error) -> bool {
    use std::error::Error as _;
    e.source()
        .and_then(|s| s.downcast_ref::<io::Error>())
        .is_some_and(scarletbook::read_at::is_unreadable_error)
}

/// The corpus README's four cases. Failing LSN 510 to 519 gives `recovery-master-copy-2`,
/// 510 to 529 `recovery-master-copy-3`, and 510 to 539 `recovery-master-none`
/// (`not-scarletbook`), with the I/O error visible; failing only the 10-sector reads (the
/// signature at 510 still reads) gives the first two the same, and the third
/// `master-toc-truncated`, with the I/O error visible.
#[test]
fn failed_reads_as_the_corpus_cases() {
    let truncated = serde_json::json!({"outcome": "reject", "error": "master-toc-truncated", "warnings": []});
    for min_len in [0, 8] {
        let what = |id: &str| format!("{id}, min_len {min_len}");
        check(full_text((510, 520), min_len), &expected("recovery-master-copy-2"), &what("copy 2"));
        check(full_text((510, 530), min_len), &expected("recovery-master-copy-3"), &what("copy 3"));
        let none = if min_len == 0 { expected("recovery-master-none") } else { truncated.clone() };
        check(full_text((510, 540), min_len), &none, &what("none"));
        // The rejection keeps the I/O error visible: its source.
        let e = Disc::open(full_text((510, 540), min_len)).err().unwrap();
        assert!(matches!(e, Error::RejectedAfterIo { .. }), "min_len {min_len}: {e:?}");
        assert_eq!(e.class(), ErrorClass::Rejected, "min_len {min_len}");
        assert!(source_is_injected(&e), "min_len {min_len}: {e:?}");
        assert!(e.to_string().contains("read error"), "{e}");
    }
    // Without recovery the first I/O error is returned, as `Error::Io`.
    let e = Disc::options().with_toc_recovery(false).open(full_text((510, 520), 0)).err().unwrap();
    assert!(matches!(e, Error::Io(_)), "{e:?}");
}
