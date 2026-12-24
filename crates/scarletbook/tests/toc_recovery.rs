// SPDX-License-Identifier: MIT OR Apache-2.0

//! Recovery of the master TOC from its copies at LSN 520 and 530 (specification 1, 1.5.3):
//! each rule of the choice of a usable copy (item 1: one read of 10 sectors, `SACDMTOC`, a
//! version major number of 0 or 1), the choice (item 2), detection (item 3), the warning
//! (item 4), no usable copy (item 5), and an intact disc read exactly as without recovery.
//!
//! The images hold only their sectors from LSN 500 on (about 100 kB), read through a reader
//! that gives the image's length but has no bytes before them ([`Tail`]): nothing reads
//! below LSN 510. Under Miri each rule runs in the plain format only; the raw formats (the
//! same code path after detection) run without Miri.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::cell::RefCell;
use std::io::{self, Cursor, Read, Seek, SeekFrom};
use std::rc::Rc;

use common::{S, Spec};

/// The first LSN the images of these tests hold.
const FIRST: usize = 500;

/// The simple synthetic image of the tests, from LSN [`FIRST`] on.
fn plain() -> Vec<u8> {
    Spec::simple().build()[FIRST * S..].to_vec()
}

/// A reader of an image stored in `format` of which `data` holds the stored sectors from
/// LSN [`FIRST`] on: the image's length, and an error for a read below them.
struct Tail {
    base: u64,
    data: Vec<u8>,
    pos: u64,
}

fn tail(data: Vec<u8>, format: SectorFormat) -> Tail {
    Tail { base: FIRST as u64 * format.stored_size(), data, pos: 0 }
}

impl Read for Tail {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let Some(at) = self.pos.checked_sub(self.base) else {
            return Err(io::Error::other("read below the sectors the test image holds"));
        };
        let rest = self.data.get(at as usize..).unwrap_or_default();
        let n = rest.len().min(buf.len());
        buf[..n].copy_from_slice(&rest[..n]);
        self.pos += n as u64;
        Ok(n)
    }
}

impl Seek for Tail {
    fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
        let len = self.base + self.data.len() as u64;
        self.pos = match pos {
            SeekFrom::Start(p) => p,
            SeekFrom::End(d) => len.checked_add_signed(d).ok_or_else(|| io::Error::other("seek before 0"))?,
            SeekFrom::Current(d) => {
                self.pos.checked_add_signed(d).ok_or_else(|| io::Error::other("seek before 0"))?
            }
        };
        Ok(self.pos)
    }
}
use scarletbook::{Disc, Error, Image, MASTER_TOC_LSN, SectorFormat, Warning, WarningCode};

/// The sector formats each rule runs in: all three, or the plain one under Miri.
fn formats() -> &'static [SectorFormat] {
    if cfg!(miri) { &[SectorFormat::Plain] } else { &SectorFormat::DETECTION_ORDER }
}

/// `plain` stored in `format`: each 2048-byte sector at `D` in a stored sector of `P` bytes,
/// the other bytes 0xA5.
fn stored(plain: &[u8], format: SectorFormat) -> Vec<u8> {
    if format == SectorFormat::Plain {
        return plain.to_vec();
    }
    let (p, d) = (format.stored_size() as usize, format.data_offset() as usize);
    let mut out = Vec::with_capacity(plain.len() / S * p);
    for sector in plain.chunks_exact(S) {
        let start = out.len();
        out.resize(start + p, 0xA5);
        out[start + d..start + d + S].copy_from_slice(sector);
    }
    out
}

/// The 10 sectors of the master TOC copy at `lsn` of a plain image.
fn copy(img: &mut [u8], lsn: usize) -> &mut [u8] {
    &mut img[(lsn - FIRST) * S..(lsn - FIRST + 10) * S]
}

/// Opens a plain image.
fn open(img: Vec<u8>, recover: bool) -> Result<Disc<Tail>, Error> {
    open_in(img, SectorFormat::Plain, recover)
}

/// Opens an image stored in `format`, detecting the format.
fn open_in(img: Vec<u8>, format: SectorFormat, recover: bool) -> Result<Disc<Tail>, Error> {
    Disc::options().with_toc_recovery(recover).open(tail(img, format))
}

fn copy_used(disc: &Disc<impl Read + Seek>) -> Vec<Option<u32>> {
    disc.warnings().iter().filter(|w| w.code == WarningCode::MasterTocCopyUsed).map(|w| w.lsn).collect()
}

/// A rejection after an I/O error (specification 1, 1.3 item 5): its code and its source,
/// the injected error.
fn rejected_after_io(e: &Error, code: &str) -> bool {
    use std::error::Error as _;
    matches!(e, Error::RejectedAfterIo { .. })
        && e.code() == Some(code)
        && e.class() == scarletbook::ErrorClass::Rejected
        && e.source()
            .and_then(|s| s.downcast_ref::<io::Error>())
            .is_some_and(|io| io.to_string() == "injected failure")
}

fn copies_differ(disc: &Disc<impl Read + Seek>) -> usize {
    disc.warnings().iter().filter(|w| w.code == WarningCode::MasterTocCopiesDiffer).count()
}

/// `plain`, damaged by `damage`, read in each format with recovery: the copy at
/// `expected` is used, with its warning and no `master-toc-copies-differ`; without
/// recovery, `strict` is the outcome.
fn check_recovered(damage: impl Fn(&mut [u8]), expected: u32, strict: impl Fn(&Error) -> bool) {
    let mut plain = plain();
    damage(&mut plain);
    for &format in formats() {
        let img = stored(&plain, format);
        let disc = open_in(img.clone(), format, true).unwrap_or_else(|e| panic!("{format:?}: {e}"));
        assert_eq!(disc.toc().sector_format, format);
        assert_eq!(disc.toc().master_toc_lsn, expected, "{format:?}");
        assert_eq!(copy_used(&disc), [Some(expected)], "{format:?}: reported once, with the copy's LSN");
        assert_eq!(copies_differ(&disc), 0, "{format:?}: not reported with master-toc-copy-used");
        assert_eq!(disc.toc().master.album_catalog_number, "CAT-1");
        assert_eq!(disc.toc().areas.len(), 1);
        let e = open_in(img, format, false)
            .err()
            .unwrap_or_else(|| panic!("{format:?}: accepted without recovery"));
        assert!(strict(&e), "{format:?}: {e:?}");
    }
}

/// Bad signature at LSN 510 (detection finds the format at LSN 520, item 3): copy 2.
#[test]
fn bad_signature_uses_copy_2() {
    check_recovered(
        |img| copy(img, 510)[..8].copy_from_slice(b"SACDXXXX"),
        520,
        |e| matches!(e, Error::NotScarletbook),
    );
}

/// Bad signature at LSN 510 and 520 (detection finds the format at LSN 530): copy 3.
#[test]
fn bad_signatures_use_copy_3() {
    check_recovered(
        |img| {
            copy(img, 510).fill(0);
            copy(img, 520)[..8].fill(0);
        },
        530,
        |e| matches!(e, Error::NotScarletbook),
    );
}

/// Version major 99 at LSN 510, found by detection at LSN 510 as usual: copy 2.
#[test]
fn version_99_uses_copy_2() {
    check_recovered(
        |img| copy(img, 510)[8] = 99,
        520,
        |e| matches!(e, Error::MasterTocVersionUnsupported { major: 99, minor: 20, .. }),
    );
}

/// Version major 2 at LSN 510 and 99 at LSN 520: copy 3.
#[test]
fn version_99_twice_uses_copy_3() {
    check_recovered(
        |img| {
            copy(img, 510)[8] = 2;
            copy(img, 520)[8] = 99;
        },
        530,
        |e| matches!(e, Error::MasterTocVersionUnsupported { major: 2, .. }),
    );
}

/// No usable copy: the error of LSN 510 (item 5), the copies' own errors aside.
#[test]
fn no_usable_copy_gives_the_error_of_510() {
    let base = plain();
    let mut zero = base.clone();
    for lsn in [510, 520, 530] {
        copy(&mut zero, lsn).fill(0);
    }
    let mut version = base.clone();
    copy(&mut version, 510)[8] = 2;
    copy(&mut version, 520)[8] = 3;
    copy(&mut version, 530).fill(0);
    let mut sig_then_version = base;
    copy(&mut sig_then_version, 510)[..8].fill(0);
    copy(&mut sig_then_version, 520)[8] = 7;
    copy(&mut sig_then_version, 530)[..8].fill(0);
    // Under Miri with recovery only: without it, the reads are those of LSN 510 alone.
    let modes: &[bool] = if cfg!(miri) { &[true] } else { &[true, false] };
    for &format in formats() {
        for &recover in modes {
            let what = format!("{format:?}, recovery {recover}");
            let e = open_in(stored(&zero, format), format, recover).err().unwrap();
            assert!(matches!(e, Error::NotScarletbook), "{what}: {e:?}");
            let e = open_in(stored(&version, format), format, recover).err().unwrap();
            assert!(matches!(e, Error::MasterTocVersionUnsupported { major: 2, .. }), "{what}: {e:?}");
            // Detection finds the format at LSN 520, whose copy is not usable: the error is
            // that of LSN 510, which has no signature.
            let e = open_in(stored(&sig_then_version, format), format, recover).err().unwrap();
            assert!(matches!(e, Error::NotScarletbook), "{what}: {e:?}");
        }
    }
}

/// A reader whose bytes `[bad.0, bad.1)` fail with an I/O error.
struct Failing {
    inner: Tail,
    bad: Vec<(u64, u64)>,
}

impl Read for Failing {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let (pos, end) = (self.inner.pos, self.inner.pos + buf.len() as u64);
        if self.bad.iter().any(|&(a, b)| pos < b && end > a) {
            return Err(io::Error::other("injected failure"));
        }
        self.inner.read(buf)
    }
}

impl Seek for Failing {
    fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
        self.inner.seek(pos)
    }
}

/// The bytes of the master TOC copy at `lsn` in `format` after its signature: a read of
/// the 10 sectors fails there, the detection's read of the signature does not.
fn after_signature(lsn: u64, format: SectorFormat) -> (u64, u64) {
    let p = format.stored_size();
    (lsn * p + format.data_offset() + 8, (lsn + 10) * p)
}

/// A read of the 10 sectors that fails (item 1): the next copy; with none, the error of
/// LSN 510; without recovery, the error of LSN 510. The format is chosen, since the failing
/// bytes of one format can hold the signature position of another.
#[test]
fn failed_read_uses_the_next_copy() {
    let plain = plain();
    for &format in formats() {
        let img = stored(&plain, format);
        let reader = |lsns: &[u64]| Failing {
            inner: tail(img.clone(), format),
            bad: lsns.iter().map(|&l| after_signature(l, format)).collect(),
        };
        let open = |lsns: &[u64], recover: bool| {
            Disc::options().with_format(format).with_toc_recovery(recover).open(reader(lsns))
        };
        let disc = open(&[510], true).unwrap();
        assert_eq!((disc.toc().master_toc_lsn, copy_used(&disc)), (520, vec![Some(520)]), "{format:?}");
        let disc = open(&[510, 520], true).unwrap();
        assert_eq!((disc.toc().master_toc_lsn, copy_used(&disc)), (530, vec![Some(530)]), "{format:?}");
        let e = open(&[510, 520, 530], true).err().unwrap();
        assert!(rejected_after_io(&e, "master-toc-truncated"), "{format:?}: {e:?}");
        let e = open(&[510], false).err().unwrap();
        assert!(matches!(e, Error::Io(_)), "{format:?}: {e:?}");
        // LSN 510 usable: a copy whose read fails is neither used nor compared.
        let disc = open(&[520], true).unwrap();
        assert_eq!((disc.toc().master_toc_lsn, copy_used(&disc)), (510, vec![]), "{format:?}");
        assert_eq!(copies_differ(&disc), 0);
    }
}

/// The cases of the corpus README for I/O errors (specification 1, 1.3 item 5), on the
/// small image and with detection: every read of LSN 510 to 519 failing gives copy 2, of 510
/// to 529 copy 3, of 510 to 539 `not-scarletbook` after the I/O error; failing only the
/// 10-sector reads of the three copies, the signatures still read, gives
/// `master-toc-truncated` after it. Without recovery, the
/// first I/O error is returned. The corpus image itself is checked in the conformance tests.
#[test]
fn io_errors_with_detection() {
    let img = plain();
    let lsns = |a: u64, b: u64| (a * S as u64, b * S as u64);
    let reader = |bad: (u64, u64)| Failing { inner: tail(img.clone(), SectorFormat::Plain), bad: vec![bad] };
    let disc = Disc::open(reader(lsns(510, 520))).unwrap();
    assert_eq!((disc.toc().master_toc_lsn, copy_used(&disc)), (520, vec![Some(520)]));
    let disc = Disc::open(reader(lsns(510, 530))).unwrap();
    assert_eq!((disc.toc().master_toc_lsn, copy_used(&disc)), (530, vec![Some(530)]));
    let e = Disc::open(reader(lsns(510, 540))).err().unwrap();
    assert!(rejected_after_io(&e, "not-scarletbook"), "{e:?}");
    // The signature bytes of each copy read; the rest of LSN 510 to 539 does not.
    let only_tocs = Failing {
        inner: tail(img.clone(), SectorFormat::Plain),
        bad: [510, 520, 530].iter().map(|&l| after_signature(l, SectorFormat::Plain)).collect(),
    };
    let e = Disc::open(only_tocs).err().unwrap();
    assert!(rejected_after_io(&e, "master-toc-truncated"), "{e:?}");
    let e = Disc::options().with_toc_recovery(false).open(reader(lsns(510, 520))).err().unwrap();
    assert!(matches!(e, Error::Io(_)), "{e:?}");
}

/// With recovery, a failed read at LSN 510 goes on to the copies whether it is detection's
/// 8-byte signature read or the 10-sector read of the master TOC, with the format detected
/// or chosen; and a failing copy 2 then gives copy 3 (specification 1, 1.3 item 5).
#[test]
fn failed_reads_at_510_go_on_to_the_copies() {
    let img = plain();
    let plain_format = SectorFormat::Plain;
    let reader = |bad: Vec<(u64, u64)>| Failing { inner: tail(img.clone(), plain_format), bad };
    let sig = (510 * S as u64, 510 * S as u64 + 8);
    let toc = |lsn| after_signature(lsn, plain_format);
    // The signature read: detection goes on to LSN 520, whose copy is then used (the
    // 10-sector read at 510 covers the signature, so it fails too).
    let disc = Disc::open(reader(vec![sig])).unwrap();
    assert_eq!((disc.toc().master_toc_lsn, copy_used(&disc)), (520, vec![Some(520)]));
    // The 10-sector read only, detected and chosen.
    for chosen in [false, true] {
        let mut options = Disc::options();
        if chosen {
            options = options.with_format(plain_format);
        }
        let disc = options.clone().open(reader(vec![toc(510)])).unwrap();
        assert_eq!((disc.toc().master_toc_lsn, copy_used(&disc)), (520, vec![Some(520)]), "chosen {chosen}");
        let disc = options.open(reader(vec![toc(510), toc(520)])).unwrap();
        assert_eq!((disc.toc().master_toc_lsn, copy_used(&disc)), (530, vec![Some(530)]), "chosen {chosen}");
    }
    // Without recovery, the first I/O error, from either read.
    for bad in [sig, toc(510)] {
        let e = Disc::options().with_toc_recovery(false).open(reader(vec![bad])).err().unwrap();
        assert!(matches!(e, Error::Io(_)), "{e:?}");
    }
}

/// An image that ends inside the master TOC at LSN 510 has no copies: rejected in both
/// modes with `master-toc-truncated`.
#[test]
fn truncated_master_toc() {
    let mut img = plain();
    img.truncate((515 - FIRST) * S);
    for recover in [true, false] {
        let e = open(img.clone(), recover).err().unwrap();
        assert!(matches!(e, Error::MasterTocTruncated), "{e:?}");
    }
}

/// Raw 2064-byte sectors whose user data at LSN 510 to 519 is zero: the format is found
/// from the signature at LSN 520 (item 3). The same as `recovery-master-2064` of the corpus,
/// on a small image.
#[test]
fn raw_2064_found_at_520() {
    let mut plain = plain();
    copy(&mut plain, 510).fill(0);
    let img = stored(&plain, SectorFormat::Raw2064);
    let image = Image::options().open(tail(img.clone(), SectorFormat::Raw2064)).unwrap();
    assert_eq!(image.format(), SectorFormat::Raw2064);
    assert!(matches!(
        Image::options().with_toc_recovery(false).open(tail(img.clone(), SectorFormat::Raw2064)),
        Err(Error::NotScarletbook)
    ));
    let disc = Disc::from_image(image).unwrap();
    assert_eq!((disc.toc().sector_format, disc.toc().master_toc_lsn), (SectorFormat::Raw2064, 520));
    assert_eq!(disc.toc().sectors, (FIRST + img.len() / 2064) as u64);
}

/// A format chosen by the caller: no detection, the same choice of copy.
#[test]
fn chosen_format_uses_a_copy() {
    let mut plain = plain();
    copy(&mut plain, 510)[..8].fill(0);
    let disc = Disc::options()
        .with_format(SectorFormat::Plain)
        .open(tail(plain.clone(), SectorFormat::Plain))
        .unwrap();
    assert_eq!(copy_used(&disc), [Some(520)]);
    let strict = Disc::options().with_format(SectorFormat::Plain).with_toc_recovery(false);
    assert!(matches!(strict.open(tail(plain, SectorFormat::Plain)), Err(Error::NotScarletbook)));
}

/// LSN 510 usable: used, whatever the copies hold (item 2); compared as before.
#[test]
fn first_usable_copy_is_used() {
    let mut img = plain();
    copy(&mut img, 520).fill(0);
    copy(&mut img, 530).fill(0);
    let disc = open(img, true).unwrap();
    assert_eq!((disc.toc().master_toc_lsn, copy_used(&disc)), (MASTER_TOC_LSN, vec![]));
    assert_eq!(copies_differ(&disc), 1);
}

/// The chosen copy is read as it stands, all 10 sectors from it (items 1 and 2): its own
/// catalog number, text and manufacturer sector, none of them from another copy.
#[test]
fn chosen_copy_is_read_as_it_stands() {
    let mut img = plain();
    copy(&mut img, 510)[8] = 99;
    let c2 = copy(&mut img, 520);
    c2[24..29].copy_from_slice(b"CAT-2");
    c2[S + 48..S + 58].copy_from_slice(b"Copy two\0\0");
    c2[9 * S..9 * S + 8].fill(0);
    let disc = open(img, true).unwrap();
    let master = &disc.toc().master;
    assert_eq!(master.album_catalog_number, "CAT-2");
    assert_eq!(master.text.album_title.as_deref(), Some("Copy two"));
    assert_eq!(master.manufacturer, None);
    let mut codes: Vec<WarningCode> = disc.warnings().iter().map(|w| w.code).collect();
    codes.sort();
    assert_eq!(codes, [WarningCode::ManufacturerMissing, WarningCode::MasterTocCopyUsed]);
}

/// The warning: the copy's LSN, no slot or track, once.
#[test]
fn the_warning() {
    let mut img = plain();
    copy(&mut img, 510).fill(0);
    let disc = open(img, true).unwrap();
    let w: Vec<&Warning> =
        disc.warnings().iter().filter(|w| w.code == WarningCode::MasterTocCopyUsed).collect();
    assert_eq!(w.len(), 1);
    assert_eq!((w[0].slot, w[0].track, w[0].lsn), (None, None, Some(520)));
    assert_eq!(w[0].code.code(), "master-toc-copy-used");
    assert_eq!(w[0].to_string(), "master-toc-copy-used (LSN 520)");
}

/// The check of another reader of the image ([`Disc::share`]) digests the master TOC copy
/// the parse used, not LSN 510.
#[test]
fn share_checks_the_copy_used() {
    let mut img = plain();
    copy(&mut img, 510).fill(0);
    let disc = open(img.clone(), true).unwrap();
    assert_eq!(disc.toc().master_toc_lsn, 520);
    assert!(disc.share(tail(img.clone(), SectorFormat::Plain)).is_ok());
    let mut other = img.clone();
    copy(&mut other, 520)[24] = b'D';
    assert!(matches!(disc.share(tail(other, SectorFormat::Plain)), Err(Error::InvalidArgument(_))));
    // LSN 510 was not used: a change there alone is not seen.
    let mut first = img;
    copy(&mut first, 510)[100] = 1;
    assert!(disc.share(tail(first, SectorFormat::Plain)).is_ok());
}

/// Every seek and read a reader is asked for: `(true, position)` for a seek, `(false,
/// length)` for a read.
type Trace = Rc<RefCell<Vec<(bool, u64)>>>;

struct Traced<R> {
    inner: R,
    trace: Trace,
}

impl<R: Read> Read for Traced<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.trace.borrow_mut().push((false, buf.len() as u64));
        self.inner.read(buf)
    }
}

impl<R: Seek> Seek for Traced<R> {
    fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
        let at = self.inner.seek(pos)?;
        self.trace.borrow_mut().push((true, at));
        Ok(at)
    }
}

/// The reads and seeks of opening the image `reader` reads with recovery on or off.
fn open_trace<R: Read + Seek>(reader: R, recover: bool) -> Vec<(bool, u64)> {
    let trace = Trace::default();
    let reader = Traced { inner: reader, trace: Rc::clone(&trace) };
    let disc = Disc::options().with_toc_recovery(recover).open(reader).unwrap();
    assert_eq!(disc.toc().master_toc_lsn, MASTER_TOC_LSN);
    assert!(copy_used(&disc).is_empty());
    drop(disc);
    Rc::try_unwrap(trace).unwrap().into_inner()
}

/// An intact disc is read with exactly the same reads with recovery as without (#546),
/// including the copy comparison of 1.5.1 item 3, which always reads LSN 520 and 530.
#[test]
fn intact_disc_reads_the_same() {
    let img = plain();
    for &format in formats() {
        let img = stored(&img, format);
        let on = open_trace(tail(img.clone(), format), true);
        assert_eq!(on, open_trace(tail(img, format), false), "{format:?}");
        // LSN 510 and the two copies, compared: one 10-sector read each.
        let ten = 10 * format.stored_size();
        assert_eq!(on.iter().filter(|&&(seek, n)| !seek && n == ten).count(), 3, "{format:?}: {on:?}");
    }
}

/// [`intact_disc_reads_the_same`] on intact corpus images, plain and raw.
#[test]
#[cfg_attr(miri, ignore = "reads whole corpus images; intact_disc_reads_the_same covers the reads")]
fn intact_corpus_images_read_the_same() {
    let dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../corpus/images");
    for id in ["full-text", "dsd-stereo-mch-2064", "layout-2054", "recovery-master-first-usable"] {
        let img = std::fs::read(dir.join(format!("{id}.iso"))).unwrap();
        assert_eq!(open_trace(Cursor::new(&img), true), open_trace(Cursor::new(&img), false), "{id}");
    }
}

// Area TOCs (specification 3, 3.2.1): TOC-2 used for a TOC-1 that is read but has no valid
// signature, and an I/O error on an area TOC read counted as missing sectors
// (specification 1, 1.3 item 5), both only with recovery.

use common::{AREA_TOC_LSN, AREA_TOC_SECTORS};
use scarletbook::{AreaKind, Slot};

const TWO: Slot = Slot::TwoChannel;
const MCH: Slot = Slot::Multichannel;

/// The area TOC sectors at `lsn` of an image from LSN [`FIRST`] on.
fn area_toc(img: &mut [u8], lsn: usize) -> &mut [u8] {
    &mut img[(lsn - FIRST) * S..(lsn - FIRST + AREA_TOC_SECTORS) * S]
}

/// Writes the u32 `v` at `at` of all three master TOC copies.
fn put_master32(img: &mut [u8], at: usize, v: u32) {
    for lsn in [510, 520, 530] {
        let o = (lsn - FIRST) * S + at;
        img[o..o + 4].copy_from_slice(&v.to_be_bytes());
    }
}

/// An image whose 2-channel slot has TOC-1 at [`AREA_TOC_LSN`] and an identical TOC-2 at
/// the returned `.1`, and whose multichannel slot has an identical TOC-1 of its own at `.2`
/// (no TOC-2), so that the disc keeps an area when the 2-channel one is skipped. The
/// multichannel slot's area is 2-channel too (specification 3, 3.1 item 3).
fn two_slots() -> (Vec<u8>, usize, usize) {
    let mut img = plain();
    let toc = area_toc(&mut img, AREA_TOC_LSN).to_vec();
    let toc2 = FIRST + img.len() / S;
    img.extend_from_slice(&toc);
    let other = toc2 + AREA_TOC_SECTORS;
    img.extend_from_slice(&toc);
    put_master32(&mut img, 68, toc2 as u32);
    put_master32(&mut img, 72, other as u32);
    for lsn in [510, 520, 530] {
        let o = (lsn - FIRST) * S + 86;
        img[o..o + 2].copy_from_slice(&(AREA_TOC_SECTORS as u16).to_be_bytes());
    }
    (img, toc2, other)
}

/// The warnings of a slot, sorted.
fn slot_warnings(disc: &Disc<impl Read + Seek>, slot: Slot) -> Vec<WarningCode> {
    let mut v: Vec<WarningCode> =
        disc.warnings().iter().filter(|w| w.slot == Some(slot)).map(|w| w.code).collect();
    v.sort();
    v
}

fn sorted(mut v: Vec<WarningCode>) -> Vec<WarningCode> {
    v.sort();
    v
}

/// Item 1 and 2: TOC-1 without a valid signature, TOC-2 with one: TOC-2 is used, read as
/// it stands (its own kind), its LSN reported, with `area-toc2-used` and
/// `area-toc-copies-differ` and not `area-signature-invalid`. Without recovery the area is
/// skipped for its signature.
#[test]
fn toc1_bad_signature_uses_toc2() {
    let (mut base, toc2, _) = two_slots();
    // The 2-channel slot's TOC-2 is a multichannel TOC: the kind shows which copy is read.
    area_toc(&mut base, toc2)[..8].copy_from_slice(b"MULCHTOC");
    // A zeroed signature and, not under Miri (the same path), a signature one byte off.
    let damages: &[&[u8]] = if cfg!(miri) { &[&[0; 8]] } else { &[&[0; 8], b"TWOCHTOd"] };
    for &damage in damages {
        let mut plain = base.clone();
        area_toc(&mut plain, AREA_TOC_LSN)[..8].copy_from_slice(damage);
        for &format in formats() {
            let img = stored(&plain, format);
            let disc = open_in(img.clone(), format, true).unwrap_or_else(|e| panic!("{format:?}: {e}"));
            let area = disc.toc().area(TWO).unwrap();
            assert_eq!(
                (area.toc_lsn, area.kind, area.tracks.len()),
                (toc2 as u32, AreaKind::Multichannel, 2)
            );
            assert_eq!(
                slot_warnings(&disc, TWO),
                sorted(vec![WarningCode::AreaTocCopiesDiffer, WarningCode::AreaToc2Used]),
                "{format:?}"
            );
            let w: Vec<&Warning> =
                disc.warnings().iter().filter(|w| w.code == WarningCode::AreaToc2Used).collect();
            assert_eq!((w.len(), w[0].slot, w[0].track, w[0].lsn), (1, Some(TWO), None, None));
            assert_eq!(w[0].code.code(), "area-toc2-used");
            assert_eq!(disc.toc().master_toc_lsn, MASTER_TOC_LSN);
            // The share check digests the copy used (share_checks_the_copy_used runs it under
            // Miri).
            if !cfg!(miri) {
                assert!(disc.share(tail(img.clone(), format)).is_ok(), "{format:?}");
            }
            let strict = open_in(img, format, false).unwrap();
            assert!(strict.toc().area(TWO).is_none(), "{format:?}");
            assert_eq!(
                slot_warnings(&strict, TWO),
                sorted(vec![WarningCode::AreaSignatureInvalid, WarningCode::AreaTocCopiesDiffer]),
                "{format:?}"
            );
        }
    }
}

/// Only one area, recovered: the disc opens with recovery, and is rejected with
/// `no-audio-areas` without it.
#[test]
fn only_area_recovered_from_toc2() {
    let (mut img, toc2, _) = two_slots();
    put_master32(&mut img, 72, 0);
    area_toc(&mut img, AREA_TOC_LSN)[..8].fill(0);
    let disc = open(img.clone(), true).unwrap();
    assert_eq!(disc.toc().areas.len(), 1);
    assert_eq!(disc.toc().areas[0].toc_lsn, toc2 as u32);
    assert!(matches!(open(img, false).err().unwrap(), Error::NoAudioAreas));
}

/// Item 3: a TOC-1 with a valid signature is used whatever the later checks find (here a
/// missing track list, a reversed audio range, a malformed `SACD_IGL`), with or without
/// recovery: the area is skipped as before, though TOC-2 is intact.
#[test]
fn valid_toc1_with_later_damage_is_used() {
    type Damage = fn(&mut [u8]);
    let all: [(Damage, WarningCode); 3] = [
        (|z| z[4 * S..4 * S + 8].fill(0), WarningCode::AreaTrackListMissing),
        (|z| z[76..80].fill(0), WarningCode::AreaAudioRangeReversed),
        (
            |z| {
                // TRL1 and TRL2 in sectors 2 and 3, SACD_IGL in the last sector: its 2
                // sectors extend past the TOC.
                let (trl1, trl2) = (z[4 * S..5 * S].to_vec(), z[5 * S..6 * S].to_vec());
                z[2 * S..3 * S].copy_from_slice(&trl1);
                z[3 * S..4 * S].copy_from_slice(&trl2);
                z.copy_within(S..2 * S, 4 * S);
                z[5 * S..6 * S].fill(0);
                z[5 * S..5 * S + 8].copy_from_slice(b"SACD_IGL");
            },
            WarningCode::AreaTocMalformed,
        ),
    ];
    let cases: &[(Damage, WarningCode)] = if cfg!(miri) { &all[..1] } else { &all };
    let (base, _, _) = two_slots();
    for &(damage, code) in cases {
        let mut img = base.clone();
        damage(area_toc(&mut img, AREA_TOC_LSN));
        for recover in [true, false] {
            let disc = open(img.clone(), recover).unwrap();
            assert!(disc.toc().area(TWO).is_none(), "{code:?}, recovery {recover}");
            assert_eq!(
                slot_warnings(&disc, TWO),
                sorted(vec![code, WarningCode::AreaTocCopiesDiffer]),
                "recovery {recover}"
            );
        }
    }
}

/// Item 4: TOC-2 not set, out of the image, or without a valid signature either: TOC-1 is
/// skipped for its signature as without recovery.
#[test]
fn toc2_unset_unreadable_or_invalid() {
    let (base, toc2, _) = two_slots();
    let mut unset = base.clone();
    put_master32(&mut unset, 68, 0);
    let mut past_end = base.clone();
    put_master32(&mut past_end, 68, 0x7FFF_0000);
    let mut invalid = base;
    area_toc(&mut invalid, toc2)[..8].copy_from_slice(b"TWOCHTOX");
    let s = WarningCode::AreaSignatureInvalid;
    let cases = [
        (unset, vec![s]),
        (past_end, vec![s, WarningCode::AreaToc2Unreadable]),
        (invalid, vec![s, WarningCode::AreaTocCopiesDiffer]),
    ];
    for (mut img, want) in cases {
        area_toc(&mut img, AREA_TOC_LSN)[..8].fill(0);
        for recover in [true, false] {
            let disc = open(img.clone(), recover).unwrap();
            assert!(disc.toc().area(TWO).is_none());
            assert_eq!(slot_warnings(&disc, TWO), sorted(want.clone()), "recovery {recover}");
            assert!(disc.warnings().iter().all(|w| w.code != WarningCode::AreaToc2Used));
        }
    }
}

/// Opens `img` with the area TOC sectors at each LSN of `lsns` failing with an I/O error.
fn open_failing(img: &[u8], lsns: &[usize], recover: bool) -> Result<Disc<Failing>, Error> {
    let bad = lsns.iter().map(|&l| ((l * S) as u64, ((l + AREA_TOC_SECTORS) * S) as u64)).collect();
    let reader = Failing { inner: tail(img.to_vec(), SectorFormat::Plain), bad };
    Disc::options().with_toc_recovery(recover).open(reader)
}

/// An I/O error on TOC-1 with a good TOC-2: TOC-2 is used, with `area-toc1-unreadable`
/// (3.2 item 4, not 3.2.1).
#[test]
fn io_error_on_toc1_uses_toc2() {
    let (img, toc2, _) = two_slots();
    let disc = open_failing(&img, &[AREA_TOC_LSN], true).unwrap();
    assert_eq!(disc.toc().area(TWO).unwrap().toc_lsn, toc2 as u32);
    assert_eq!(slot_warnings(&disc, TWO), [WarningCode::AreaToc1Unreadable]);
    assert!(matches!(open_failing(&img, &[AREA_TOC_LSN], false).err().unwrap(), Error::Io(_)));
}

/// An I/O error on TOC-2 with a TOC-1 without a valid signature: TOC-2 cannot be read
/// (3.2.1 item 4), so the area is skipped, with `area-signature-invalid` and
/// `area-toc2-unreadable`.
#[test]
fn io_error_on_toc2_skips_a_bad_toc1() {
    let (mut img, toc2, _) = two_slots();
    area_toc(&mut img, AREA_TOC_LSN)[..8].fill(0);
    let disc = open_failing(&img, &[toc2], true).unwrap();
    assert!(disc.toc().area(TWO).is_none());
    assert!(disc.toc().area(MCH).is_some());
    assert_eq!(
        slot_warnings(&disc, TWO),
        sorted(vec![WarningCode::AreaSignatureInvalid, WarningCode::AreaToc2Unreadable])
    );
    assert!(matches!(open_failing(&img, &[toc2], false).err().unwrap(), Error::Io(_)));
}

/// I/O errors on every area TOC read: the image is rejected with `no-audio-areas` and the
/// I/O error ([`Error::RejectedAfterIo`]), so that a caller can tell a failure that may be
/// temporary from a damaged image (specification 1, 1.3 item 5). Without recovery: the I/O
/// error at once.
#[test]
fn io_errors_on_every_area_give_the_io_error() {
    use std::error::Error as _;
    let after_io = |e: &Error| {
        e.code() == Some("no-audio-areas")
            && matches!(e, Error::RejectedAfterIo { rejection, .. } if matches!(**rejection, Error::NoAudioAreas))
            && e.source().is_some_and(|s| s.to_string() == "injected failure")
    };
    let (img, toc2, other) = two_slots();
    let lsns = [AREA_TOC_LSN, toc2, other];
    let e = open_failing(&img, &lsns, true).err().unwrap();
    assert!(after_io(&e), "{e:?}");
    assert_eq!(e.class(), scarletbook::ErrorClass::Rejected);
    let e = open_failing(&img, &lsns, false).err().unwrap();
    assert!(matches!(&e, Error::Io(io) if io.to_string() == "injected failure"), "{e:?}");
    // Every area skipped, one of them after an I/O error: still with the I/O error.
    let mut one = img.clone();
    area_toc(&mut one, AREA_TOC_LSN)[..8].fill(0);
    area_toc(&mut one, toc2)[..8].fill(0);
    let e = open_failing(&one, &[other], true).err().unwrap();
    assert!(after_io(&e), "{e:?}");
    // No I/O error: no-audio-areas alone.
    area_toc(&mut one, other)[..8].fill(0);
    assert!(matches!(open_failing(&one, &[], true).err().unwrap(), Error::NoAudioAreas));
}

/// An intact disc with a TOC-2 is read with exactly the same reads with recovery as
/// without (#546): TOC-1 and TOC-2 of each slot are read once either way.
#[test]
#[cfg_attr(miri, ignore = "traces two opens; intact_disc_reads_the_same runs the same open under Miri")]
fn intact_disc_with_toc2_reads_the_same() {
    let (img, _, _) = two_slots();
    for &format in formats() {
        let img = stored(&img, format);
        let on = open_trace(tail(img.clone(), format), true);
        assert_eq!(on, open_trace(tail(img, format), false), "{format:?}");
        // TOC-1 and TOC-2 of the 2-channel slot, TOC-1 of the multichannel slot.
        let six = AREA_TOC_SECTORS as u64 * format.stored_size();
        assert_eq!(on.iter().filter(|&&(seek, n)| !seek && n == six).count(), 3, "{format:?}: {on:?}");
    }
}
