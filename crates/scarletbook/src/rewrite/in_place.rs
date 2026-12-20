// SPDX-License-Identifier: MIT OR Apache-2.0

//! Applying a text rewrite plan in place, with an undo record, and restoring an image from
//! that record (specification 9, 9.9 item 4). See [Applying in
//! place](TextRewritePlan#applying-in-place).

use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufReader, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use super::apply::{TempFile, area_copy_issues, temp_name};
use super::{TextRewriteFailure, TextRewritePlan, VerifyProblem, list};
use crate::Disc;
use crate::error::Error;
use crate::image::{MASTER_TOC_LSN, SECTOR_SIZE, SectorFormat};

/// How [`TextRewritePlan::apply_in_place`] writes its undo record: [`InPlaceOptions::new`],
/// then what differs from the default.
#[derive(Clone, Debug, Default)]
pub struct InPlaceOptions {
    undo_path: Option<PathBuf>,
}

impl InPlaceOptions {
    /// The default: the undo record is written next to the image, at
    /// [`InPlaceOptions::default_undo_path`].
    pub fn new() -> Self {
        Self::default()
    }

    /// Where the undo record is written. No file may exist there
    /// ([`TextRewriteFailure::UndoRecordExists`]). It should be on storage that survives
    /// what the record guards against, such as the image's own file system.
    pub fn with_undo_path(mut self, path: impl Into<PathBuf>) -> Self {
        self.undo_path = Some(path.into());
        self
    }

    /// The undo record's default path for `image`: the image's path with `.sbundo`
    /// appended, as `disc.iso.sbundo` for `disc.iso`.
    pub fn default_undo_path(image: impl AsRef<Path>) -> PathBuf {
        let mut path = image.as_ref().as_os_str().to_owned();
        path.push(".sbundo");
        PathBuf::from(path)
    }
}

/// Why a file is not an undo record that [`restore_from_undo`] can use
/// ([`TextRewriteFailure::UndoRecordInvalid`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum UndoRecordProblem {
    /// The file does not start as an undo record does.
    NotAnUndoRecord,
    /// The record's format version is not one this library reads.
    #[non_exhaustive]
    VersionUnsupported {
        /// The version found.
        version: u32,
    },
    /// The record is truncated, too long, inconsistent, or its checksum does not match.
    Damaged,
}

impl fmt::Display for UndoRecordProblem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            UndoRecordProblem::NotAnUndoRecord => write!(f, "not a text rewrite undo record"),
            UndoRecordProblem::VersionUnsupported { version } => write!(f, "undo record version {version}"),
            UndoRecordProblem::Damaged => write!(f, "the undo record is damaged"),
        }
    }
}

/// What made an in-place rewrite fail after it had started writing to the image
/// ([`TextRewriteFailure::RolledBack`], [`TextRewriteFailure::RollbackFailed`]).
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum InPlaceCause {
    /// Writing, syncing or re-reading the image failed: the I/O error, as text.
    Io(String),
    /// The rewritten image failed its verify (specification 9, 9.9 item 5).
    VerifyFailed(Vec<VerifyProblem>),
}

impl fmt::Display for InPlaceCause {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            InPlaceCause::Io(e) => write!(f, "{e}"),
            InPlaceCause::VerifyFailed(problems) => write!(f, "its verify failed: {}", list(problems.iter())),
        }
    }
}

/// The undo record format's first 8 bytes.
const MAGIC: &[u8; 8] = b"SBTXUNDO";
/// The undo record format version written.
const VERSION: u32 = 1;
/// The header: magic, version, format, image length, counts and the two digests.
const HEADER: usize = 48;
/// One context range: first LSN, sector count.
const RANGE: usize = 16;
/// One sector: LSN, original bytes, written bytes.
const ENTRY: usize = 8 + 2 * SECTOR_SIZE;
/// The most sectors a record holds. A plan writes at most 11 (3 master TOC copies, and two
/// copies each of two areas' text and track text).
const MAX_SECTORS: usize = 64;
/// The most context ranges: the master TOC copies, and two copies per area slot.
const MAX_RANGES: usize = 8;
/// The longest record.
const MAX_LEN: usize = HEADER + MAX_RANGES * RANGE + MAX_SECTORS * ENTRY + 8;

/// FNV-1a (64-bit), as the seek index format uses it.
fn fnv(h: u64, bytes: &[u8]) -> u64 {
    bytes.iter().fold(h, |h, &b| (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3))
}

const FNV_START: u64 = 0xcbf2_9ce4_8422_2325;

/// An undo record (version 1): what an in-place rewrite overwrites, and enough of the
/// image around it to recognise the image again. The format is in [The undo
/// record](TextRewritePlan#the-undo-record).
#[derive(Clone, Debug, PartialEq, Eq)]
struct UndoRecord {
    format: SectorFormat,
    image_len: u64,
    /// `(first LSN, sector count)`.
    context: Vec<(u64, u64)>,
    context_digest: u64,
    /// `(LSN, original, written)`, by increasing LSN.
    sectors: Vec<(u64, Vec<u8>, Vec<u8>)>,
}

impl UndoRecord {
    /// The record of `plan` for `image`, read from the image: the sectors the plan writes
    /// must already have been compared with the plan. It refuses an image whose verify is
    /// certain to fail ([`TextRewriteFailure::TocCopiesDiffer`]).
    fn of<R: Read + Seek>(plan: &TextRewritePlan, image: &mut R) -> Result<Self, Error> {
        let sectors: Vec<(u64, Vec<u8>, Vec<u8>)> =
            plan.sector_writes().map(|w| (w.lsn, w.original.to_vec(), w.data.to_vec())).collect();
        // Every TOC copy the reader finds, master and area: where any other text edit, by
        // anyone, would show.
        let mut context = vec![(u64::from(MASTER_TOC_LSN), 30)];
        {
            let mut disc = Disc::options().with_format(plan.format).open(&mut *image)?;
            // The copies the verify compares (9.9 item 5): if one differs, the verify is
            // certain to fail, so nothing is written (TODO(sacd-spec#60)).
            let copies = area_copy_issues(&mut disc)?;
            if !copies.is_empty() {
                return Err(TextRewriteFailure::TocCopiesDiffer { copies }.into());
            }
            let toc = disc.toc();
            for a in &toc.areas {
                let ptr = toc.master.pointer(a.slot);
                for lsn in [ptr.toc1_lsn, ptr.toc2_lsn] {
                    if lsn != 0 {
                        context.push((u64::from(lsn), u64::from(ptr.toc_sectors)));
                    }
                }
            }
        }
        let mut record = UndoRecord {
            format: plan.format,
            image_len: plan.image_len,
            context,
            context_digest: 0,
            sectors,
        };
        record.context_digest = record.context_digest(image)?;
        Ok(record)
    }

    fn offset(&self, lsn: u64) -> u64 {
        lsn.saturating_mul(self.format.stored_size()).saturating_add(self.format.data_offset())
    }

    /// FNV-1a of the stored bytes of every context sector that the record does not hold,
    /// range by range; an unreadable sector counts as its LSN's 8 bytes alone.
    fn context_digest<R: Read + Seek>(&self, image: &mut R) -> Result<u64, Error> {
        let p = self.format.stored_size();
        let mut buf = vec![0u8; usize::try_from(p).unwrap_or(SECTOR_SIZE)];
        let mut h = FNV_START;
        for &(first, count) in &self.context {
            for lsn in first..first.saturating_add(count) {
                if self.sectors.iter().any(|s| s.0 == lsn) {
                    continue;
                }
                h = fnv(h, &lsn.to_le_bytes());
                image.seek(SeekFrom::Start(lsn.saturating_mul(p)))?;
                match image.read_exact(&mut buf) {
                    Ok(()) => h = fnv(h, &buf),
                    Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => {}
                    Err(e) => return Err(e.into()),
                }
            }
        }
        Ok(h)
    }

    /// FNV-1a of the original bytes of every sector, by increasing LSN.
    fn originals_digest(&self) -> u64 {
        self.sectors.iter().fold(FNV_START, |h, s| fnv(h, &s.1))
    }

    fn to_bytes(&self) -> Vec<u8> {
        let mut out =
            Vec::with_capacity(HEADER + self.context.len() * RANGE + self.sectors.len() * ENTRY + 8);
        out.extend_from_slice(MAGIC);
        out.extend_from_slice(&VERSION.to_le_bytes());
        out.push(match self.format {
            SectorFormat::Raw2054 => 1,
            _ => 0,
        });
        out.extend_from_slice(&[0; 3]);
        out.extend_from_slice(&self.image_len.to_le_bytes());
        out.extend_from_slice(&(self.sectors.len() as u32).to_le_bytes());
        out.extend_from_slice(&(self.context.len() as u32).to_le_bytes());
        out.extend_from_slice(&self.originals_digest().to_le_bytes());
        out.extend_from_slice(&self.context_digest.to_le_bytes());
        for &(first, count) in &self.context {
            out.extend_from_slice(&first.to_le_bytes());
            out.extend_from_slice(&count.to_le_bytes());
        }
        for (lsn, original, written) in &self.sectors {
            out.extend_from_slice(&lsn.to_le_bytes());
            out.extend_from_slice(original);
            out.extend_from_slice(written);
        }
        let sum = fnv(FNV_START, &out);
        out.extend_from_slice(&sum.to_le_bytes());
        out
    }

    fn from_bytes(bytes: &[u8]) -> Result<Self, UndoRecordProblem> {
        use UndoRecordProblem::{Damaged, NotAnUndoRecord, VersionUnsupported};
        if bytes.len() < 12 || &bytes[..8] != MAGIC {
            return Err(NotAnUndoRecord);
        }
        let u32_at = |at: usize| u32::from_le_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]]);
        let u64_at = |at: usize| {
            let mut b = [0u8; 8];
            b.copy_from_slice(&bytes[at..at + 8]);
            u64::from_le_bytes(b)
        };
        let version = u32_at(8);
        if version != VERSION {
            return Err(VersionUnsupported { version });
        }
        if bytes.len() < HEADER + 8 || bytes.len() > MAX_LEN {
            return Err(Damaged);
        }
        let body = &bytes[..bytes.len() - 8];
        if fnv(FNV_START, body) != u64_at(bytes.len() - 8) {
            return Err(Damaged);
        }
        let format = match (bytes[12], &bytes[13..16]) {
            (0, [0, 0, 0]) => SectorFormat::Plain,
            (1, [0, 0, 0]) => SectorFormat::Raw2054,
            _ => return Err(Damaged),
        };
        let (n, c) = (u32_at(24) as usize, u32_at(28) as usize);
        // n = 0 is the record of an empty plan (an empty request, specification 9, 9.1
        // item 3): restoring it checks the image and writes nothing.
        if n > MAX_SECTORS || c > MAX_RANGES || body.len() != HEADER + c * RANGE + n * ENTRY {
            return Err(Damaged);
        }
        let context: Vec<(u64, u64)> =
            (0..c).map(|i| (u64_at(HEADER + i * RANGE), u64_at(HEADER + i * RANGE + 8))).collect();
        // A TOC is at most 65 535 sectors long (its size is 16 bits).
        if context.iter().any(|&(_, count)| count > u64::from(u16::MAX)) {
            return Err(Damaged);
        }
        let mut sectors: Vec<(u64, Vec<u8>, Vec<u8>)> = Vec::with_capacity(n);
        for i in 0..n {
            let at = HEADER + c * RANGE + i * ENTRY;
            let lsn = u64_at(at);
            if sectors.last().is_some_and(|s| s.0 >= lsn) {
                return Err(Damaged);
            }
            let original = bytes[at + 8..at + 8 + SECTOR_SIZE].to_vec();
            let written = bytes[at + 8 + SECTOR_SIZE..at + ENTRY].to_vec();
            sectors.push((lsn, original, written));
        }
        let record =
            UndoRecord { format, image_len: u64_at(16), context, context_digest: u64_at(40), sectors };
        if record.originals_digest() != u64_at(32) {
            return Err(Damaged);
        }
        Ok(record)
    }

    /// Whether `image` is the image this record was made for, as it is after none, some or
    /// all of the planned writes: its length; every byte of every sector held either its
    /// original or its written value (a sector written in part passes); every context
    /// sector as it was. `Some` with the failure if not.
    fn mismatch<R: Read + Seek>(&self, image: &mut R) -> Result<Option<TextRewriteFailure>, Error> {
        let len = image.seek(SeekFrom::End(0))?;
        if len != self.image_len {
            return Ok(Some(TextRewriteFailure::UndoRecordMismatch {
                len: Some(len),
                lsns: Vec::new(),
                other_sectors_changed: false,
            }));
        }
        let mut lsns = Vec::new();
        let mut buf = vec![0u8; SECTOR_SIZE];
        for (lsn, original, written) in &self.sectors {
            image.seek(SeekFrom::Start(self.offset(*lsn)))?;
            match image.read_exact(&mut buf) {
                Ok(()) => {
                    let known = buf.iter().zip(original).zip(written).all(|((&b, &o), &w)| b == o || b == w);
                    if !known {
                        lsns.push(*lsn);
                    }
                }
                Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => lsns.push(*lsn),
                Err(e) => return Err(e.into()),
            }
        }
        let other_sectors_changed = self.context_digest(image)? != self.context_digest;
        if lsns.is_empty() && !other_sectors_changed {
            Ok(None)
        } else {
            Ok(Some(TextRewriteFailure::UndoRecordMismatch { len: None, lsns, other_sectors_changed }))
        }
    }

    /// Restores `image` from the record: checks it ([`UndoRecord::mismatch`]), writes back
    /// every original sector, syncs, and re-reads them.
    fn restore<S: Storage>(&self, image: &mut S) -> Result<(), Error> {
        if let Some(f) = self.mismatch(image)? {
            return Err(f.into());
        }
        for (lsn, original, _) in &self.sectors {
            image.seek(SeekFrom::Start(self.offset(*lsn)))?;
            image.write_all(original)?;
        }
        image.flush()?;
        image.sync()?;
        let mut reread = image.reread()?;
        let mut lsns = Vec::new();
        let mut buf = vec![0u8; SECTOR_SIZE];
        for (lsn, original, _) in &self.sectors {
            reread.seek(SeekFrom::Start(self.offset(*lsn)))?;
            match reread.read_exact(&mut buf) {
                Ok(()) if buf == *original => {}
                Ok(()) => lsns.push(*lsn),
                Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => lsns.push(*lsn),
                Err(e) => return Err(e.into()),
            }
        }
        if lsns.is_empty() { Ok(()) } else { Err(TextRewriteFailure::RestoreFailed { lsns }.into()) }
    }
}

/// The image an in-place rewrite writes to. A file in the library; the tests wrap it to
/// stop writing part way, as a crash or a full disk would.
trait Storage: Read + Write + Seek {
    /// A new reader of the image as stored, for the verify.
    type Reader: Read + Seek;

    /// Syncs what was written to storage.
    fn sync(&mut self) -> io::Result<()>;

    /// Opens the image again for reading: a file is opened again by its path.
    fn reread(&mut self) -> io::Result<Self::Reader>;
}

/// An image file opened for writing, with its path.
struct ImageFile {
    file: File,
    path: PathBuf,
}

impl ImageFile {
    fn open(path: &Path) -> io::Result<Self> {
        let file = OpenOptions::new().read(true).write(true).open(path)?;
        Ok(ImageFile { file, path: path.to_owned() })
    }
}

impl Read for ImageFile {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.file.read(buf)
    }
}

impl Write for ImageFile {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.file.write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.file.flush()
    }
}

impl Seek for ImageFile {
    fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
        self.file.seek(pos)
    }
}

impl Storage for ImageFile {
    type Reader = BufReader<File>;

    fn sync(&mut self) -> io::Result<()> {
        self.file.sync_all()
    }

    fn reread(&mut self) -> io::Result<BufReader<File>> {
        Ok(BufReader::new(File::open(&self.path)?))
    }
}

/// Writes `bytes` to a new file at `path`: a temporary file in its directory, synced, then
/// renamed to `path` if nothing exists there, and the directory synced (on Unix). A file at
/// `path` is always complete.
fn write_new(path: &Path, bytes: &[u8]) -> Result<(), Error> {
    let Some(name) = path.file_name() else {
        return Err(Error::InvalidArgument("the undo record path has no file name"));
    };
    let dir = match path.parent() {
        Some(d) if !d.as_os_str().is_empty() => d,
        _ => Path::new("."),
    };
    let (mut temp, mut file) = {
        let mut n = 0u32;
        loop {
            let p = dir.join(temp_name(name, n));
            match OpenOptions::new().write(true).create_new(true).open(&p) {
                Ok(f) => break (TempFile(Some(p)), f),
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists && n < 16 => n += 1,
                Err(e) => return Err(e.into()),
            }
        }
    };
    file.write_all(bytes)?;
    file.sync_all()?;
    drop(file);
    if fs::symlink_metadata(path).is_ok() {
        return Err(TextRewriteFailure::UndoRecordExists { path: path.to_owned() }.into());
    }
    let temp_path = temp.0.clone().unwrap_or_default();
    fs::rename(&temp_path, path)?;
    temp.0 = None;
    #[cfg(unix)]
    File::open(dir)?.sync_all()?;
    Ok(())
}

impl TextRewritePlan {
    /// Rewrites the image file `image`, the one the plan was made of, **in place**, after
    /// writing an undo record, and verifies it (specification 9, 9.9). This is the only way
    /// this library writes to an image it read; [`TextRewritePlan::apply_to_copy`] leaves
    /// the image as it is and is the safer choice. The steps, the undo record and what each
    /// failure leaves are in [Applying in place](TextRewritePlan#applying-in-place).
    ///
    /// Returns the undo record's path. The record is kept: with it,
    /// [`restore_from_undo`] puts the image back as it was. Remove it once the rewrite is
    /// no longer to be undone; until then, a new in-place rewrite of the image needs
    /// another undo path.
    ///
    /// No other process may write to the image meanwhile; this is not checked.
    ///
    /// # Errors
    ///
    /// - [`Error::TextRewriteFailed`], with:
    ///   - [`TextRewriteFailure::UndoRecordExists`], [`TextRewriteFailure::SourceChanged`]
    ///     or [`TextRewriteFailure::TocCopiesDiffer`]: nothing was written;
    ///   - [`TextRewriteFailure::RolledBack`]: writing or the verify failed, and the image
    ///     was restored from the undo record, verified, and the record removed;
    ///   - [`TextRewriteFailure::RollbackFailed`]: writing or the verify failed, and so
    ///     did the rollback; the image may hold part of the rewrite, and the undo record is
    ///     kept for [`restore_from_undo`].
    /// - [`Error::InvalidArgument`] if the undo record path has no file name.
    /// - [`Error::Io`] if a file operation fails before the image is written to (nothing
    ///   was written to it), the rejections of specification 7, 7.7.1 if the image no
    ///   longer opens.
    pub fn apply_in_place(&self, image: impl AsRef<Path>, options: InPlaceOptions) -> Result<PathBuf, Error> {
        let image = image.as_ref();
        let undo = options.undo_path.unwrap_or_else(|| InPlaceOptions::default_undo_path(image));
        // Before the existence check: a path ending in `..` may name an existing directory
        // on one system and nothing on another.
        if undo.file_name().is_none() {
            return Err(Error::InvalidArgument("the undo record path has no file name"));
        }
        if fs::symlink_metadata(&undo).is_ok() {
            return Err(TextRewriteFailure::UndoRecordExists { path: undo }.into());
        }
        let mut file = ImageFile::open(image)?;
        self.apply_in_place_to(&mut file, &undo)?;
        Ok(undo)
    }

    /// [`TextRewritePlan::apply_in_place`] on an opened image: the test seam.
    fn apply_in_place_to<S: Storage>(&self, image: &mut S, undo: &Path) -> Result<(), Error> {
        let result = self.in_place_steps(image, |record| write_new(undo, &record.to_bytes()));
        if let Err(Error::TextRewriteFailed(f)) = &result {
            if matches!(**f, TextRewriteFailure::RolledBack { .. }) {
                // The image is verified as it was: the record is not needed, and would stop
                // the next in-place rewrite.
                let _ = fs::remove_file(undo);
            }
        }
        result
    }

    /// The steps of an in-place rewrite, with `save` writing the undo record durably.
    fn in_place_steps<S: Storage>(
        &self,
        image: &mut S,
        save: impl FnOnce(&UndoRecord) -> Result<(), Error>,
    ) -> Result<(), Error> {
        // 1. The image as planned, and every area's TOC copies identical, or nothing is
        //    written (the latter in `UndoRecord::of`).
        self.check_sectors(image, true)?;
        let record = UndoRecord::of(self, image)?;
        // 2. The undo record, on storage before the image is touched.
        save(&record)?;
        // 3. The sectors.
        let written = (|| -> io::Result<()> {
            for w in self.sector_writes() {
                image.seek(SeekFrom::Start(w.offset))?;
                image.write_all(w.data)?;
            }
            image.flush()?;
            image.sync()
        })();
        if let Err(e) = written {
            return Err(roll_back(&record, image, InPlaceCause::Io(e.to_string())));
        }
        // 4. The verify (9.9 item 5), through the image as stored.
        let problems = image.reread().map_err(Error::Io).and_then(|r| self.verify_problems(r));
        match problems {
            Ok(p) if p.is_empty() => Ok(()),
            Ok(p) => Err(roll_back(&record, image, InPlaceCause::VerifyFailed(p))),
            Err(e) => Err(roll_back(&record, image, InPlaceCause::Io(e.to_string()))),
        }
    }
}

/// Restores `image` from `record` after `cause`: the error to return.
fn roll_back<S: Storage>(record: &UndoRecord, image: &mut S, cause: InPlaceCause) -> Error {
    match record.restore(image) {
        Ok(()) => TextRewriteFailure::RolledBack { cause }.into(),
        Err(e) => TextRewriteFailure::RollbackFailed { cause, rollback: e.to_string() }.into(),
    }
}

/// Puts back the bytes an in-place text rewrite ([`TextRewritePlan::apply_in_place`])
/// overwrote in the image file `image`, from its undo record at `undo`: after a rewrite
/// that was interrupted, or to undo one that completed. See [Restoring from the undo
/// record](TextRewritePlan#restoring-from-the-undo-record).
///
/// It refuses, writing nothing, an undo record that is not one, is of another version or
/// is damaged, and an image the record was not made for or that changed since in any
/// sector the record covers. It then writes back every original sector, syncs the image,
/// and re-reads those sectors from the file. Restoring twice is harmless. The record is
/// kept: remove it once it is no longer wanted.
///
/// # Errors
///
/// - [`Error::TextRewriteFailed`], with [`TextRewriteFailure::UndoRecordInvalid`] or
///   [`TextRewriteFailure::UndoRecordMismatch`] (nothing was written), or
///   [`TextRewriteFailure::RestoreFailed`] if a restored sector does not read back.
/// - [`Error::Io`] if a file operation fails; the record is kept, and restoring again
///   is safe.
pub fn restore_from_undo(image: impl AsRef<Path>, undo: impl AsRef<Path>) -> Result<(), Error> {
    let mut bytes = Vec::new();
    File::open(undo.as_ref())?.take(MAX_LEN as u64 + 1).read_to_end(&mut bytes)?;
    let record = UndoRecord::from_bytes(&bytes)
        .map_err(|problem| TextRewriteFailure::UndoRecordInvalid { problem })?;
    let mut file = ImageFile::open(image.as_ref())?;
    record.restore(&mut file)
}

#[cfg(test)]
#[allow(clippy::duplicate_mod)]
#[path = "../../tests/common/mod.rs"]
mod common;

/// The random requests of the text rewrite property tests (`tests/text_rewrite_props.rs`).
#[cfg(test)]
#[path = "../../tests/common/rewrite_gen.rs"]
mod rewrite_gen;

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use std::io::Cursor;

    use super::common::{S, Spec};
    use super::*;
    use crate::rewrite::{TextEdit, TextTarget, TocCopy};
    use crate::toc::{AreaTextItem, DiscTextItem, TrackTextItem};
    use crate::{ErrorClass, Slot};

    const TWO: Slot = Slot::TwoChannel;

    fn edits() -> Vec<TextEdit> {
        vec![
            TextEdit::new(TextTarget::Disc(DiscTextItem::AlbumTitle), "Caf\u{e9} Album"),
            TextEdit::new(TextTarget::Area(TWO, AreaTextItem::Description), "Stereo"),
            TextEdit::new(TextTarget::Track { slot: TWO, track: 1, item: TrackTextItem::Title }, "First"),
        ]
    }

    fn plan(img: &[u8]) -> TextRewritePlan {
        Disc::open(Cursor::new(img.to_vec())).unwrap().plan_text_rewrite(&edits()).unwrap()
    }

    /// The simple image and its plan, made once: planning is slow under Miri.
    fn fixture() -> (Vec<u8>, &'static TextRewritePlan) {
        static PLAN: std::sync::OnceLock<TextRewritePlan> = std::sync::OnceLock::new();
        let img = Spec::simple().build();
        let p = PLAN.get_or_init(|| plan(&img));
        (img, p)
    }

    fn applied(img: &[u8], plan: &TextRewritePlan) -> Vec<u8> {
        let mut out = img.to_vec();
        for w in plan.sector_writes() {
            let at = w.offset as usize;
            out[at..at + S].copy_from_slice(w.data);
        }
        out
    }

    fn failure(r: Result<impl fmt::Debug, Error>) -> TextRewriteFailure {
        match r {
            Err(Error::TextRewriteFailed(f)) => *f,
            other => panic!("expected a failure, got {other:?}"),
        }
    }

    impl Storage for Cursor<Vec<u8>> {
        type Reader = Cursor<Vec<u8>>;

        fn sync(&mut self) -> io::Result<()> {
            Ok(())
        }

        fn reread(&mut self) -> io::Result<Cursor<Vec<u8>>> {
            Ok(Cursor::new(self.get_ref().clone()))
        }
    }

    /// An image whose writing stops once `budget` bytes were written: for good, as a crash
    /// stops it (each write writes what fits, then everything fails), or, with `once`, for
    /// one write. `corrupt` flips a byte of the first re-read.
    struct Stop<S> {
        inner: S,
        budget: u64,
        once: bool,
        corrupt: Option<usize>,
    }

    impl<S> Stop<S> {
        fn new(inner: S) -> Self {
            Stop { inner, budget: u64::MAX, once: false, corrupt: None }
        }

        fn crash_after(inner: S, budget: u64) -> Self {
            Stop { budget, ..Stop::new(inner) }
        }

        fn dead(&self) -> bool {
            self.budget == 0 && !self.once
        }
    }

    impl Stop<Cursor<Vec<u8>>> {
        fn mem(img: &[u8]) -> Self {
            Stop::new(Cursor::new(img.to_vec()))
        }

        fn data(&self) -> &[u8] {
            self.inner.get_ref()
        }
    }

    impl<S: Read> Read for Stop<S> {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            self.inner.read(buf)
        }
    }

    impl<S: Write> Write for Stop<S> {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            if self.budget == 0 {
                if self.once {
                    (self.budget, self.once) = (u64::MAX, false);
                }
                return Err(io::Error::other("stopped"));
            }
            let n = buf.len().min(usize::try_from(self.budget).unwrap_or(usize::MAX));
            let n = self.inner.write(&buf[..n])?;
            self.budget -= n as u64;
            Ok(n)
        }

        fn flush(&mut self) -> io::Result<()> {
            if self.dead() { Err(io::Error::other("stopped")) } else { self.inner.flush() }
        }
    }

    impl<S: Seek> Seek for Stop<S> {
        fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
            self.inner.seek(pos)
        }
    }

    impl<S: Storage> Storage for Stop<S> {
        type Reader = Cursor<Vec<u8>>;

        fn sync(&mut self) -> io::Result<()> {
            if self.dead() { Err(io::Error::other("stopped")) } else { self.inner.sync() }
        }

        fn reread(&mut self) -> io::Result<Cursor<Vec<u8>>> {
            let mut v = Vec::new();
            self.inner.reread()?.read_to_end(&mut v)?;
            if let Some(at) = self.corrupt.take() {
                v[at] ^= 1;
            }
            Ok(Cursor::new(v))
        }
    }

    /// Applies `plan` in place to `image`, keeping the undo record in memory (through its
    /// bytes, as stored).
    fn apply<S: Storage>(plan: &TextRewritePlan, image: &mut S) -> (Result<(), Error>, Option<UndoRecord>) {
        let mut saved = None;
        let r = plan.in_place_steps(image, |rec| {
            saved = Some(UndoRecord::from_bytes(&rec.to_bytes()).unwrap());
            Ok(())
        });
        (r, saved)
    }

    #[test]
    #[cfg_attr(miri, ignore = "slow under Miri; interrupted_write_is_restored covers writing and restoring")]
    fn in_place_writes_the_plan_and_keeps_the_record() {
        let (img, p) = fixture();
        let mut mem = Stop::mem(&img);
        let (r, rec) = apply(p, &mut mem);
        r.unwrap();
        assert!(mem.data() == applied(&img, p));
        let rec = rec.unwrap();
        assert_eq!(rec.sectors.iter().map(|s| s.0).collect::<Vec<_>>(), p.changed_lsns());
        // The record undoes the completed rewrite, and restoring again changes nothing.
        let mut back = Stop::mem(mem.data());
        rec.restore(&mut back).unwrap();
        assert!(back.data() == img);
        rec.restore(&mut back).unwrap();
        assert!(back.data() == img);
    }

    #[test]
    fn interrupted_write_is_restored() {
        let (img, p) = fixture();
        let total = (p.changed_lsns().len() * S) as u64;
        // Stopping before the first sector, within one, between two, and after the last
        // one but before the sync. Under Miri, within the second sector only.
        let all = [0, 1, 100, S as u64, S as u64 + 100, 3 * S as u64 + 7, total];
        let budgets: &[u64] = if cfg!(miri) { &all[4..5] } else { &all };
        for &budget in budgets {
            let mut mem = Stop::crash_after(Cursor::new(img.clone()), budget);
            let (r, rec) = apply(p, &mut mem);
            // Nothing more reaches the image, so the rollback fails too, and the record is
            // what is left.
            let f = failure(r);
            assert!(
                matches!(&f, TextRewriteFailure::RollbackFailed { cause: InPlaceCause::Io(_), .. }),
                "{budget}: {f:?}"
            );
            assert_eq!(Error::from(f).class(), ErrorClass::Io);
            let mut after = Stop::mem(mem.data());
            rec.unwrap().restore(&mut after).unwrap();
            assert!(after.data() == img, "{budget}: not restored byte for byte");
        }
    }

    #[test]
    fn write_failure_rolls_back() {
        let (img, p) = fixture();
        let mut mem = Stop::mem(&img);
        (mem.budget, mem.once) = (2 * S as u64 + 9, true);
        let (r, rec) = apply(p, &mut mem);
        assert!(matches!(failure(r), TextRewriteFailure::RolledBack { cause: InPlaceCause::Io(_), .. }));
        assert!(rec.is_some(), "the record was saved before writing");
        assert!(mem.data() == img);
    }

    #[test]
    #[cfg_attr(miri, ignore = "slow under Miri; write_failure_rolls_back covers the rollback")]
    fn verify_failure_rolls_back() {
        let (img, p) = fixture();
        let first = p.sector_writes().next().unwrap();
        let mut mem = Stop::mem(&img);
        mem.corrupt = Some(first.offset as usize + 2040);
        let (r, _) = apply(p, &mut mem);
        let f = failure(r);
        let TextRewriteFailure::RolledBack { cause: InPlaceCause::VerifyFailed(problems), .. } = &f else {
            panic!("{f:?}")
        };
        assert!(problems.contains(&VerifyProblem::SectorDiffers { lsn: first.lsn }), "{problems:?}");
        assert!(mem.data() == img);
        assert_eq!(Error::from(f).class(), ErrorClass::Io);
    }

    #[test]
    #[cfg_attr(miri, ignore = "slow under Miri; stale_or_foreign_record_writes_nothing covers a refusal")]
    fn source_changed_writes_nothing() {
        let (img, p) = fixture();
        let mut changed = img.clone();
        changed[521 * S + 100] ^= 1;
        let mut mem = Stop::mem(&changed);
        let (r, rec) = apply(p, &mut mem);
        assert!(matches!(failure(r), TextRewriteFailure::SourceChanged { .. }));
        assert!(rec.is_none(), "no record");
        assert!(mem.data() == changed);
        // A record that can't be saved: nothing is written either.
        let mut mem = Stop::mem(&img);
        let r = p.in_place_steps(&mut mem, |_| Err(Error::Io(io::Error::other("full"))));
        assert!(matches!(r, Err(Error::Io(_))));
        assert!(mem.data() == img);
    }

    #[test]
    fn unedited_area_with_differing_copies_writes_nothing() {
        // A TOC-2 of the 2-channel area after the audio, differing in one byte; only the
        // disc text is edited, so the plan doesn't compare the area's copies.
        let mut img = Spec::simple().build();
        let toc2 = (img.len() / S) as u32;
        let copy = img[540 * S..546 * S].to_vec();
        img.extend_from_slice(&copy);
        for m in [510, 520, 530] {
            img[m * S + 68..m * S + 72].copy_from_slice(&toc2.to_be_bytes());
        }
        img[(toc2 as usize + 4) * S + 2000] ^= 0x80;
        let p = Disc::open(Cursor::new(img.clone())).unwrap().plan_text_rewrite(&edits()[..1]).unwrap();
        let mut mem = Stop::mem(&img);
        let (r, rec) = apply(&p, &mut mem);
        let f = failure(r);
        let TextRewriteFailure::TocCopiesDiffer { copies } = &f else { panic!("{f:?}") };
        assert_eq!(
            (copies.len(), copies[0].copy, copies[0].unreadable),
            (1, TocCopy::Toc2(Slot::TwoChannel), false)
        );
        assert_eq!(Error::from(f).class(), ErrorClass::Usage);
        assert!(rec.is_none(), "no record");
        assert!(mem.data() == img, "nothing is written");
    }

    #[test]
    fn record_round_trip_and_damage() {
        let (img, p) = fixture();
        let rec = UndoRecord::of(p, &mut Cursor::new(&img)).unwrap();
        let bytes = rec.to_bytes();
        assert_eq!(bytes.len(), HEADER + 2 * RANGE + p.changed_lsns().len() * ENTRY + 8);
        assert_eq!(UndoRecord::from_bytes(&bytes).unwrap(), rec);
        assert_eq!(rec.context, [(510, 30), (540, 6)]);

        assert_eq!(UndoRecord::from_bytes(b"not a record"), Err(UndoRecordProblem::NotAnUndoRecord));
        assert_eq!(UndoRecord::from_bytes(&[]), Err(UndoRecordProblem::NotAnUndoRecord));
        let mut v2 = bytes.clone();
        v2[8] = 2;
        assert_eq!(UndoRecord::from_bytes(&v2), Err(UndoRecordProblem::VersionUnsupported { version: 2 }));
        let all = [12, 30, HEADER + 3, bytes.len() / 2, bytes.len() - 1];
        for &at in if cfg!(miri) { &all[3..] } else { &all[..] } {
            let mut bad = bytes.clone();
            bad[at] ^= 1;
            assert_eq!(UndoRecord::from_bytes(&bad), Err(UndoRecordProblem::Damaged), "{at}");
        }
        assert_eq!(UndoRecord::from_bytes(&bytes[..bytes.len() - 1]), Err(UndoRecordProblem::Damaged));
        let mut longer = bytes.clone();
        longer.push(0);
        assert_eq!(UndoRecord::from_bytes(&longer), Err(UndoRecordProblem::Damaged));
    }

    #[test]
    fn stale_or_foreign_record_writes_nothing() {
        let (img, p) = fixture();
        let rec = UndoRecord::of(p, &mut Cursor::new(&img)).unwrap();
        let done = applied(&img, p);
        let mismatch = |bytes: &[u8]| {
            let mut mem = Stop::mem(bytes);
            let f = failure(rec.restore(&mut mem));
            assert!(mem.data() == bytes, "written to");
            f
        };
        // Another length.
        let mut longer = done.clone();
        longer.extend_from_slice(&[0; S]);
        assert!(matches!(mismatch(&longer), TextRewriteFailure::UndoRecordMismatch { len: Some(_), .. }));
        // A planned sector holding other bytes (another rewrite since, or another image).
        let mut other = done.clone();
        other[531 * S + 2040] = 0x7E;
        let f = mismatch(&other);
        assert!(
            matches!(&f, TextRewriteFailure::UndoRecordMismatch { len: None, lsns, other_sectors_changed: false, .. } if lsns == &[531]),
            "{f:?}"
        );
        if cfg!(miri) {
            return; // Each case reads the TOCs, which is slow under Miri.
        }
        // A TOC sector the plan doesn't write.
        let mut other = done.clone();
        other[525 * S + 5] ^= 1;
        let f = mismatch(&other);
        assert!(
            matches!(&f, TextRewriteFailure::UndoRecordMismatch { other_sectors_changed: true, lsns, .. } if lsns.is_empty()),
            "{f:?}"
        );
    }

    #[test]
    fn empty_plan_record_restores_nothing_and_still_checks() {
        // An empty request plans no container (specification 9, 9.1 item 3): the record
        // holds no sectors, and restoring from it writes nothing.
        let img = Spec::simple().build();
        let p = Disc::open(Cursor::new(img.clone())).unwrap().plan_text_rewrite(&[]).unwrap();
        assert_eq!(p.sector_writes().count(), 0);
        let mut mem = Stop::mem(&img);
        let (r, rec) = apply(&p, &mut mem);
        r.unwrap();
        assert!(mem.data() == img, "nothing is written");
        let rec = rec.expect("the record is saved, and reads back");
        assert!(rec.sectors.is_empty());
        rec.restore(&mut mem).unwrap();
        assert!(mem.data() == img, "restoring writes nothing");
        // The same record still refuses a changed or foreign image, writing nothing.
        let mut changed = img.clone();
        changed[525 * S + 5] ^= 1;
        let mut mem = Stop::mem(&changed);
        let f = failure(rec.restore(&mut mem));
        assert!(
            matches!(&f, TextRewriteFailure::UndoRecordMismatch { other_sectors_changed: true, lsns, len: None } if lsns.is_empty()),
            "{f:?}"
        );
        assert!(mem.data() == changed);
        let mut longer = img.clone();
        longer.extend_from_slice(&[0; S]);
        let mut mem = Stop::mem(&longer);
        assert!(matches!(
            failure(rec.restore(&mut mem)),
            TextRewriteFailure::UndoRecordMismatch { len: Some(_), .. }
        ));
        assert!(mem.data() == longer);
    }

    /// The image of the simple spec in a directory of its own, removed when dropped.
    struct Dir(PathBuf);

    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    #[cfg_attr(miri, ignore = "file I/O; interrupted_write_is_restored covers it under Miri")]
    fn interrupted_file_write_is_restored_from_the_record() {
        let dir = Dir(std::env::temp_dir().join(format!("scarletbook-in-place-unit-{}", std::process::id())));
        let _ = fs::remove_dir_all(&dir.0);
        fs::create_dir_all(&dir.0).unwrap();
        let (img, p) = fixture();
        let path = dir.0.join("disc.iso");
        let undo = InPlaceOptions::default_undo_path(&path);
        for budget in [0, S as u64 + 100, 3 * S as u64] {
            fs::write(&path, &img).unwrap();
            // The process "dies" part way through the sectors: the image is left part
            // written, with the undo record complete next to it.
            let mut file = Stop::crash_after(ImageFile::open(&path).unwrap(), budget);
            let f = failure(p.apply_in_place_to(&mut file, &undo));
            assert!(matches!(f, TextRewriteFailure::RollbackFailed { .. }), "{f:?}");
            drop(file);
            if budget > 0 {
                assert!(fs::read(&path).unwrap() != img, "{budget}: part written");
            }
            crate::rewrite::restore_from_undo(&path, &undo).unwrap();
            assert!(fs::read(&path).unwrap() == img, "{budget}: not restored byte for byte");
            fs::remove_file(&undo).unwrap();
        }
        // A write that fails once: rolled back, and the record removed.
        let mut file = Stop::new(ImageFile::open(&path).unwrap());
        (file.budget, file.once) = (S as u64, true);
        let f = failure(p.apply_in_place_to(&mut file, &undo));
        assert!(matches!(f, TextRewriteFailure::RolledBack { .. }), "{f:?}");
        drop(file);
        assert!(fs::read(&path).unwrap() == img);
        assert!(!undo.exists(), "the record is removed after a rollback");
    }

    fn interruption_config() -> proptest::test_runner::Config {
        let cases = if cfg!(miri) {
            1
        } else {
            std::env::var("PROPTEST_CASES").ok().and_then(|v| v.parse().ok()).unwrap_or(64)
        };
        // Miri's isolation forbids the file system access of failure persistence.
        let persistence =
            if cfg!(miri) { None } else { proptest::test_runner::Config::default().failure_persistence };
        proptest::test_runner::Config { cases, failure_persistence: persistence, ..Default::default() }
    }

    proptest::proptest! {
        #![proptest_config(interruption_config())]

        /// A random request on a random fault-free image (`tests/common/rewrite_gen.rs`),
        /// applied in place in memory (specification 9, 9.9 item 4):
        ///
        /// - uninterrupted, it writes what the plan says, and the undo record restores the
        ///   input;
        /// - stopped for good after every whole number of sector writes from none to all,
        ///   and part way into a random one, every byte is original or planned, and the
        ///   undo record restores the input;
        /// - a write that fails once is rolled back.
        ///
        /// Under Miri, one case, stopped once at a random point.
        #[test]
        fn interrupted_anywhere_restores(
            (img, edits) in rewrite_gen::case(cfg!(miri), false),
            cut in proptest::prelude::any::<proptest::sample::Index>(),
        ) {
            let input = img.build();
            // A refused request writes nothing (tests/text_rewrite_props.rs checks which).
            let Ok(p) = Disc::open(Cursor::new(input.clone())).unwrap().plan_text_rewrite(&edits) else {
                return Ok(());
            };
            let planned = applied(&input, &p);
            let mut mem = Stop::mem(&input);
            let (r, rec) = apply(&p, &mut mem);
            r.unwrap();
            proptest::prop_assert!(mem.data() == planned);
            let rec = rec.unwrap();
            rec.restore(&mut mem).unwrap();
            proptest::prop_assert!(mem.data() == input);

            let k = p.sector_writes().count() as u64;
            let s = S as u64;
            let partial = cut.index(k as usize + 1) as u64;
            let within = if partial < k { 1 + cut.index(S - 1) as u64 } else { 0 };
            let mut budgets: Vec<u64> = if cfg!(miri) { Vec::new() } else { (0..=k).map(|n| n * s).collect() };
            budgets.push(partial * s + within);
            for budget in budgets {
                let mut mem = Stop::crash_after(Cursor::new(input.clone()), budget);
                let (r, rec) = apply(&p, &mut mem);
                let f = failure(r);
                proptest::prop_assert!(
                    matches!(&f, TextRewriteFailure::RollbackFailed { cause: InPlaceCause::Io(_), .. }),
                    "{}: {:?}", budget, f
                );
                let left = mem.data();
                proptest::prop_assert!(
                    left.iter().zip(&input).zip(&planned).all(|((&b, &i), &w)| b == i || b == w),
                    "{}: a byte neither original nor planned", budget
                );
                let mut after = Stop::mem(left);
                rec.unwrap().restore(&mut after).unwrap();
                proptest::prop_assert!(after.data() == input, "{}: not restored byte for byte", budget);
            }

            if !cfg!(miri) {
                let mut mem = Stop::mem(&input);
                (mem.budget, mem.once) = (partial * s + within, true);
                let (r, _) = apply(&p, &mut mem);
                if partial < k {
                    let f = failure(r);
                    proptest::prop_assert!(matches!(f, TextRewriteFailure::RolledBack { .. }), "{:?}", f);
                    proptest::prop_assert!(mem.data() == input);
                } else {
                    // The writes end where the failure would come.
                    r.unwrap();
                    proptest::prop_assert!(mem.data() == planned);
                }
            }
        }
    }
}
