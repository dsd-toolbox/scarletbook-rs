// SPDX-License-Identifier: MIT OR Apache-2.0

//! Applying a text rewrite plan to a new copy of the image, and the verify of
//! specification 9, 9.9 item 5. See [Applying a plan](TextRewritePlan#applying-a-plan).

use std::ffi::OsString;
use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufReader, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

use super::in_place::{InPlaceCause, UndoRecordProblem};
use super::{TextRewritePlan, TextTarget, TocCopy, TocCopyIssue, list, read_run};
use crate::Disc;
use crate::error::{Error, Slot};
use crate::image::{MASTER_TOC_LSN, SECTOR_SIZE};

/// How [`TextRewritePlan::apply_to_copy`] writes its target: [`CopyOptions::new`], then
/// what differs from the default.
#[derive(Clone, Debug, Default)]
pub struct CopyOptions {
    overwrite: bool,
}

impl CopyOptions {
    /// The default: an existing target is refused ([`TextRewriteFailure::TargetExists`]).
    pub fn new() -> Self {
        Self::default()
    }

    /// Whether an existing target file is replaced. It is replaced only by a complete,
    /// verified image, by renaming over it; until then it stays as it is. The source file
    /// is never replaced ([`TextRewriteFailure::TargetIsSource`]). A target that is a
    /// symbolic link is replaced itself, as a rename replaces it: the link becomes the new
    /// file, and the file it pointed to is left as it is.
    pub fn with_overwrite(mut self, overwrite: bool) -> Self {
        self.overwrite = overwrite;
        self
    }
}

/// What the verify of a rewritten image found wrong (specification 9, 9.9 item 5;
/// [`TextRewriteFailure::VerifyFailed`]).
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum VerifyProblem {
    /// The image's length is not the source's.
    #[non_exhaustive]
    LengthChanged {
        /// The image's length in bytes.
        len: u64,
    },
    /// The image no longer opens: the reader's rejection (specification 7, 7.7.1).
    #[non_exhaustive]
    DoesNotOpen {
        /// The rejection, as text.
        reason: String,
    },
    /// The area from a slot is missing, new, or has another track count.
    #[non_exhaustive]
    AreaDiffers {
        /// The slot.
        slot: Slot,
    },
    /// An edited item does not read back as its requested value (or is present although
    /// removed).
    #[non_exhaustive]
    ItemDiffers {
        /// The edit's target.
        target: TextTarget,
    },
    /// A sector the plan writes does not hold the planned bytes (9.9 item 2).
    #[non_exhaustive]
    SectorDiffers {
        /// The sector's LSN.
        lsn: u64,
    },
    /// A master TOC copy, or the TOC-2 of an edited area, can't be read in full or differs
    /// from copy 1 or TOC-1. When an area's copies differ, its TOC-2 is named.
    CopyDiffers(TocCopyIssue),
    /// A TOC sector the plan does not write no longer holds the bytes it held when
    /// planned: a sector of a master TOC copy, or of TOC-1 or TOC-2 of any used slot,
    /// edited or not (9.9 items 3 and 5).
    OtherSectorsChanged,
}

impl fmt::Display for VerifyProblem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            VerifyProblem::LengthChanged { len } => write!(f, "the image is {len} bytes"),
            VerifyProblem::DoesNotOpen { reason } => write!(f, "the image does not open: {reason}"),
            VerifyProblem::AreaDiffers { slot } => write!(f, "area {slot} differs"),
            VerifyProblem::ItemDiffers { target } => write!(f, "{target} does not read back"),
            VerifyProblem::SectorDiffers { lsn } => write!(f, "sector {lsn} is not as planned"),
            VerifyProblem::CopyDiffers(i) if i.unreadable => write!(f, "{} can't be read", i.copy),
            VerifyProblem::CopyDiffers(i) => write!(f, "{} differs", i.copy),
            VerifyProblem::OtherSectorsChanged => write!(f, "TOC sectors the plan does not write changed"),
        }
    }
}

/// Why a text rewrite plan was not applied, or an image not restored from its undo record
/// ([`Error::TextRewriteFailed`]). These are not refusals of specification 9, 9.10: the
/// plan passed every check, but the files don't allow it to be applied, or the result
/// failed its verify. Each variant says what it leaves behind.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum TextRewriteFailure {
    /// The source is not the image as planned: its length differs, or a sector the plan
    /// writes no longer holds the bytes planned over. Nothing was written.
    #[error("the image changed since it was planned: {}", source_change(*.len, .lsns))]
    #[non_exhaustive]
    SourceChanged {
        /// The source's length in bytes, if it differs from the plan's.
        len: Option<u64>,
        /// The sectors that differ, in increasing order.
        lsns: Vec<u64>,
    },
    /// The target exists, and the options don't allow replacing it. Nothing was written.
    #[error("the target file exists")]
    TargetExists,
    /// The target is the source file. Nothing was written.
    #[error("the target is the source file")]
    TargetIsSource,
    /// The rewritten image failed its verify (specification 9, 9.9 item 5), and was
    /// removed.
    #[error("the rewritten image failed its verify: {}", list(.problems.iter()))]
    #[non_exhaustive]
    VerifyFailed {
        /// Every problem found.
        problems: Vec<VerifyProblem>,
    },
    /// No longer returned. It refused, in place, an image whose area without edits had
    /// TOC copies that differ or can't be read, when the verify compared those copies too.
    /// Specification 9 (9.4 item 5, 9.9 item 5) now rules that such an area is no reason
    /// to refuse: the verify compares the copies of edited areas only, and those of the
    /// other areas with what they were.
    #[error("TOC copies differ: {}", list(.copies.iter().map(|c| &c.copy)))]
    #[non_exhaustive]
    TocCopiesDiffer {
        /// Every copy that can't be read or differs.
        copies: Vec<TocCopyIssue>,
    },
    /// In place: a file exists at the undo record's path. It may be the record of an
    /// earlier in-place rewrite that is still needed. Nothing was written.
    #[error("a file exists at the undo record's path {}", .path.display())]
    #[non_exhaustive]
    UndoRecordExists {
        /// The undo record's path.
        path: PathBuf,
    },
    /// In place: writing the image or its verify failed after the image was written to,
    /// and the image was restored from the undo record, its sectors re-read as they were,
    /// and the record removed.
    #[error("the image was restored after the rewrite failed: {cause}")]
    #[non_exhaustive]
    RolledBack {
        /// Why the rewrite failed.
        cause: InPlaceCause,
    },
    /// In place: writing the image or its verify failed after the image was written to,
    /// and restoring it from the undo record failed too. The image may hold part of the
    /// rewrite. The undo record is kept: restore it with
    /// [`restore_from_undo`](super::restore_from_undo) once the cause is fixed.
    #[error("the rewrite failed ({cause}), and so did restoring the image: {rollback}")]
    #[non_exhaustive]
    RollbackFailed {
        /// Why the rewrite failed.
        cause: InPlaceCause,
        /// Why the restore failed, as text.
        rollback: String,
    },
    /// Restoring: the file is not an undo record this library can use. Nothing was
    /// written.
    #[error("{problem}")]
    #[non_exhaustive]
    UndoRecordInvalid {
        /// What is wrong with it.
        problem: UndoRecordProblem,
    },
    /// Restoring: the image is not the one the undo record was made for, or it changed
    /// since in a way the record does not cover: its length differs, a sector the record
    /// holds has a byte that is neither its original nor its written value, or another
    /// sector of a TOC copy changed. Nothing was written.
    #[error("the undo record does not match the image: {}", undo_mismatch(*.len, .lsns, *.other_sectors_changed))]
    #[non_exhaustive]
    UndoRecordMismatch {
        /// The image's length in bytes, if it differs from the record's.
        len: Option<u64>,
        /// The record's sectors that hold other bytes, in increasing order.
        lsns: Vec<u64>,
        /// Whether a TOC sector the record does not hold changed.
        other_sectors_changed: bool,
    },
    /// Restoring: the original sectors were written back, but these don't read back as
    /// they were. The undo record is kept.
    #[error("sectors {} do not read back as restored", list(.lsns.iter()))]
    #[non_exhaustive]
    RestoreFailed {
        /// The sectors, in increasing order.
        lsns: Vec<u64>,
    },
}

fn undo_mismatch(len: Option<u64>, lsns: &[u64], other: bool) -> String {
    match len {
        Some(len) => format!("its length is {len} bytes"),
        None if lsns.is_empty() => "other TOC sectors changed".to_owned(),
        None if other => format!("sectors {} and other TOC sectors changed", list(lsns.iter())),
        None => format!("sectors {} changed", list(lsns.iter())),
    }
}

fn source_change(len: Option<u64>, lsns: &[u64]) -> String {
    match len {
        Some(len) => format!("its length is {len} bytes"),
        None => format!("sectors {}", list(lsns.iter())),
    }
}

impl From<TextRewriteFailure> for Error {
    fn from(f: TextRewriteFailure) -> Self {
        Error::TextRewriteFailed(Box::new(f))
    }
}

/// A temporary file, removed when dropped unless it was renamed.
pub(super) struct TempFile(pub(super) Option<PathBuf>);

impl Drop for TempFile {
    fn drop(&mut self) {
        if let Some(path) = self.0.take() {
            let _ = fs::remove_file(path);
        }
    }
}

/// The temporary file's name: hidden, next to the target, unique to this process and call.
pub(super) fn temp_name(target_name: &std::ffi::OsStr, n: u32) -> OsString {
    static COUNTER: AtomicU32 = AtomicU32::new(0);
    let mut name = OsString::from(".");
    name.push(target_name);
    let k = COUNTER.fetch_add(1, Ordering::Relaxed);
    name.push(format!(".{}-{k}-{n}.sbtmp", std::process::id()));
    name
}

/// Whether two paths name the same existing file.
fn same_file(a: &Path, b: &Path) -> io::Result<bool> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let (ma, mb) = (fs::metadata(a)?, fs::metadata(b)?);
        if (ma.dev(), ma.ino()) == (mb.dev(), mb.ino()) {
            return Ok(true);
        }
    }
    Ok(fs::canonicalize(a)? == fs::canonicalize(b)?)
}

impl TextRewritePlan {
    /// Writes the rewritten image to a new file at `target`, from the image file `source`
    /// the plan was made of, and verifies it (specification 9, 9.9). `source` is only read.
    /// The steps, and what each failure leaves, are in [Applying a
    /// plan](TextRewritePlan#applying-a-plan): the target is never left partial or
    /// unverified.
    ///
    /// The temporary file is created in the target's directory, named after the target with
    /// a leading `.` and a `.sbtmp` suffix. The new file has the default permissions of a
    /// new file, not the source's.
    ///
    /// # Errors
    ///
    /// - [`Error::TextRewriteFailed`]: [`TextRewriteFailure::TargetExists`] (without the
    ///   overwrite option), [`TextRewriteFailure::TargetIsSource`],
    ///   [`TextRewriteFailure::SourceChanged`] or [`TextRewriteFailure::VerifyFailed`].
    /// - [`Error::InvalidArgument`] if `target` has no file name.
    /// - [`Error::Io`] if a file operation fails. If it fails after the rename (syncing
    ///   the directory), the target is complete and verified, but may not yet be durable.
    pub fn apply_to_copy(
        &self,
        source: impl AsRef<Path>,
        target: impl AsRef<Path>,
        options: CopyOptions,
    ) -> Result<(), Error> {
        let (source, target) = (source.as_ref(), target.as_ref());
        let Some(name) = target.file_name() else {
            return Err(Error::InvalidArgument("the rewrite target has no file name"));
        };
        let dir = match target.parent() {
            Some(d) if !d.as_os_str().is_empty() => d,
            _ => Path::new("."),
        };
        let exists = fs::symlink_metadata(target).is_ok();
        if exists && same_file(source, target).unwrap_or(false) {
            return Err(TextRewriteFailure::TargetIsSource.into());
        }
        if exists && !options.overwrite {
            return Err(TextRewriteFailure::TargetExists.into());
        }

        let mut src = File::open(source)?;
        // Nothing is created if the source is not the image as planned.
        self.check_sectors(&mut src, true)?;

        let (mut temp, mut file) = {
            let mut n = 0u32;
            loop {
                let path = dir.join(temp_name(name, n));
                match OpenOptions::new().read(true).write(true).create_new(true).open(&path) {
                    Ok(f) => break (TempFile(Some(path)), f),
                    Err(e) if e.kind() == io::ErrorKind::AlreadyExists && n < 16 => n += 1,
                    Err(e) => return Err(e.into()),
                }
            }
        };
        let temp_path = temp.0.clone().unwrap_or_default();
        self.write_copy(&mut src, &mut file)?;
        drop(src);
        file.sync_all()?;
        drop(file);

        // 9.9 item 5, through the file as stored, before it takes the target's name.
        self.verify(BufReader::new(File::open(&temp_path)?))?;

        if !options.overwrite && fs::symlink_metadata(target).is_ok() {
            return Err(TextRewriteFailure::TargetExists.into());
        }
        fs::rename(&temp_path, target)?;
        temp.0 = None;
        #[cfg(unix)]
        File::open(dir)?.sync_all()?;
        Ok(())
    }

    /// Copies the image `source` to `dest` with the plan's sector writes applied: steps 2
    /// and 3 of [Applying a plan](TextRewritePlan#applying-a-plan), without the temporary
    /// file, the sync, the verify and the rename. `dest` must be empty: one that holds any
    /// byte is refused before anything is written to it. It is read back to compare the
    /// copied sectors with the plan before they are overwritten.
    ///
    /// Use [`TextRewritePlan::apply_to_copy`] for files: if this fails, `dest` may hold
    /// part of the image.
    ///
    /// # Errors
    ///
    /// [`Error::TextRewriteFailed`] with [`TextRewriteFailure::SourceChanged`] if `source`
    /// is not the image as planned (then nothing was written to `dest` if it was found
    /// before the copy), [`Error::InvalidArgument`] if `dest` was not empty (then nothing
    /// was written to it), [`Error::Io`] if a read or write fails.
    pub fn write_copy<R: Read + Seek, W: Read + Write + Seek>(
        &self,
        mut source: R,
        mut dest: W,
    ) -> Result<(), Error> {
        self.check_sectors(&mut source, true)?;
        // Nothing is written to a destination that holds anything.
        if dest.seek(SeekFrom::End(0))? != 0 {
            return Err(Error::InvalidArgument("the rewrite destination was not empty"));
        }
        source.seek(SeekFrom::Start(0))?;
        dest.seek(SeekFrom::Start(0))?;
        let copied = io::copy(&mut source.by_ref().take(self.image_len), &mut dest)?;
        if copied != self.image_len {
            return Err(TextRewriteFailure::SourceChanged { len: Some(copied), lsns: Vec::new() }.into());
        }
        // The destination holds the copy and nothing else.
        if dest.seek(SeekFrom::End(0))? != self.image_len {
            return Err(Error::InvalidArgument("the rewrite destination was not empty"));
        }
        // The bytes copied are the ones overwritten: compare them too, in case the source
        // changed after the first comparison.
        self.check_sectors(&mut dest, false)?;
        for w in self.sector_writes() {
            dest.seek(SeekFrom::Start(w.offset))?;
            dest.write_all(w.data)?;
        }
        dest.flush()?;
        Ok(())
    }

    /// Compares the sectors the plan writes in `image` with the bytes planned over, and,
    /// with `len`, the image's length with the plan's.
    pub(super) fn check_sectors<R: Read + Seek>(&self, image: &mut R, len: bool) -> Result<(), Error> {
        if len {
            let found = image.seek(SeekFrom::End(0))?;
            if found != self.image_len {
                return Err(TextRewriteFailure::SourceChanged { len: Some(found), lsns: Vec::new() }.into());
            }
        }
        let mut lsns = Vec::new();
        let mut buf = vec![0u8; SECTOR_SIZE];
        for w in self.sector_writes() {
            image.seek(SeekFrom::Start(w.offset))?;
            match image.read_exact(&mut buf) {
                Ok(()) if buf == w.original => {}
                Ok(()) => lsns.push(w.lsn),
                Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => lsns.push(w.lsn),
                Err(e) => return Err(e.into()),
            }
        }
        if lsns.is_empty() {
            Ok(())
        } else {
            Err(TextRewriteFailure::SourceChanged { len: None, lsns }.into())
        }
    }

    /// Verifies a rewritten image (specification 9, 9.9 item 5) by reading it through the
    /// normal reading rules, in the plan's sector format. It checks that:
    ///
    /// - the image has the source's length, opens without rejection, and has the same
    ///   areas, with the same track counts;
    /// - every edited item reads back equal to its requested value, character for
    ///   character, or is absent if removed;
    /// - every sector the plan writes holds the planned bytes (9.9 item 2);
    /// - master TOC copies 2 and 3 are byte for byte copy 1, and the TOC-2 of every edited
    ///   area that has one is byte for byte its TOC-1;
    /// - every other sector of the master TOC copies and of TOC-1 and TOC-2 of every used
    ///   slot, edited or not, holds what it held when planned (compared through a 64-bit
    ///   FNV-1a digest that the plan keeps).
    ///
    /// The copies of an area without edits are not compared with each other (9.4 item 5):
    /// if they differed in the input, they differ in the same way, and that is no failure.
    /// Audio sectors are not read: a rewrite copies them, or leaves them, as they are.
    ///
    /// # Errors
    ///
    /// [`Error::TextRewriteFailed`] with [`TextRewriteFailure::VerifyFailed`] listing every
    /// problem found, [`Error::Io`] if the reader fails.
    pub fn verify<R: Read + Seek>(&self, image: R) -> Result<(), Error> {
        let problems = self.verify_problems(image)?;
        if problems.is_empty() { Ok(()) } else { Err(TextRewriteFailure::VerifyFailed { problems }.into()) }
    }

    pub(super) fn verify_problems<R: Read + Seek>(&self, image: R) -> Result<Vec<VerifyProblem>, Error> {
        // As a reader without TOC recovery: specification 9 reads the master TOC at LSN 510
        // (specification 1, 1.5.3 item 7), so a target whose LSN 510 cannot be used does not open.
        let mut disc = match Disc::options().with_format(self.format).with_toc_recovery(false).open(image) {
            Ok(d) => d,
            Err(Error::Io(e)) => return Err(Error::Io(e)),
            Err(e) => return Ok(vec![VerifyProblem::DoesNotOpen { reason: e.to_string() }]),
        };
        let mut problems = Vec::new();
        let len = disc.image_mut().len();
        if len != self.image_len {
            problems.push(VerifyProblem::LengthChanged { len });
        }
        let toc = disc.toc();
        for (slot, planned) in Slot::ALL.into_iter().zip(self.track_counts) {
            if toc.area(slot).map(|a| a.tracks.len()) != planned {
                problems.push(VerifyProblem::AreaDiffers { slot });
            }
        }
        for f in &self.fields {
            let got = match f.target {
                TextTarget::Disc(item) => toc.master.text.get(item),
                TextTarget::Area(slot, item) => toc.area(slot).and_then(|a| a.text.get(item)),
                TextTarget::Track { slot, track, item } => {
                    toc.area(slot).and_then(|a| a.track(track)).and_then(|t| t.text.get(item))
                }
            };
            if got != (!f.value.is_empty()).then_some(f.value.as_str()) {
                problems.push(VerifyProblem::ItemDiffers { target: f.target });
            }
        }
        let img = disc.image_mut();
        for w in self.sector_writes() {
            if read_run(img, w.lsn, 1)?.as_deref() != Some(w.data) {
                problems.push(VerifyProblem::SectorDiffers { lsn: w.lsn });
            }
        }
        let master = read_run(img, u64::from(MASTER_TOC_LSN), 10)?;
        if master.is_none() {
            problems.push(VerifyProblem::CopyDiffers(TocCopyIssue {
                copy: TocCopy::Master(1),
                unreadable: true,
            }));
        }
        for (n, lsn) in [(2u8, 520u64), (3, 530)] {
            let copy = read_run(img, lsn, 10)?;
            if copy.is_none() || (master.is_some() && copy != master) {
                let unreadable = copy.is_none();
                problems
                    .push(VerifyProblem::CopyDiffers(TocCopyIssue { copy: TocCopy::Master(n), unreadable }));
            }
        }
        let edited: Vec<Slot> = self.areas.iter().map(|a| a.slot).collect();
        problems.extend(area_copy_issues(&mut disc, &edited)?.into_iter().map(VerifyProblem::CopyDiffers));
        let written: Vec<u64> = self.changed_lsns();
        if super::kept_digest(disc.image_mut(), &self.kept_ranges, &written)? != self.kept_digest {
            problems.push(VerifyProblem::OtherSectorsChanged);
        }
        disc.image_mut().release_buffer();
        Ok(problems)
    }
}

/// The TOC copies of every area of `edited` that `disc` yields and that has a TOC-2, that
/// can't be read or differ (the TOC-2 is named when they differ), for the verify (9.9 item
/// 5). The copies of an area without edits are not compared with each other.
fn area_copy_issues<R: Read + Seek>(disc: &mut Disc<R>, edited: &[Slot]) -> Result<Vec<TocCopyIssue>, Error> {
    let toc = disc.toc();
    // The copies of each edited area the reader yields, as (slot, TOC-1, TOC-2, size).
    let areas: Vec<(Slot, u64, u64, usize)> = toc
        .areas
        .iter()
        .filter(|a| edited.contains(&a.slot))
        .map(|a| {
            let ptr = toc.master.pointer(a.slot);
            (a.slot, u64::from(ptr.toc1_lsn), u64::from(ptr.toc2_lsn), usize::from(ptr.toc_sectors))
        })
        .collect();
    let img = disc.image_mut();
    let mut issues = Vec::new();
    for (slot, toc1, toc2, t) in areas {
        if toc2 == 0 {
            continue;
        }
        let one = read_run(img, toc1, t)?;
        let two = read_run(img, toc2, t)?;
        if one.is_none() {
            issues.push(TocCopyIssue { copy: TocCopy::Toc1(slot), unreadable: true });
        }
        if two.is_none() || (one.is_some() && two != one) {
            issues.push(TocCopyIssue { copy: TocCopy::Toc2(slot), unreadable: two.is_none() });
        }
    }
    Ok(issues)
}
