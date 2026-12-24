// SPDX-License-Identifier: MIT OR Apache-2.0

//! Stored sector formats, format detection and LSN addressing (specification 1).

use std::io::{self, Read, Seek, SeekFrom};
use std::sync::atomic::{AtomicU64, Ordering};

use crate::control::{CancelToken, UnreadableSectors};
use crate::error::Error;
use crate::log::{Log, sb_log};
use crate::read_at::{ReadAt, ReadAtReader, is_unreadable_error};

/// Size of a logical sector in bytes (specification 0, 0.3).
pub const SECTOR_SIZE: usize = 2048;

/// LSN of the first master TOC sector (specification 1, 1.5).
pub const MASTER_TOC_LSN: u32 = 510;

/// LSNs of the copies of the master TOC after [`MASTER_TOC_LSN`] (specification 1, 1.5.1),
/// in the order a recovering reader tries them (1.5.3 item 2).
pub(crate) const MASTER_TOC_COPIES: [u32; 2] = [520, 530];

/// How logical sectors are stored in an image file (specification 1, 1.2).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum SectorFormat {
    /// 2048 bytes per stored sector, data at offset 0.
    Plain,
    /// 2054 bytes per stored sector, data at offset 6.
    Raw2054,
    /// 2064 bytes per stored sector, data at offset 12.
    Raw2064,
}

impl SectorFormat {
    /// The detection order of specification 1, 1.4.
    pub const DETECTION_ORDER: [SectorFormat; 3] =
        [SectorFormat::Plain, SectorFormat::Raw2064, SectorFormat::Raw2054];

    /// Stored sector size `P` in bytes.
    pub fn stored_size(self) -> u64 {
        match self {
            SectorFormat::Plain => 2048,
            SectorFormat::Raw2054 => 2054,
            SectorFormat::Raw2064 => 2064,
        }
    }

    /// Offset `D` of the user data within a stored sector.
    pub fn data_offset(self) -> u64 {
        match self {
            SectorFormat::Plain => 0,
            SectorFormat::Raw2054 => 6,
            SectorFormat::Raw2064 => 12,
        }
    }
}

/// A disc image: a reader, its sector format and its sector count.
///
/// Reads follow specification 1, 1.3: a read of `n` sectors at `a` succeeds only if
/// `a + n <= N`, and a failing read returns no data.
#[derive(Debug)]
pub struct Image<R> {
    reader: R,
    id: u64,
    format: SectorFormat,
    len: u64,
    sectors: u64,
    /// Where the reader is positioned, if known, to avoid redundant seeks.
    pos: Option<u64>,
    /// The stored sectors of a raw read, before their user data is copied out: allocated
    /// by the first raw read and reused by the next, released once a disc has read its TOC
    /// ([`Image::release_buffer`]).
    scratch: Vec<u8>,
    log: Log,
    /// Shared with the images of the same source made from this one.
    cancel: CancelToken,
    /// Shared with the images of the same source made from this one.
    unreadable: UnreadableSectors,
    /// Whether the TOC is recovered from its copies ([`ImageOptions::with_toc_recovery`]).
    toc_recovery: bool,
}

/// The outcome of a sector read that did not fail with an I/O error.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ReadOutcome {
    /// All sectors existed and were copied.
    Ok,
    /// At least one sector does not exist; nothing was copied.
    OutOfRange,
}

/// How to open an [`Image`]: [`Image::options`], then what differs from the default, then
/// [`ImageOptions::open`].
///
/// ```no_run
/// use scarletbook::{Image, SectorFormat, log::Log};
/// # fn main() -> Result<(), scarletbook::Error> {
/// let file = std::fs::File::open("disc.iso")?;
/// let image = Image::options().with_format(SectorFormat::Raw2064).with_log(Log::none()).open(file)?;
/// # let _ = image;
/// # Ok(())
/// # }
/// ```
#[derive(Clone, Debug)]
pub struct ImageOptions {
    format: Option<SectorFormat>,
    log: Log,
    cancel: Option<CancelToken>,
    toc_recovery: bool,
}

impl Default for ImageOptions {
    fn default() -> Self {
        ImageOptions { format: None, log: Log::default(), cancel: None, toc_recovery: true }
    }
}

impl ImageOptions {
    /// The default: the sector format is detected, nothing is logged, the reads have a
    /// cancellation token of their own, and the TOC is recovered from its copies
    /// ([`ImageOptions::with_toc_recovery`]).
    pub fn new() -> Self {
        Self::default()
    }

    /// Whether to recover the TOC from its copies when its first copy can't be used
    /// (specification 1, 1.5.3): `true` by default.
    ///
    /// With recovery, a master TOC whose 10 sectors at LSN 510 can't be read in one read,
    /// don't begin with `SACDMTOC` or have a version major number above 1 is read from its
    /// copy at LSN 520 instead, or else from the one at LSN 530: the first of them that
    /// passes those three checks, all 10 sectors from that copy. The disc then has the
    /// warning [`WarningCode::MasterTocCopyUsed`](crate::WarningCode::MasterTocCopyUsed),
    /// with the copy's LSN in [`Warning::lsn`](crate::Warning::lsn), and not
    /// `master-toc-copies-differ`; [`Toc::master_toc_lsn`](crate::toc::Toc::master_toc_lsn)
    /// is that LSN. Format detection looks for the signature at LSN 520 and then 530, in
    /// each sector format in turn, when it finds none at LSN 510. If no copy can be used, the
    /// image is rejected as it is without recovery.
    ///
    /// An area whose TOC-1 is read but has neither the `TWOCHTOC` nor the `MULCHTOC`
    /// signature is read from its TOC-2 when that is read and has one (specification 3,
    /// 3.2.1), with the warnings [`WarningCode::AreaToc2Used`](crate::WarningCode::AreaToc2Used)
    /// and `area-toc-copies-differ` for its slot, and not `area-signature-invalid`;
    /// [`Area::toc_lsn`](crate::toc::Area::toc_lsn) is then the TOC-2 LSN. Only the signature
    /// decides: a TOC-1 with a valid signature is used, whatever else is wrong with it.
    ///
    /// A disc whose first copy can be used reads exactly as without recovery: the same
    /// values, warnings and reads. `false` gives the strict reader of specification 1,
    /// 1.5.1 item 2, which reads the master TOC from LSN 510 only.
    ///
    /// Reads that fail with an I/O error (specification 1, 1.3 item 5), for example
    /// [`crate::read_at::unreadable_error`] from a damaged medium, count as missing sectors
    /// with recovery: a signature that cannot be read is not found, and a copy that cannot
    /// be read is not usable, so the next one is tried, and an area TOC copy that cannot be
    /// read gives `area-toc1-unreadable` or `area-toc2-unreadable` (specification 3, 3.2). If
    /// the image is rejected after such a read, the rejection is [`Error::RejectedAfterIo`]:
    /// the rejection code the failed reads give as missing sectors (`not-scarletbook` if no
    /// signature was found, `master-toc-truncated` if LSN 510 could not be read,
    /// `no-audio-areas` if every area was skipped) as [`Error::code`], with the first I/O
    /// error as its source, since the error may be temporary. Without recovery the first
    /// read error is returned at once, as [`Error::Io`].
    pub fn with_toc_recovery(mut self, recover: bool) -> Self {
        self.toc_recovery = recover;
        self
    }

    /// The sector format, chosen by the caller instead of detected (specification 1, 1.4
    /// item 5). The master TOC signature is then checked by the TOC parser.
    pub fn with_format(mut self, format: SectorFormat) -> Self {
        self.format = Some(format);
        self
    }

    /// Where to report from the start, sector format detection included (see [`crate::log`]).
    pub fn with_log(mut self, log: Log) -> Self {
        self.log = log;
        self
    }

    /// The cancellation request of the image's reads: `token` instead of a token of its own,
    /// for example one made from a flag of the caller's with [`CancelToken::from_flag`], so
    /// that one request stops the reads of every image and disc opened with it (see [A flag
    /// of the caller's](CancelToken#a-flag-of-the-callers)). The discs made from the image
    /// ([`crate::Disc::share`], `clone`) share it as they share a token of the image's own,
    /// and [`Image::cancel_token`] returns it.
    pub fn with_cancel_token(mut self, token: CancelToken) -> Self {
        self.cancel = Some(token);
        self
    }

    /// Opens the image.
    ///
    /// # Errors
    ///
    /// [`Error::Io`] if the reader fails; without a chosen format,
    /// [`Error::NotScarletbook`] if no format matches (at LSN 510, or with recovery at LSN
    /// 510, 520 or 530).
    pub fn open<R: Read + Seek>(self, reader: R) -> Result<Image<R>, Error> {
        let cancel = self.cancel.unwrap_or_default();
        let mut image = match self.format {
            Some(format) => Image::open_format(reader, format, self.log, cancel),
            None => Image::detect(reader, self.log, cancel, self.toc_recovery),
        }?;
        image.toc_recovery = self.toc_recovery;
        Ok(image)
    }
}

impl Image<()> {
    /// The options for opening an image with a sector format or log of the caller's:
    /// `Image::options().with_format(f).with_log(l).open(reader)`.
    pub fn options() -> ImageOptions {
        ImageOptions::new()
    }
}

impl<R: Read + Seek> Image<R> {
    /// Opens an image, detecting its sector format (specification 1, 1.4), logging nothing.
    /// [`Image::options`] chooses a format or a log.
    ///
    /// # Errors
    ///
    /// [`Error::NotScarletbook`] if no format matches, [`Error::Io`] if the reader fails.
    pub fn open(reader: R) -> Result<Self, Error> {
        Image::options().open(reader)
    }

    fn detect(mut reader: R, log: Log, cancel: CancelToken, recover: bool) -> Result<Self, Error> {
        let len = match reader.seek(SeekFrom::End(0)) {
            Ok(len) => len,
            Err(e) => {
                sb_log!(&log, Error, "image length: seek to the end failed: {e}");
                return Err(e.into());
            }
        };
        sb_log!(&log, Debug, "image length {len} bytes; probing sector formats");
        // Specification 1, 1.4 at LSN 510; with recovery, 1.5.3 item 3 at LSN 520 and 530
        // when no format matches at LSN 510. Without recovery, a read error is returned at
        // once (1.3 item 5 allows it). With recovery, bytes whose read fails do not exist, so
        // the candidate does not match (1.4 item 1); if no candidate matches anywhere, the
        // rejection is not-scarletbook with the first such error, so that the caller sees it
        // (1.3 item 5, 1.5.3 item 5).
        let mut failed: Option<io::Error> = None;
        let copies: &[u32] = if recover { &MASTER_TOC_COPIES } else { &[] };
        for &lsn in std::iter::once(&MASTER_TOC_LSN).chain(copies) {
            if lsn != MASTER_TOC_LSN {
                sb_log!(&log, Debug, "no signature at LSN {MASTER_TOC_LSN}: probing the copy at LSN {lsn}");
            }
            for format in SectorFormat::DETECTION_ORDER {
                match probe(&mut reader, len, lsn, format, &log) {
                    Ok(Some(at)) => {
                        let image = Self::new(reader, format, len, log, cancel);
                        sb_log!(
                            &image.log,
                            Info,
                            "sector format {format:?} detected (signature at byte {at}): {} bytes per sector, \
                             data at offset {}, {} sectors",
                            format.stored_size(),
                            format.data_offset(),
                            image.sectors
                        );
                        return Ok(image);
                    }
                    Ok(None) => {}
                    Err(e) if recover => {
                        failed.get_or_insert(e);
                    }
                    Err(e) => return Err(e.into()),
                }
            }
        }
        if let Some(io) = failed {
            sb_log!(&log, Info, "no sector format matches, after a read error: {io}");
            return Err(Error::RejectedAfterIo { rejection: Box::new(Error::NotScarletbook), io });
        }
        sb_log!(&log, Info, "no sector format matches: not a Scarletbook image");
        Err(Error::NotScarletbook)
    }

    fn open_format(
        mut reader: R,
        format: SectorFormat,
        log: Log,
        cancel: CancelToken,
    ) -> Result<Self, Error> {
        let len = match reader.seek(SeekFrom::End(0)) {
            Ok(len) => len,
            Err(e) => {
                sb_log!(&log, Error, "image length: seek to the end failed: {e}");
                return Err(e.into());
            }
        };
        let image = Self::new(reader, format, len, log, cancel);
        sb_log!(
            &image.log,
            Info,
            "sector format {format:?} chosen by the caller: {} bytes per sector, data at offset {}, {} sectors \
             ({len} bytes)",
            format.stored_size(),
            format.data_offset(),
            image.sectors
        );
        Ok(image)
    }

    fn new(reader: R, format: SectorFormat, len: u64, log: Log, cancel: CancelToken) -> Self {
        static NEXT_ID: AtomicU64 = AtomicU64::new(1);
        Image {
            reader,
            id: NEXT_ID.fetch_add(1, Ordering::Relaxed),
            format,
            len,
            sectors: len / format.stored_size(),
            pos: None,
            scratch: Vec::new(),
            log,
            cancel,
            unreadable: UnreadableSectors::new(),
            toc_recovery: true,
        }
    }

    /// The log this image reports to.
    pub fn log(&self) -> &Log {
        &self.log
    }

    /// Replaces the log this image reports to. Decoding jobs already started keep the log
    /// they started with.
    pub fn set_log(&mut self, log: Log) {
        self.log = log;
    }

    /// An identifier of this image, unique within the process except that the images of
    /// [`crate::Disc::share`] and of `clone` (for a [`ReadAtReader`]) have their original's:
    /// they read the same bytes. Audio cursors bind to the identifier of the image they
    /// first read and refuse an image with any other.
    pub fn id(&self) -> u64 {
        self.id
    }

    /// The cancellation request of this image's reads (see [`CancelToken`]), shared with
    /// the images of [`crate::Disc::share`] and of `clone`: the one given to
    /// [`ImageOptions::with_cancel_token`], if any.
    pub fn cancel_token(&self) -> CancelToken {
        self.cancel.clone()
    }

    /// Whether sector `lsn` is marked unreadable now (one atomic load when none is).
    #[inline]
    pub(crate) fn is_unreadable(&self, lsn: u64) -> bool {
        !self.unreadable.is_empty() && self.unreadable.contains(lsn)
    }

    /// The sectors of this image that cannot be read (see [`UnreadableSectors`]), shared
    /// with the images of [`crate::Disc::share`] and of `clone`.
    pub fn unreadable_sectors(&self) -> UnreadableSectors {
        self.unreadable.clone()
    }

    /// [`Image::unreadable_sectors`], borrowed.
    pub(crate) fn unreadable(&self) -> &UnreadableSectors {
        &self.unreadable
    }

    /// [`crate::Error::Cancelled`] if cancellation of this image's reads is requested.
    #[inline]
    pub(crate) fn check_cancel(&self) -> Result<(), Error> {
        self.cancel.check()
    }

    /// Whether the TOC is recovered from its copies ([`ImageOptions::with_toc_recovery`]).
    pub(crate) fn toc_recovery(&self) -> bool {
        self.toc_recovery
    }

    /// The sector format.
    pub fn format(&self) -> SectorFormat {
        self.format
    }

    /// The number of logical sectors `N` (specification 1, 1.3).
    pub fn sector_count(&self) -> u64 {
        self.sectors
    }

    /// The image length in bytes.
    pub fn len(&self) -> u64 {
        self.len
    }

    /// Whether the image is empty.
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// The same image read through `reader`, which the caller checks holds the same bytes:
    /// this image's format, sector count and identifier, with a position and buffer of its
    /// own, reporting to `log`.
    ///
    /// # Errors
    ///
    /// [`Error::InvalidArgument`] if `reader` has another length, [`Error::Io`] if finding
    /// its length fails.
    pub(crate) fn share<R2: Read + Seek>(&self, mut reader: R2, log: Log) -> Result<Image<R2>, Error> {
        let len = match reader.seek(SeekFrom::End(0)) {
            Ok(len) => len,
            Err(e) => {
                sb_log!(&log, Error, "shared reader: seek to the end failed: {e}");
                return Err(e.into());
            }
        };
        if len != self.len {
            sb_log!(&log, Info, "shared reader refused: {len} bytes, the image has {}", self.len);
            return Err(Error::InvalidArgument("shared reader of another image"));
        }
        Ok(self.with_reader(reader, log))
    }

    fn with_reader<R2>(&self, reader: R2, log: Log) -> Image<R2> {
        Image {
            reader,
            id: self.id,
            format: self.format,
            len: self.len,
            sectors: self.sectors,
            pos: None,
            scratch: Vec::new(),
            log,
            cancel: self.cancel.clone(),
            unreadable: self.unreadable.clone(),
            toc_recovery: self.toc_recovery,
        }
    }

    /// Frees the read buffer of raw sector formats, which the next raw read allocates
    /// again: a disc opened only for its TOC keeps none (#228).
    pub(crate) fn release_buffer(&mut self) {
        self.scratch = Vec::new();
    }

    /// The capacity of the read buffer of raw sector formats.
    #[cfg(test)]
    pub(crate) fn buffer_capacity(&self) -> usize {
        self.scratch.capacity()
    }

    /// Consumes the image and returns the reader.
    pub fn into_inner(self) -> R {
        self.reader
    }

    /// Whether a read of `count` sectors at `lsn` would succeed (specification 1, 1.3).
    pub fn contains(&self, lsn: u64, count: u64) -> bool {
        lsn.checked_add(count).is_some_and(|end| end <= self.sectors)
    }

    /// Reads `buf.len() / 2048` logical sectors starting at `lsn` into `buf`. A range that
    /// is not all in the image is refused before anything is read (specification 1, 1.3).
    /// `buf.len()` must be a multiple of 2048. An empty `buf` reads nothing and succeeds for
    /// any `lsn` up to [`Image::sector_count`], as `sb_disc_read_sectors` does with a count
    /// of 0.
    ///
    /// # Errors
    ///
    /// [`Error::SectorRangeInvalid`] if any of the sectors does not exist, with `buf` left
    /// as it was. [`Error::InvalidArgument`] for a bad buffer length.
    /// [`Error::SectorUnreadable`] if one of the sectors is marked unreadable
    /// ([`Image::unreadable_sectors`]; nothing is read) or the reader reports it so
    /// ([`crate::read_at::unreadable_error`]; the sector is then marked). [`Error::Io`] if
    /// the reader fails (including a reader that is shorter than it reported). After either
    /// of the last two, what `buf` holds is unspecified.
    pub fn read_sectors(&mut self, lsn: u64, buf: &mut [u8]) -> Result<(), Error> {
        if buf.len() % SECTOR_SIZE != 0 {
            return Err(Error::InvalidArgument("buffer length must be a multiple of 2048"));
        }
        if buf.is_empty() && self.contains(lsn, 0) {
            return Ok(());
        }
        let count = (buf.len() / SECTOR_SIZE) as u64;
        if self.contains(lsn, count) {
            if let Some(bad) = self.unreadable.first_in(lsn, lsn + count) {
                return Err(Error::SectorUnreadable { lsn: bad });
            }
        }
        // Unmarked sectors the reader reports unreadable are marked; each request is made
        // once (see `read_audio`).
        let mut bad = Vec::new();
        let outcome = self.read_audio(lsn, buf, &mut bad)?;
        if let Some(&(s, _)) = bad.first() {
            return Err(Error::SectorUnreadable { lsn: s });
        }
        match outcome {
            ReadOutcome::Ok => Ok(()),
            ReadOutcome::OutOfRange => Err(Error::SectorRangeInvalid {
                lsn,
                count: (buf.len() / SECTOR_SIZE) as u64,
                sectors: self.sectors,
            }),
        }
    }

    pub(crate) fn read_into(&mut self, lsn: u64, buf: &mut [u8]) -> io::Result<ReadOutcome> {
        let count = (buf.len() / SECTOR_SIZE) as u64;
        if !self.contains(lsn, count) {
            sb_log!(
                &self.log,
                Debug,
                "read of {count} sectors at LSN {lsn}: past the last sector ({})",
                self.sectors
            );
            return Ok(ReadOutcome::OutOfRange);
        }
        let p = self.format.stored_size();
        let d = self.format.data_offset();
        // lsn + count <= N <= len / P, so lsn x P <= len: no overflow.
        let start = lsn * p;
        sb_log!(&self.log, Debug, "read {count} sectors at LSN {lsn}: bytes {start}..{}", start + count * p);
        let result = if self.format == SectorFormat::Plain {
            self.seek_to(start).and_then(|()| self.reader.read_exact(buf)).map(|()| start + buf.len() as u64)
        } else {
            self.read_raw(start, count, p, d, buf)
        };
        match result {
            Ok(end) => {
                self.pos = Some(end);
                Ok(ReadOutcome::Ok)
            }
            Err(e) => {
                if is_unreadable_error(&e) {
                    sb_log!(&self.log, Debug, "read of {count} sectors at LSN {lsn} (byte {start}): {e}");
                } else {
                    sb_log!(
                        &self.log,
                        Error,
                        "read of {count} sectors at LSN {lsn} (byte {start}) failed: {e}"
                    );
                }
                self.pos = None;
                Err(e)
            }
        }
    }

    /// [`Image::read_into`] for audio sectors, with unreadable sectors (#435): the marked
    /// sectors of the range are not read but filled with zeros, and a read the reader
    /// reports as unreadable ([`crate::read_at::unreadable_error`]) is made again one sector
    /// at a time, each sector that still fails being marked and filled with zeros. No
    /// request the reader failed is made again: on a physical drive each failure can take
    /// seconds. `bad`
    /// receives the unreadable runs of the range, as half-open ranges in increasing order:
    /// the sectors of `buf` that hold no bytes of the image.
    pub(crate) fn read_audio(
        &mut self,
        lsn: u64,
        buf: &mut [u8],
        bad: &mut Vec<(u64, u64)>,
    ) -> io::Result<ReadOutcome> {
        bad.clear();
        let count = (buf.len() / SECTOR_SIZE) as u64;
        if !self.contains(lsn, count) {
            return self.read_into(lsn, buf);
        }
        let end = lsn + count;
        // Whether the whole request failed already.
        let mut failed = false;
        if self.unreadable.is_empty() {
            match self.read_into(lsn, buf) {
                Err(e) if is_unreadable_error(&e) => failed = true,
                r => return r,
            }
        }
        let marked = self.unreadable.runs_in(lsn, end);
        let mut at = lsn;
        for (s, e) in marked.iter().copied().chain([(end, end)]) {
            if at < s {
                let known = failed && (at, s) == (lsn, end);
                self.read_run(at, &mut buf[slot(lsn, at)..slot(lsn, s)], known)?;
            }
            buf[slot(lsn, s)..slot(lsn, e)].fill(0);
            at = e;
        }
        *bad = self.unreadable.runs_in(lsn, end);
        Ok(ReadOutcome::Ok)
    }

    /// Reads the sectors of `buf` from `lsn`, all in the image, marking and zeroing those
    /// the reader reports unreadable; `failed` if this very request already failed so.
    fn read_run(&mut self, lsn: u64, buf: &mut [u8], failed: bool) -> io::Result<()> {
        if !failed {
            match self.read_into(lsn, buf) {
                Ok(_) => return Ok(()),
                Err(e) if is_unreadable_error(&e) => {}
                Err(e) => return Err(e),
            }
        }
        let single = buf.len() == SECTOR_SIZE;
        for (i, sector) in buf.chunks_exact_mut(SECTOR_SIZE).enumerate() {
            let at = lsn + i as u64;
            // A request of this one sector has failed already.
            let result =
                if single { Err(crate::read_at::unreadable_error()) } else { self.read_into(at, sector) };
            match result {
                Ok(_) => {}
                Err(e) if is_unreadable_error(&e) => {
                    sb_log!(&self.log, Warn, "sector LSN {at}: unreadable (reported by the reader), marked");
                    self.unreadable.insert(at, 1);
                    sector.fill(0);
                }
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }

    fn read_raw(&mut self, start: u64, count: u64, p: u64, d: u64, buf: &mut [u8]) -> io::Result<u64> {
        // Read whole stored sectors in bounded chunks and copy out the user data.
        const CHUNK_SECTORS: usize = 64;
        self.seek_to(start)?;
        let p_usize = p as usize;
        let d_usize = d as usize;
        let mut done = 0usize;
        let total = count as usize;
        while done < total {
            let n = CHUNK_SECTORS.min(total - done);
            self.scratch.resize(n * p_usize, 0);
            self.reader.read_exact(&mut self.scratch)?;
            for (i, stored) in self.scratch.chunks_exact(p_usize).enumerate() {
                let dst_start = (done + i) * SECTOR_SIZE;
                let (Some(dst), Some(src)) = (
                    buf.get_mut(dst_start..dst_start + SECTOR_SIZE),
                    stored.get(d_usize..d_usize + SECTOR_SIZE),
                ) else {
                    return Err(io::Error::other("internal sector copy out of range"));
                };
                dst.copy_from_slice(src);
            }
            done += n;
        }
        Ok(start + count * p)
    }

    fn seek_to(&mut self, at: u64) -> io::Result<()> {
        if self.pos != Some(at) {
            self.pos = None;
            self.reader.seek(SeekFrom::Start(at))?;
            self.pos = Some(at);
        }
        Ok(())
    }
}

/// Whether the 8 bytes of the master TOC signature at LSN `lsn` in `format` exist and are
/// `SACDMTOC` (specification 1, 1.4 item 1): the byte position of the signature if so.
fn probe<R: Read + Seek>(
    reader: &mut R,
    len: u64,
    lsn: u32,
    format: SectorFormat,
    log: &Log,
) -> io::Result<Option<u64>> {
    // 530 x P + D + 8 is at most about 1.1 MB: no overflow.
    let at = u64::from(lsn) * format.stored_size() + format.data_offset();
    if at + 8 > len {
        sb_log!(log, Debug, "format {format:?}: signature bytes {at}..{} past the end", at + 8);
        return Ok(None);
    }
    let mut sig = [0u8; 8];
    if let Err(e) = reader.seek(SeekFrom::Start(at)).and_then(|_| reader.read_exact(&mut sig)) {
        sb_log!(log, Error, "format {format:?}: read of bytes {at}..{} failed: {e}", at + 8);
        return Err(e);
    }
    if &sig == b"SACDMTOC" {
        return Ok(Some(at));
    }
    sb_log!(log, Debug, "format {format:?}: no signature at byte {at}");
    Ok(None)
}

/// The offset in a buffer of sectors from `first` of sector `lsn`.
fn slot(first: u64, lsn: u64) -> usize {
    (lsn - first) as usize * SECTOR_SIZE
}

/// Another reader of the same source, with a position and buffer of its own and the same
/// format, sector count, identifier and log: no I/O. Cheap when the source is (`&T`,
/// `Arc<T>`); see [`ReadAtReader`].
impl<A: ReadAt + Clone> Clone for Image<ReadAtReader<A>> {
    fn clone(&self) -> Self {
        self.with_reader(self.reader.clone(), self.log.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn image_with_sig(format: SectorFormat, sectors: u64) -> Vec<u8> {
        let p = format.stored_size() as usize;
        let mut v = vec![0u8; sectors as usize * p];
        let at = 510 * p + format.data_offset() as usize;
        if let Some(sig) = v.get_mut(at..at + 8) {
            sig.copy_from_slice(b"SACDMTOC");
        }
        v
    }

    #[test]
    fn detects_each_format() {
        for f in SectorFormat::DETECTION_ORDER {
            let img = Image::open(Cursor::new(image_with_sig(f, 520))).unwrap();
            assert_eq!(img.format(), f);
            assert_eq!(img.sector_count(), 520);
        }
    }

    #[test]
    fn options_choose_the_format_or_detect_it() {
        let f = SectorFormat::Raw2054;
        let detected = Image::options().open(Cursor::new(image_with_sig(f, 511))).unwrap();
        assert_eq!(detected.format(), f);
        // Chosen: no signature is looked for, and the sector count follows the format.
        let chosen = Image::options().with_format(f).open(Cursor::new(vec![0u8; 2 * 2054])).unwrap();
        assert_eq!((chosen.format(), chosen.sector_count()), (f, 2));
        assert!(matches!(Image::options().open(Cursor::new(vec![0u8; 8])), Err(Error::NotScarletbook)));
    }

    #[test]
    fn detection_needs_only_eight_bytes() {
        let mut v = image_with_sig(SectorFormat::Plain, 511);
        v.truncate(510 * 2048 + 8);
        let img = Image::open(Cursor::new(v)).unwrap();
        assert_eq!(img.sector_count(), 510);
        let v = vec![0u8; 510 * 2048 + 7];
        assert!(matches!(Image::open(Cursor::new(v)), Err(Error::NotScarletbook)));
    }

    #[test]
    fn reads_raw_sectors_and_fails_whole_reads() {
        let f = SectorFormat::Raw2064;
        let mut v = image_with_sig(f, 3);
        // Put a marker in the user data of sector 2.
        let at = 2 * 2064 + 12;
        v[at] = 0xAB;
        v[at + 2047] = 0xCD;
        // Partial trailing sector does not count.
        v.extend_from_slice(&[0u8; 2063]);
        let mut img = Image::options().with_format(f).open(Cursor::new(v)).unwrap();
        assert_eq!(img.sector_count(), 3);
        let mut buf = vec![0u8; 2048];
        img.read_sectors(2, &mut buf).unwrap();
        assert_eq!((buf[0], buf[2047]), (0xAB, 0xCD));
        let mut two = vec![7u8; 4096];
        let e = img.read_sectors(2, &mut two).unwrap_err();
        assert!(matches!(e, Error::SectorRangeInvalid { lsn: 2, count: 2, sectors: 3 }), "{e:?}");
        assert_eq!(e.class(), crate::ErrorClass::Usage);
        assert_eq!(e.code(), None);
        assert!(two.iter().all(|&b| b == 7), "a refused read writes nothing");
        let e = img.read_sectors(u64::MAX, &mut buf).unwrap_err();
        assert!(matches!(e, Error::SectorRangeInvalid { lsn: u64::MAX, count: 1, sectors: 3 }), "{e:?}");
    }

    #[test]
    fn empty_reads_succeed_up_to_the_sector_count() {
        let mut img =
            Image::options().with_format(SectorFormat::Plain).open(Cursor::new(vec![0u8; 2 * 2048])).unwrap();
        img.read_sectors(0, &mut []).unwrap();
        img.read_sectors(2, &mut []).unwrap();
        let e = img.read_sectors(3, &mut []).unwrap_err();
        assert!(matches!(e, Error::SectorRangeInvalid { lsn: 3, count: 0, sectors: 2 }), "{e:?}");
        assert!(matches!(img.read_sectors(0, &mut [0u8; 2047]), Err(Error::InvalidArgument(_))));
    }
}
