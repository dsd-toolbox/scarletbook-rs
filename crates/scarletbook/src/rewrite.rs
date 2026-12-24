// SPDX-License-Identifier: MIT OR Apache-2.0

//! Rewriting descriptive text in place (specification 9): the plan, applying it to a new
//! copy of the image, and applying it in place with an undo record.
//!
//! A rewrite changes the text of the first text channel (9.8) in the stored copies of its
//! containers, and nothing else: the disc text (`SACDText`, specification 2, 2.5.4), an
//! area's text (specification 3, 3.6) and its track text (`SACDTTxt`, 3.8). It never moves
//! a sector or grows the image, so each container has a fixed capacity (9.6).
//!
//! This module **plans** a rewrite (9.1 item 5): [`plan`] (or [`Disc::plan_text_rewrite`])
//! checks a request against every rule of 9.2 to 9.8 and returns either a
//! [`TextRewritePlan`] or the one refusal of 9.10 that applies, as
//! [`Error::TextRewriteRefused`]. **Planning never writes.** The plan holds the bytes each
//! stored copy would get ([`TextRewritePlan::sector_writes`]), how full each container would
//! be, and the text channel counts to show the user (9.8 item 3).
//!
//! [`TextRewritePlan::apply_to_copy`] then writes the rewritten image to a **new file**,
//! leaving the source as it is, and verifies it (9.9 item 5) before it takes the target's
//! name: see [Applying a plan](TextRewritePlan#applying-a-plan).
//!
//! Only when asked for by name, [`TextRewritePlan::apply_in_place`] rewrites the image
//! file itself, after writing an undo record, and [`restore_from_undo`] puts the image back
//! from that record, after an interrupted rewrite or to undo a completed one: see [Applying
//! in place](TextRewritePlan#applying-in-place).
//!
//! ```no_run
//! # fn main() -> Result<(), scarletbook::Error> {
//! use scarletbook::rewrite::{TextEdit, TextTarget};
//! use scarletbook::toc::{DiscTextItem, TrackTextItem};
//! use scarletbook::{Disc, Error, Slot};
//!
//! let file = std::fs::File::open("disc.iso")?;
//! let mut disc = Disc::open(std::io::BufReader::new(file))?;
//! let edits = [
//!     TextEdit::new(TextTarget::Disc(DiscTextItem::AlbumTitle), "Corrected Title"),
//!     TextEdit::new(TextTarget::Track { slot: Slot::TwoChannel, track: 1, item: TrackTextItem::Title }, "Intro"),
//!     // An empty value removes the item.
//!     TextEdit::remove(TextTarget::Disc(DiscTextItem::AlbumTitlePhonetic)),
//! ];
//! match disc.plan_text_rewrite(&edits) {
//!     Ok(plan) => {
//!         for c in plan.containers() {
//!             println!("{}: {} of {} bytes, LSNs {:?}", c.container(), c.needed_bytes(), c.limit_bytes(), c.lsns());
//!         }
//!         println!("the disc has {} text channels; only the first is edited", plan.master_text_channel_count());
//!     }
//!     Err(Error::TextRewriteRefused(refusal)) => println!("refused: {} ({refusal})", refusal.code()),
//!     Err(e) => return Err(e),
//! }
//! # Ok(())
//! # }
//! ```
//!
//! # What is refused
//!
//! The refusals are those of 9.10, one [`TextRewriteRefusal`] variant each, with the detail
//! the specification names. Among them, by decision on issue #526 and as the specification
//! rules:
//!
//! - raw 2064-byte images (9.2): their 4-byte error detection code would be left stale;
//! - images whose master TOC copies, or an edited area's TOC-1 and TOC-2, differ or can't
//!   be read (9.4 items 4 and 5): no copy is silently overwritten;
//! - text layouts other than the one specification 9 packs (9.4 item 8), which some real
//!   discs may use.
//!
//! Only the first text channel is edited; later channels stay byte for byte, and the plan
//! reports how many there are ([`TextRewritePlan::master_text_channel_count`],
//! [`TextRewritePlan::area_channels`]).

use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::io::{Read, Seek};

mod apply;
mod in_place;
pub use apply::{CopyOptions, TextRewriteFailure, VerifyProblem};
pub use in_place::{InPlaceCause, InPlaceOptions, UndoRecordProblem, restore_from_undo};

use crate::Disc;
use crate::error::{Error, Slot};
use crate::image::{Image, MASTER_TOC_LSN, ReadOutcome, SECTOR_SIZE, SectorFormat};
use crate::log::sb_log;
use crate::read_at::is_unreadable_error;
use crate::text;
use crate::toc::{self, AreaTextItem, DiscTextItem, Toc, TrackTextItem};

/// The item a rewrite edits (specification 9, 9.1 item 3).
///
/// Item indices and item types are those of the [`DiscTextItem`], [`AreaTextItem`] and
/// [`TrackTextItem`] enums, so an unknown index or type can't be named; the slot and the
/// track number are checked against the image (9.1 item 4).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum TextTarget {
    /// A disc text item (specification 2, 2.5.4).
    Disc(DiscTextItem),
    /// An area text item of the area from a slot (specification 3, 3.6).
    Area(Slot, AreaTextItem),
    /// A track text item of a track of the area from a slot (specification 3, 3.8).
    Track {
        /// The area's slot.
        slot: Slot,
        /// The track number, 1 to the area's track count.
        track: u32,
        /// The item.
        item: TrackTextItem,
    },
}

impl TextTarget {
    /// The container the item is stored in.
    pub fn container(self) -> TextContainer {
        match self {
            TextTarget::Disc(_) => TextContainer::Disc,
            TextTarget::Area(slot, _) => TextContainer::Area(slot),
            TextTarget::Track { slot, .. } => TextContainer::Tracks(slot),
        }
    }
}

impl fmt::Display for TextTarget {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            TextTarget::Disc(item) => write!(f, "disc {}", item.name()),
            TextTarget::Area(slot, item) => write!(f, "area {slot} {}", item.name()),
            TextTarget::Track { slot, track, item } => write!(f, "area {slot} track {track} {}", item.name()),
        }
    }
}

/// One edit of a rewrite request (specification 9, 9.1 item 3): an item and its new text.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct TextEdit {
    /// The item.
    pub target: TextTarget,
    /// The new text. Empty removes the item.
    pub value: String,
}

impl TextEdit {
    /// An edit that sets `target` to `value`; an empty `value` removes the item.
    pub fn new(target: TextTarget, value: impl Into<String>) -> Self {
        TextEdit { target, value: value.into() }
    }

    /// An edit that removes `target`.
    pub fn remove(target: TextTarget) -> Self {
        TextEdit { target, value: String::new() }
    }
}

/// A text container: one logical sector, stored in every copy of its TOC (specification
/// 9, 9.3), with a fixed capacity (9.6).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[non_exhaustive]
pub enum TextContainer {
    /// The master `SACDText` sector (LSN 511, 521 and 531).
    Disc,
    /// Sector 0 of an area TOC, which holds the area text.
    Area(Slot),
    /// The first `SACDTTxt` sector of an area TOC, which holds the track text.
    Tracks(Slot),
}

impl TextContainer {
    /// `limit_bytes` of specification 9, 9.6: 2000, 1896 or 1528.
    pub fn limit_bytes(self) -> usize {
        SECTOR_SIZE - self.storage_start()
    }

    /// The first byte of the string storage region in the sector (9.6): 48, 152 or 520.
    fn storage_start(self) -> usize {
        match self {
            TextContainer::Disc => 48,
            TextContainer::Area(_) => 152,
            TextContainer::Tracks(_) => 520,
        }
    }
}

/// The container's name in reports and the rewrite conformance manifest (specification 9,
/// 9.10): `disc`, `area:2ch` or `tracks:mch`.
impl fmt::Display for TextContainer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            TextContainer::Disc => f.write_str("disc"),
            TextContainer::Area(slot) => write!(f, "area:{}", report_slot(*slot)),
            TextContainer::Tracks(slot) => write!(f, "tracks:{}", report_slot(*slot)),
        }
    }
}

/// A slot's name in the reports of specification 9, 9.10: `2ch` or `mch` (not
/// [`Slot::name`], whose multichannel name is the reader's).
fn report_slot(slot: Slot) -> &'static str {
    match slot {
        Slot::TwoChannel => "2ch",
        Slot::Multichannel => "mch",
    }
}

/// A stored TOC copy (specification 9, 9.4 items 4 and 5).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[non_exhaustive]
pub enum TocCopy {
    /// Master TOC copy 1, 2 or 3 (LSN 510, 520 or 530).
    Master(u8),
    /// An area's TOC-1.
    Toc1(Slot),
    /// An area's TOC-2.
    Toc2(Slot),
}

/// The copy's name in reports and the rewrite conformance manifest (specification 9,
/// 9.10): `master-copy-2`, `2ch:toc1`, `mch:toc2`.
impl fmt::Display for TocCopy {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            TocCopy::Master(n) => write!(f, "master-copy-{n}"),
            TocCopy::Toc1(slot) => write!(f, "{}:toc1", report_slot(*slot)),
            TocCopy::Toc2(slot) => write!(f, "{}:toc2", report_slot(*slot)),
        }
    }
}

/// A TOC copy that can't be read in full, or that differs from the copy it is compared
/// with ([`TextRewriteRefusal::TocCopiesDiffer`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct TocCopyIssue {
    /// The copy.
    pub copy: TocCopy,
    /// Whether it can't be read in full; otherwise it was read and differs.
    pub unreadable: bool,
}

/// Why a target is invalid (specification 9, 9.1 item 4).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum TargetProblem {
    /// The request names this target more than once.
    Duplicate,
    /// The slot yields no area: it is unused, or its area was skipped.
    NoArea,
    /// The track number is outside 1 to the area's track count.
    NoTrack {
        /// The area's track count.
        track_count: usize,
    },
}

/// An invalid target ([`TextRewriteRefusal::TargetInvalid`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct InvalidTarget {
    /// The target.
    pub target: TextTarget,
    /// What is wrong with it.
    pub problem: TargetProblem,
}

/// How an existing container's layout differs from what specification 9 rewrites
/// (9.4 items 6 and 8).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum LayoutProblem {
    /// An offset table entry is outside the storage region (or, for track text, leaves no
    /// room for the list header). `entry` is the item index, or for track text the track
    /// number minus 1; `offset` is as stored.
    OffsetOutOfRange {
        /// The offset table entry.
        entry: usize,
        /// The stored offset.
        offset: u16,
    },
    /// A string has no 0x00 byte before the end of the sector.
    Unterminated {
        /// The offset table entry, as for [`LayoutProblem::OffsetOutOfRange`].
        entry: usize,
    },
    /// A byte at the start of the storage region that belongs to no string is not 0x00
    /// (`[48, 64)` of `SACDText`, `[152, 256)` of area text).
    UnusedByteNotZero {
        /// Its offset in the sector.
        at: usize,
    },
    /// A byte of `SACDTTxt` after the track count's offsets and before 520 is not 0x00.
    ReservedByteNotZero {
        /// Its offset in the sector (the first such byte).
        at: usize,
    },
    /// A track's item list runs past the end of the `SACDTTxt` sector.
    ItemListPastSector {
        /// The track number.
        track: u8,
    },
    /// A sector to be written also belongs to another structure of the image, or to
    /// another container (9.4 item 6).
    SectorOverlap {
        /// The sector's LSN.
        lsn: u64,
    },
}

/// A layout problem of one container ([`TextRewriteRefusal::LayoutUnsupported`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct LayoutIssue {
    /// The container.
    pub container: TextContainer,
    /// The problem.
    pub problem: LayoutProblem,
}

/// A character the container's character set can't represent
/// ([`TextRewriteRefusal::UnrepresentableCharacter`], specification 9, 9.7.4).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct Unrepresentable {
    /// The edit's target.
    pub target: TextTarget,
    /// The character's zero-based index among the value's scalar values (not its byte
    /// index in the `String`).
    pub index: usize,
    /// The character.
    pub character: char,
}

/// A container whose repacked text needs more than its capacity
/// ([`TextRewriteRefusal::DoesNotFit`], specification 9, 9.6 item 3).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct Overflow {
    /// The container.
    pub container: TextContainer,
    /// `needed_bytes` of 9.6 item 1.
    pub needed_bytes: usize,
    /// `limit_bytes` of 9.6.
    pub limit_bytes: usize,
}

/// A track whose item list would hold more than 255 items
/// ([`TextRewriteRefusal::DoesNotFit`], specification 9, 9.5.3 item 2).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct ItemCountOverflow {
    /// The area's slot.
    pub slot: Slot,
    /// The track number.
    pub track: u8,
    /// The number of items the list would hold.
    pub items: usize,
}

/// Why a text rewrite is refused: the writer refusal codes of specification 9, 9.10, with
/// the detail it names ([`Error::TextRewriteRefused`]). Nothing is written.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum TextRewriteRefusal {
    /// The image has raw 2064-byte sectors (`sector-format-unsupported`, 9.2).
    #[error("{format:?} sectors can't be rewritten")]
    #[non_exhaustive]
    SectorFormatUnsupported {
        /// The image's sector format.
        format: SectorFormat,
    },
    /// A master TOC copy, or an edited area's TOC-1 or TOC-2, can't be read in full or
    /// differs (`toc-copies-differ`, 9.4 items 4 and 5). Every copy that fails is named:
    /// master copy 1 never (the others are compared with it), an area copy that can't be
    /// read by itself, and both copies of an area whose copies differ.
    #[error("TOC copies differ or can't be read: {}", list(.copies.iter().map(|i| i.copy)))]
    #[non_exhaustive]
    TocCopiesDiffer {
        /// The copies, in the order of 9.10: the master copies, then slot `2ch`'s, then
        /// `mch`'s, TOC-1 before TOC-2.
        copies: Vec<TocCopyIssue>,
    },
    /// A target is duplicated, or names no area or no track (`text-target-invalid`, 9.1
    /// item 4).
    #[error("invalid targets: {}", list(.targets.iter().map(|i| i.target)))]
    #[non_exhaustive]
    TargetInvalid {
        /// Every invalid target, in request order.
        targets: Vec<InvalidTarget>,
    },
    /// An edited container is not on the disc: no `SACDText` for a disc text edit, or no
    /// `SACDTTxt` for a track text edit (`text-container-missing`, 9.4 item 7).
    #[error("text containers missing: {}", list(.containers.iter()))]
    #[non_exhaustive]
    ContainerMissing {
        /// The missing containers, in the order of 9.10: the disc, then each slot's area
        /// and tracks.
        containers: Vec<TextContainer>,
    },
    /// An edited container's existing layout is not one this specification rewrites, or a
    /// sector to be written lies in another structure's range, is written twice, or the
    /// TOC-1 and TOC-2 of an edited area share a sector (`text-layout-unsupported`, 9.4
    /// items 6 and 8).
    #[error("text layout not supported: {}", list(.issues.iter().map(|i| i.container)))]
    #[non_exhaustive]
    LayoutUnsupported {
        /// The problems found.
        issues: Vec<LayoutIssue>,
    },
    /// Characters of the new values that the container's character set can't represent
    /// (`text-unrepresentable-character`, 9.4 item 9 and 9.7). It comes before
    /// [`TextRewriteRefusal::DoesNotFit`]: no container is then packed or sized.
    #[error("{} characters can't be represented", .characters.len())]
    #[non_exhaustive]
    UnrepresentableCharacter {
        /// Every such character of every edit, in the order of 9.10: the disc's, then
        /// slot `2ch`'s, then `mch`'s (area text before track text); within a container
        /// by item index (for track text by track number, then item type), then by
        /// character index.
        characters: Vec<Unrepresentable>,
    },
    /// The repacked text does not fit a container, or a track's item list would hold more
    /// than 255 items (`text-does-not-fit`, 9.4 item 10, 9.5.3 item 2 and 9.6).
    #[error("text does not fit: {}", list(.overflows.iter().map(|i| i.container)))]
    #[non_exhaustive]
    DoesNotFit {
        /// Every container that overflows, with the bytes it needs and its limit, in the
        /// order of 9.10 (the disc, then each slot's area and tracks).
        overflows: Vec<Overflow>,
        /// Every track whose list would hold more than 255 items.
        item_counts: Vec<ItemCountOverflow>,
    },
}

fn list<T: fmt::Display>(items: impl Iterator<Item = T>) -> String {
    items.map(|i| i.to_string()).collect::<Vec<_>>().join(", ")
}

impl TextRewriteRefusal {
    /// The refusal code of specification 9, 9.10, such as `toc-copies-differ`.
    pub fn code(&self) -> &'static str {
        match self {
            TextRewriteRefusal::SectorFormatUnsupported { .. } => "sector-format-unsupported",
            TextRewriteRefusal::TocCopiesDiffer { .. } => "toc-copies-differ",
            TextRewriteRefusal::TargetInvalid { .. } => "text-target-invalid",
            TextRewriteRefusal::ContainerMissing { .. } => "text-container-missing",
            TextRewriteRefusal::LayoutUnsupported { .. } => "text-layout-unsupported",
            TextRewriteRefusal::UnrepresentableCharacter { .. } => "text-unrepresentable-character",
            TextRewriteRefusal::DoesNotFit { .. } => "text-does-not-fit",
        }
    }
}

impl From<TextRewriteRefusal> for Error {
    fn from(r: TextRewriteRefusal) -> Self {
        Error::TextRewriteRefused(Box::new(r))
    }
}

/// The text channel counts of an edited area (specification 9, 9.8 item 3).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct AreaChannels {
    /// The area's slot.
    pub slot: Slot,
    /// The stored text channel count (area TOC offset 80).
    pub text_channel_count: u8,
    /// The number of `SACDTTxt` sectors in the area TOC's sub-structure chain; only the
    /// first is edited.
    pub track_text_sectors: usize,
}

/// One edited container of a plan: where its copies are, and its sector before and after.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ContainerPlan {
    container: TextContainer,
    lsns: Vec<u64>,
    original: Vec<u8>,
    packed: Vec<u8>,
    needed_bytes: usize,
}

impl ContainerPlan {
    /// The container.
    pub fn container(&self) -> TextContainer {
        self.container
    }

    /// The LSN of every stored copy, each written with the same bytes (specification 9,
    /// 9.3 and 9.9 item 2): LSN 511, 521 and 531 for disc text; TOC-1's sector, then
    /// TOC-2's when the area has one, for area and track text.
    pub fn lsns(&self) -> &[u64] {
        &self.lsns
    }

    /// The container's 2048-byte sector as stored now, the same in every copy.
    pub fn original(&self) -> &[u8] {
        &self.original
    }

    /// The container's 2048-byte sector after the rewrite (specification 9, 9.5).
    pub fn packed(&self) -> &[u8] {
        &self.packed
    }

    /// The bytes its repacked text takes in the storage region (`needed_bytes`, 9.6 item 1).
    pub fn needed_bytes(&self) -> usize {
        self.needed_bytes
    }

    /// The storage region's capacity (`limit_bytes`, 9.6).
    pub fn limit_bytes(&self) -> usize {
        self.container.limit_bytes()
    }

    /// Whether the sector after the rewrite is the sector as stored now.
    pub fn is_unchanged(&self) -> bool {
        self.original == self.packed
    }
}

/// One edit of a plan: its item's stored bytes before and after.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FieldPlan {
    target: TextTarget,
    value: String,
    before: Option<Vec<u8>>,
    after: Option<Vec<u8>>,
}

impl FieldPlan {
    /// The edit's target.
    pub fn target(&self) -> TextTarget {
        self.target
    }

    /// The item's text bytes as stored now (for track text, those of its last item of that
    /// type), or `None` if it is absent.
    pub fn stored_before(&self) -> Option<&[u8]> {
        self.before.as_deref()
    }

    /// The new value encoded in the container's character set (specification 9, 9.7), or
    /// `None` if the edit removes the item.
    pub fn stored_after(&self) -> Option<&[u8]> {
        self.after.as_deref()
    }

    /// The requested value; empty if the edit removes the item.
    pub fn value(&self) -> &str {
        &self.value
    }

    /// Whether the item's text bytes stay as they are.
    pub fn is_unchanged(&self) -> bool {
        self.before == self.after
    }
}

/// One sector write of a plan ([`TextRewritePlan::sector_writes`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct SectorWrite<'a> {
    /// The logical sector.
    pub lsn: u64,
    /// The byte offset of its 2048 data bytes in the image file, `lsn x P + D`
    /// (specification 1, 1.3).
    pub offset: u64,
    /// The 2048 bytes.
    pub data: &'a [u8],
    /// The 2048 bytes stored there when planned ([`ContainerPlan::original`]).
    pub original: &'a [u8],
}

/// A planned text rewrite that passed every check of specification 9 ([`plan`]).
///
/// It lists every edited container with the sector it gets in each stored copy, every
/// edit with its encoded bytes, and the text channel counts of 9.8 item 3. Nothing has
/// been written.
///
/// # Applying a plan
///
/// [`TextRewritePlan::apply_to_copy`] writes the rewritten image to a new file and leaves
/// the source as it is:
///
/// 1. It refuses if the target exists, unless [`CopyOptions::with_overwrite`] allows it,
///    and always if the target is the source file.
/// 2. It reads every sector the plan writes from the source and compares it with the bytes
///    planned over ([`SectorWrite::original`]), and the source's length with
///    [`TextRewritePlan::image_len`]. If anything differs, the image changed since it was
///    planned, and nothing is written ([`TextRewriteFailure::SourceChanged`]).
/// 3. It copies the source to a new temporary file in the target's directory, compares
///    the copied sectors with the plan again, writes the plan's sectors over them
///    ([`TextRewritePlan::sector_writes`]), and syncs the file to storage.
/// 4. It verifies the temporary file, re-opened by its path ([`TextRewritePlan::verify`],
///    specification 9, 9.9 item 5).
/// 5. It renames the temporary file to the target, replacing an existing target only with
///    the overwrite option, and syncs the directory (on Unix).
///
/// Any failure removes the temporary file, so the target is never a partial or unverified
/// image: it is either absent (or, with the overwrite option, the file it was before), or
/// the verified result. [`TextRewritePlan::write_copy`] is steps 2 and 3 for any reader and
/// writer, without the temporary file and the rename.
///
/// ```no_run
/// # fn main() -> Result<(), scarletbook::Error> {
/// use scarletbook::rewrite::{CopyOptions, TextEdit, TextTarget};
/// use scarletbook::toc::DiscTextItem;
/// use scarletbook::Disc;
///
/// let mut disc = Disc::open(std::io::BufReader::new(std::fs::File::open("disc.iso")?))?;
/// let plan = disc.plan_text_rewrite(&[TextEdit::new(TextTarget::Disc(DiscTextItem::AlbumTitle), "Corrected")])?;
/// plan.apply_to_copy("disc.iso", "disc-edited.iso", CopyOptions::new())?;
/// # Ok(())
/// # }
/// ```
///
/// # Applying in place
///
/// [`TextRewritePlan::apply_in_place`] rewrites the image file itself. It is never chosen
/// by default: it is its own function, which takes [`InPlaceOptions`]. Specification 9
/// requires that either every planned sector write completes or no partial change is left
/// (9.9 item 4), and names writing and syncing an undo record before modifying the image
/// as one way to meet it; this is that way:
///
/// 1. It refuses if a file exists at the undo record's path
///    ([`TextRewriteFailure::UndoRecordExists`]). It reads every sector the plan writes
///    from the image and compares it with the bytes planned over, and the image's length
///    with the plan's, as [`apply_to_copy`](TextRewritePlan::apply_to_copy) does. If
///    anything differs, nothing is written ([`TextRewriteFailure::SourceChanged`]).
/// 2. It writes the undo record (below) to a temporary file in the record's directory,
///    syncs it, renames it to the record's path, and syncs the directory (on Unix). The
///    image has not been touched yet.
/// 3. It writes the plan's sectors over the image ([`TextRewritePlan::sector_writes`]),
///    and syncs the image.
/// 4. It verifies the image, re-opened by its path ([`TextRewritePlan::verify`],
///    specification 9, 9.9 item 5).
///
/// It returns the undo record's path, by default [`InPlaceOptions::default_undo_path`]
/// (the image's path with `.sbundo` appended), or the one given with
/// [`InPlaceOptions::with_undo_path`].
///
/// **After success, the undo record is kept.** It is the only way back to the original
/// text, so the library doesn't remove it: remove it once the rewrite is no longer to be
/// undone. Until then, another in-place rewrite of the image is refused at the same path
/// (step 1), so a record that may still be needed is never replaced.
///
/// **If writing or the verify fails** (step 3 or 4), it restores the image from the undo
/// record at once, as [`restore_from_undo`] does, then removes the record and returns
/// [`TextRewriteFailure::RolledBack`] with the cause. If that restore fails too, it
/// returns [`TextRewriteFailure::RollbackFailed`]; the image may then hold part of the
/// rewrite, and the record is kept for [`restore_from_undo`].
///
/// **If the process stops** during step 3 (a crash, a power cut), the image may hold
/// part of the rewrite, down to part of a sector, and the complete undo record is on
/// storage: [`restore_from_undo`] puts the image back. A stop during step 2 leaves the
/// image untouched, and at most a temporary file named after the record with a leading
/// `.` and a `.sbtmp` suffix, never a partial record.
///
/// No other process may write to the image meanwhile; this is not checked.
///
/// ```no_run
/// # fn main() -> Result<(), scarletbook::Error> {
/// use scarletbook::rewrite::{self, InPlaceOptions, TextEdit, TextTarget};
/// use scarletbook::toc::DiscTextItem;
/// use scarletbook::Disc;
///
/// let mut disc = Disc::open(std::io::BufReader::new(std::fs::File::open("disc.iso")?))?;
/// let plan = disc.plan_text_rewrite(&[TextEdit::new(TextTarget::Disc(DiscTextItem::AlbumTitle), "Corrected")])?;
/// drop(disc);
/// let undo = plan.apply_in_place("disc.iso", InPlaceOptions::new())?;
/// // Later, to undo the rewrite (or after a crash during it):
/// rewrite::restore_from_undo("disc.iso", &undo)?;
/// std::fs::remove_file(undo)?;
/// # Ok(())
/// # }
/// ```
///
/// # The undo record
///
/// A small binary file, little-endian, version 1:
///
/// | Offset | Size | Field |
/// |---|---|---|
/// | 0 | 8 | `SBTXUNDO` |
/// | 8 | 4 | version, 1 |
/// | 12 | 1 | sector format: 0 plain (2048 bytes), 1 raw 2054-byte |
/// | 13 | 3 | 0 |
/// | 16 | 8 | the image's length in bytes |
/// | 24 | 4 | sectors `n`, 0 to 64 (0 for an empty plan) |
/// | 28 | 4 | context ranges `c`, 0 to 8 |
/// | 32 | 8 | FNV-1a (64-bit) of the `n` sectors' original bytes, in order |
/// | 40 | 8 | FNV-1a (64-bit) of the context sectors (below) |
/// | 48 | 16 `c` | context ranges: first LSN (8), sector count (8, at most 65 535) |
/// | | 4104 `n` | by increasing LSN: LSN (8), the sector's original 2048 bytes, its written 2048 bytes |
/// | | 8 | FNV-1a (64-bit) of every byte before |
///
/// The context ranges are every TOC copy the reader found in the image (the three master
/// TOC copies as one range, and each area's TOC-1 and TOC-2), where any other change to
/// descriptive text would show. Their digest runs over each of their sectors, by range
/// and LSN, except the `n` sectors: the sector's LSN (8 bytes), then its stored bytes
/// (all `P` of them), or nothing more if the image is too short to hold it. The digests
/// detect accidental mismatches, not deliberate ones.
///
/// # Restoring from the undo record
///
/// [`restore_from_undo`] reads the record and refuses it, writing nothing, if it is not
/// an undo record, is of another version, or is damaged (its length, its checksum, its
/// originals digest; [`TextRewriteFailure::UndoRecordInvalid`]). It then refuses, writing
/// nothing, an image the record does not match ([`TextRewriteFailure::UndoRecordMismatch`]):
/// one of another length, one with a byte in a recorded sector that is neither the
/// original nor the written value (another image, or another rewrite since), or one whose
/// context sectors changed (another change to its TOCs since). An image after none, part
/// or all of the rewrite matches. It then writes every original sector back, syncs the
/// image and re-reads those sectors through the file, failing with
/// [`TextRewriteFailure::RestoreFailed`] if any differs. Restoring twice is harmless, and
/// the record is kept. The record of an empty plan (an empty request, which plans no
/// container) holds no sectors: restoring from it makes the same checks and writes
/// nothing.
///
/// Audio sectors are not part of the record: a change to them since is not detected,
/// and not undone.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TextRewritePlan {
    format: SectorFormat,
    image_len: u64,
    master_text_channel_count: u8,
    areas: Vec<AreaChannels>,
    containers: Vec<ContainerPlan>,
    fields: Vec<FieldPlan>,
    /// The track count of each slot's area when planned, `None` if the slot yields none
    /// (in [`Slot::ALL`] order), for the verify (9.9 item 5).
    track_counts: [Option<usize>; 2],
    /// The TOC ranges, as `(first LSN, sector count)`, whose sectors the plan does not
    /// write must stay as they are (9.9 items 3 and 5), and the digest of those sectors
    /// when planned ([`kept_digest`]).
    kept_ranges: Vec<(u64, u64)>,
    kept_digest: u64,
}

impl TextRewritePlan {
    /// The image's sector format: plain or raw 2054-byte (specification 9, 9.2).
    pub fn sector_format(&self) -> SectorFormat {
        self.format
    }

    /// The image file's length in bytes when planned; a rewrite never changes it.
    pub fn image_len(&self) -> u64 {
        self.image_len
    }

    /// The master TOC's stored text channel count (offset 128, specification 9, 9.8 item
    /// 3). Only the first channel is edited.
    pub fn master_text_channel_count(&self) -> u8 {
        self.master_text_channel_count
    }

    /// The text channel counts of every edited slot, whatever its edits, in slot order
    /// (9.8 item 3). A slot without edits is not listed.
    pub fn area_channels(&self) -> &[AreaChannels] {
        &self.areas
    }

    /// Every edited container, in the order disc, then by slot area and tracks.
    pub fn containers(&self) -> &[ContainerPlan] {
        &self.containers
    }

    /// The plan of one container, if it is edited.
    pub fn container(&self, container: TextContainer) -> Option<&ContainerPlan> {
        self.containers.iter().find(|c| c.container == container)
    }

    /// Every edit, in request order.
    pub fn fields(&self) -> &[FieldPlan] {
        &self.fields
    }

    /// Every LSN to be written, in increasing order.
    pub fn changed_lsns(&self) -> Vec<u64> {
        let mut lsns: Vec<u64> = self.containers.iter().flat_map(|c| c.lsns.iter().copied()).collect();
        lsns.sort_unstable();
        lsns
    }

    /// Every sector write, in increasing LSN order: each stored copy of each edited
    /// container with its new 2048 bytes. Every other byte of the image stays as it is
    /// (specification 9, 9.9 item 3), including bytes 0 to 5 of each raw 2054-byte sector.
    pub fn sector_writes(&self) -> impl Iterator<Item = SectorWrite<'_>> + '_ {
        let (p, d) = (self.format.stored_size(), self.format.data_offset());
        let mut writes: Vec<SectorWrite<'_>> = self
            .containers
            .iter()
            .flat_map(|c| {
                c.lsns.iter().map(move |&lsn| SectorWrite {
                    lsn,
                    offset: lsn.saturating_mul(p).saturating_add(d),
                    data: &c.packed,
                    original: &c.original,
                })
            })
            .collect();
        writes.sort_unstable_by_key(|w| w.lsn);
        writes.into_iter()
    }
}

impl<R: Read + Seek> Disc<R> {
    /// Plans a text rewrite of this disc's image (specification 9) without writing: see
    /// [`plan`].
    ///
    /// # Errors
    ///
    /// As [`plan`].
    pub fn plan_text_rewrite(&mut self, edits: &[TextEdit]) -> Result<TextRewritePlan, Error> {
        plan(self.image_mut(), edits)
    }
}

/// Plans a text rewrite of `image` (specification 9) without writing to it.
///
/// It reads the TOC again (9.4 item 1) as a reader that does not recover, whatever
/// [`crate::ImageOptions::with_toc_recovery`] `image` was opened with, the three master TOC copies and both TOC copies
/// of each edited area, then checks, in the order of 9.4: the sector format (9.2), the
/// targets (9.1 item 4), the copies (9.4 items 4 and 5), the sectors to be written
/// (item 6), the containers (items 7 and 8), the characters of each new value (item 9,
/// 9.7), and the size of each edited container, packed (item 10, 9.5 and 9.6). Containers
/// without an edit are not part of the plan.
///
/// # Errors
///
/// - [`Error::TextRewriteRefused`] with the refusal of 9.10 that applies: the first of
///   9.4's checks that fails, then unrepresentable characters, then text that does not
///   fit.
/// - The rejections of specification 7, 7.7.1, if the image is not readable (9.4 item 1)
///   without TOC recovery: also for an image a [`Disc`] opened with recovery reads.
/// - [`Error::Io`] if the reader fails other than by a missing or unreadable sector,
///   [`Error::Cancelled`] if cancellation was requested.
pub fn plan<R: Read + Seek>(image: &mut Image<R>, edits: &[TextEdit]) -> Result<TextRewritePlan, Error> {
    image.check_cancel()?;
    let result = plan_inner(image, edits);
    // The raw reads' buffer is not kept (as after `Disc::from_image`).
    image.release_buffer();
    match &result {
        Ok(p) => sb_log!(image.log(), Info, "text rewrite planned: LSNs {:?}", p.changed_lsns()),
        Err(e) => sb_log!(image.log(), Info, "text rewrite not planned: {e}"),
    }
    result
}

/// An edited area: its slot's pointers, its TOC-1 and what the walk found in it.
struct EditedArea {
    slot: Slot,
    toc1_lsn: u64,
    toc2_lsn: u64,
    z: Vec<u8>,
    chain: toc::Chain,
    track_count: usize,
    charset: u8,
    text_channel_count: u8,
}

impl EditedArea {
    /// The LSNs of a sector of the area TOC at byte offset `at`, in each copy.
    fn lsns(&self, at: usize) -> Vec<u64> {
        let k = (at / SECTOR_SIZE) as u64;
        let mut lsns = vec![self.toc1_lsn + k];
        if self.toc2_lsn != 0 {
            lsns.push(self.toc2_lsn + k);
        }
        lsns
    }

    fn sector(&self, at: usize) -> &[u8] {
        self.z.get(at..at + SECTOR_SIZE).unwrap_or(&[])
    }
}

/// An edited container that is on the disc: the LSNs of its copies and its sector.
struct Present<'a> {
    container: TextContainer,
    lsns: Vec<u64>,
    sector: &'a [u8],
    area: Option<&'a EditedArea>,
}

fn plan_inner<R: Read + Seek>(img: &mut Image<R>, edits: &[TextEdit]) -> Result<TextRewritePlan, Error> {
    // 9.4 item 1: the image as a reader that does not recover reads it (specification 1,
    // 1.5.3 item 7), whatever recovery `img` was opened with: an image that only recovery
    // reads is refused with the error of such a reader.
    let (toc, _, _, _) = toc::read_toc(img, false)?;

    // Item 2 (9.2).
    match toc.sector_format {
        SectorFormat::Plain | SectorFormat::Raw2054 => {}
        format => return Err(TextRewriteRefusal::SectorFormatUnsupported { format }.into()),
    }

    // Item 3 (9.1 item 4).
    check_targets(&toc, edits)?;

    // Item 4: every master TOC copy, read as one 10-sector read each.
    let mut copies = Vec::new();
    let Some(master) = read_run(img, u64::from(MASTER_TOC_LSN), 10)? else {
        // The reader's read of the same sectors succeeded a moment ago.
        return Err(TextRewriteRefusal::TocCopiesDiffer {
            copies: vec![TocCopyIssue { copy: TocCopy::Master(1), unreadable: true }],
        }
        .into());
    };
    for (n, lsn) in [(2u8, 520u64), (3, 530)] {
        match read_run(img, lsn, 10)? {
            None => copies.push(TocCopyIssue { copy: TocCopy::Master(n), unreadable: true }),
            Some(copy) if copy != master => {
                copies.push(TocCopyIssue { copy: TocCopy::Master(n), unreadable: false });
            }
            Some(_) => {}
        }
    }
    if !copies.is_empty() {
        return Err(TextRewriteRefusal::TocCopiesDiffer { copies }.into());
    }

    // Item 5: both copies of each edited area.
    let mut areas = Vec::new();
    for slot in Slot::ALL {
        if !edits.iter().any(|e| matches!(e.target.container(), TextContainer::Area(s) | TextContainer::Tracks(s) if s == slot))
        {
            continue;
        }
        // The targets were checked: the slot yields an area.
        let Some(area) = toc.area(slot) else { continue };
        let ptr = toc.master.pointer(slot);
        let t = usize::from(ptr.toc_sectors);
        let Some(z) = read_run(img, u64::from(ptr.toc1_lsn), t)? else {
            // Every copy that fails is named (9.4 item 5): a TOC-2 that can't be read
            // either is named by itself.
            copies.push(TocCopyIssue { copy: TocCopy::Toc1(slot), unreadable: true });
            if ptr.toc2_lsn != 0 && read_run(img, u64::from(ptr.toc2_lsn), t)?.is_none() {
                copies.push(TocCopyIssue { copy: TocCopy::Toc2(slot), unreadable: true });
            }
            continue;
        };
        if ptr.toc2_lsn != 0 {
            match read_run(img, u64::from(ptr.toc2_lsn), t)? {
                None => copies.push(TocCopyIssue { copy: TocCopy::Toc2(slot), unreadable: true }),
                Some(b) if b != z => {
                    copies.push(TocCopyIssue { copy: TocCopy::Toc1(slot), unreadable: false });
                    copies.push(TocCopyIssue { copy: TocCopy::Toc2(slot), unreadable: false });
                }
                Some(_) => {}
            }
        }
        let chain = toc::walk(&z);
        areas.push(EditedArea {
            slot,
            toc1_lsn: u64::from(ptr.toc1_lsn),
            toc2_lsn: u64::from(ptr.toc2_lsn),
            z,
            chain,
            track_count: area.tracks.len(),
            charset: area.text_charset,
            text_channel_count: area.text_channel_count,
        });
    }
    if !copies.is_empty() {
        return Err(TextRewriteRefusal::TocCopiesDiffer { copies }.into());
    }

    // The edited containers that exist, with the LSNs of their copies and their sector, in
    // the order of the report lists (9.10): disc, then each slot's area and tracks.
    let edited: Vec<TextContainer> = {
        let mut v: Vec<TextContainer> = edits.iter().map(|e| e.target.container()).collect();
        v.sort_unstable_by_key(|&c| report_order(c));
        v.dedup();
        v
    };
    let disc_sector = master.get(SECTOR_SIZE..2 * SECTOR_SIZE).unwrap_or(&[]);
    let mut missing = Vec::new();
    let mut present: Vec<Present<'_>> = Vec::new();
    for &c in &edited {
        match c {
            TextContainer::Disc => {
                if disc_sector.get(..8) == Some(b"SACDText") {
                    present.push(Present {
                        container: c,
                        lsns: vec![511, 521, 531],
                        sector: disc_sector,
                        area: None,
                    });
                } else {
                    // Its sectors are still checked by item 6.
                    missing.push(c);
                }
            }
            TextContainer::Area(slot) | TextContainer::Tracks(slot) => {
                let Some(a) = areas.iter().find(|a| a.slot == slot) else { continue };
                let at = match c {
                    TextContainer::Tracks(_) => match a.chain.ttxt {
                        Some(p) => p,
                        None => {
                            missing.push(c);
                            continue;
                        }
                    },
                    _ => 0,
                };
                present.push(Present { container: c, lsns: a.lsns(at), sector: a.sector(at), area: Some(a) });
            }
        }
    }

    // Item 6: the sectors to be written overlap nothing else. A disc text edit always has
    // its three sectors here; a track text edit without `SACDTTxt` has none.
    let mut writes: Vec<ToWrite> = present
        .iter()
        .map(|p| ToWrite { container: p.container, lsns: p.lsns.clone(), slot: p.area.map(|a| a.slot) })
        .collect();
    if missing.contains(&TextContainer::Disc) {
        writes.insert(0, ToWrite { container: TextContainer::Disc, lsns: vec![511, 521, 531], slot: None });
    }
    let mut layout = overlaps(&toc, &areas, &edited, &writes);
    if !layout.is_empty() {
        return Err(TextRewriteRefusal::LayoutUnsupported { issues: layout }.into());
    }

    // Item 7.
    if !missing.is_empty() {
        return Err(TextRewriteRefusal::ContainerMissing { containers: missing }.into());
    }

    // Item 8.
    for &Present { container: c, sector, area, .. } in &present {
        let problems = match c {
            TextContainer::Disc => string_layout(sector, 16, 16, 48, 64),
            TextContainer::Area(_) => string_layout(sector, 144, 4, 152, 256),
            TextContainer::Tracks(_) => {
                track_layout(sector, area.map_or(0, |a| a.track_count)).err().into_iter().collect()
            }
        };
        layout.extend(problems.into_iter().map(|problem| LayoutIssue { container: c, problem }));
    }
    if !layout.is_empty() {
        return Err(TextRewriteRefusal::LayoutUnsupported { issues: layout }.into());
    }

    // Item 9 (9.7): every new value, encoded in its container's character set. It comes
    // before item 10: a value without an encoding has no size, so nothing is packed.
    let mut bad = Vec::new();
    let mut fields = Vec::with_capacity(edits.len());
    for e in edits {
        let charset = match e.target.container() {
            TextContainer::Disc => toc.master.text_charset,
            TextContainer::Area(slot) | TextContainer::Tracks(slot) => {
                areas.iter().find(|a| a.slot == slot).map_or(0, |a| a.charset)
            }
        };
        let mut chars = Vec::new();
        let bytes = text::encode(&e.value, charset, &mut chars);
        bad.extend(chars.into_iter().map(|(index, character)| Unrepresentable {
            target: e.target,
            index,
            character,
        }));
        fields.push(FieldPlan {
            target: e.target,
            value: e.value.clone(),
            before: None,
            after: (!e.value.is_empty()).then_some(bytes),
        });
    }
    if !bad.is_empty() {
        // 9.10: disc first, then each slot; within a container by item, then character.
        bad.sort_by_key(|u| (report_order(u.target.container()), item_order(u.target), u.index));
        return Err(TextRewriteRefusal::UnrepresentableCharacter { characters: bad }.into());
    }

    // Item 10 (9.5 and 9.6): pack every edited container, then check every one fits.
    let mut overflows = Vec::new();
    let mut item_counts = Vec::new();
    let mut containers = Vec::new();
    for &Present { container: c, ref lsns, sector, area } in &present {
        let packed = match c {
            TextContainer::Disc | TextContainer::Area(_) => {
                let (table, count) = if c == TextContainer::Disc { (16, 16) } else { (144, 4) };
                let mut values: Vec<Option<Vec<u8>>> =
                    (0..count).map(|i| existing_string(sector, table, i)).collect();
                for (e, f) in edits.iter().zip(&mut fields) {
                    let index = match e.target {
                        TextTarget::Disc(item) if c == TextContainer::Disc => {
                            item_index(DiscTextItem::ALL, item)
                        }
                        TextTarget::Area(_, item) if e.target.container() == c => {
                            item_index(AreaTextItem::ALL, item)
                        }
                        _ => continue,
                    };
                    if let Some(v) = values.get_mut(index) {
                        f.before = v.clone();
                        v.clone_from(&f.after);
                    }
                }
                pack_strings(sector, c, table, &values)
            }
            TextContainer::Tracks(slot) => {
                let track_count = area.map_or(0, |a| a.track_count);
                let mut lists = track_lists(sector, track_count);
                // Per track, the edits in ascending order of item type (9.5.3 item 1).
                let mut by_track: BTreeMap<usize, Vec<(u8, usize)>> = BTreeMap::new();
                for (k, e) in edits.iter().enumerate() {
                    if let TextTarget::Track { slot: s, track, item } = e.target {
                        if s == slot {
                            let i = (track as usize).saturating_sub(1);
                            by_track.entry(i).or_default().push((item.type_byte(), k));
                        }
                    }
                }
                for (i, mut list_edits) in by_track {
                    list_edits.sort_unstable();
                    let Some(list) = lists.get_mut(i) else { continue };
                    for (ty, k) in list_edits {
                        let Some(f) = fields.get_mut(k) else { continue };
                        f.before = list.iter().rev().find(|it| it.0 == ty).map(|it| it.2.clone());
                        apply_track_edit(list, ty, f.after.as_deref());
                    }
                }
                for (i, list) in lists.iter().enumerate() {
                    if list.len() > 255 {
                        let track = u8::try_from(i + 1).unwrap_or(u8::MAX);
                        item_counts.push(ItemCountOverflow { slot, track, items: list.len() });
                    }
                }
                pack_tracks(sector, &lists)
            }
        };
        if packed.needed_bytes > c.limit_bytes() {
            overflows.push(Overflow {
                container: c,
                needed_bytes: packed.needed_bytes,
                limit_bytes: c.limit_bytes(),
            });
        }
        containers.push(ContainerPlan {
            container: c,
            lsns: lsns.clone(),
            original: sector.to_vec(),
            packed: packed.sector.unwrap_or_default(),
            needed_bytes: packed.needed_bytes,
        });
    }
    if !overflows.is_empty() || !item_counts.is_empty() {
        return Err(TextRewriteRefusal::DoesNotFit { overflows, item_counts }.into());
    }

    // 9.9 item 5: the TOC sectors that are not written, for the verify to compare with
    // the input. Those of every used slot, edited or not: the copies of an unedited slot
    // are not compared with each other, only with what they were (9.4 item 5).
    let mut kept_ranges = vec![(u64::from(MASTER_TOC_LSN), 30)];
    for slot in Slot::ALL {
        let ptr = toc.master.pointer(slot);
        if !ptr.is_used() {
            continue;
        }
        for lsn in [ptr.toc1_lsn, ptr.toc2_lsn] {
            if lsn != 0 {
                kept_ranges.push((u64::from(lsn), u64::from(ptr.toc_sectors)));
            }
        }
    }
    let written: Vec<u64> = containers.iter().flat_map(|c| c.lsns.iter().copied()).collect();
    let kept_digest = kept_digest(img, &kept_ranges, &written)?;

    Ok(TextRewritePlan {
        format: toc.sector_format,
        image_len: img.len(),
        master_text_channel_count: toc.master.text_channel_count,
        areas: areas
            .iter()
            .map(|a| AreaChannels {
                slot: a.slot,
                text_channel_count: a.text_channel_count,
                track_text_sectors: a.chain.ttxt_count,
            })
            .collect(),
        containers,
        fields,
        track_counts: Slot::ALL.map(|slot| toc.area(slot).map(|a| a.tracks.len())),
        kept_ranges,
        kept_digest,
    })
}

/// FNV-1a (64-bit) of every sector of `ranges` that is not in `written`, range by range:
/// each sector's LSN, then its 2048 bytes, or the LSN alone if it is not in the image or
/// can't be read. One sector is read at a time.
fn kept_digest<R: Read + Seek>(
    img: &mut Image<R>,
    ranges: &[(u64, u64)],
    written: &[u64],
) -> Result<u64, Error> {
    let mut buf = vec![0u8; SECTOR_SIZE];
    let mut h = in_place::FNV_START;
    for &(first, count) in ranges {
        for lsn in first..first.saturating_add(count) {
            if written.contains(&lsn) {
                continue;
            }
            h = in_place::fnv(h, &lsn.to_le_bytes());
            match img.read_into(lsn, &mut buf) {
                Ok(ReadOutcome::Ok) => h = in_place::fnv(h, &buf),
                Ok(ReadOutcome::OutOfRange) => {}
                Err(e) if is_unreadable_error(&e) => {}
                Err(e) => return Err(Error::Io(e)),
            }
        }
    }
    Ok(h)
}

/// 9.1 item 4: every target names an existing area and track, once.
fn check_targets(toc: &Toc, edits: &[TextEdit]) -> Result<(), Error> {
    let mut invalid = Vec::new();
    let mut seen = HashMap::new();
    for e in edits {
        let problem = match e.target {
            TextTarget::Disc(_) => None,
            TextTarget::Area(slot, _) => toc.area(slot).is_none().then_some(TargetProblem::NoArea),
            TextTarget::Track { slot, track, .. } => match toc.area(slot) {
                None => Some(TargetProblem::NoArea),
                Some(area) => {
                    let track_count = area.tracks.len();
                    (track == 0 || track as usize > track_count)
                        .then_some(TargetProblem::NoTrack { track_count })
                }
            },
        };
        let problem = match (problem, seen.insert(e.target, ())) {
            (Some(p), _) => Some(p),
            (None, Some(())) => Some(TargetProblem::Duplicate),
            (None, None) => None,
        };
        if let Some(problem) = problem {
            invalid.push(InvalidTarget { target: e.target, problem });
        }
    }
    if invalid.is_empty() {
        Ok(())
    } else {
        Err(TextRewriteRefusal::TargetInvalid { targets: invalid }.into())
    }
}

/// Reads `count` sectors at `lsn`: `None` if they are not all in the image, or the reader
/// reports one unreadable (specification 9, 9.4: "cannot be read in full").
fn read_run<R: Read + Seek>(img: &mut Image<R>, lsn: u64, count: usize) -> Result<Option<Vec<u8>>, Error> {
    let mut buf = vec![0u8; count * SECTOR_SIZE];
    match img.read_into(lsn, &mut buf) {
        Ok(ReadOutcome::Ok) => Ok(Some(buf)),
        Ok(ReadOutcome::OutOfRange) => Ok(None),
        Err(e) if is_unreadable_error(&e) => Ok(None),
        Err(e) => Err(Error::Io(e)),
    }
}

/// The order of the report lists of specification 9, 9.10: the disc, then slot `2ch`, then
/// `mch`, and in a slot its area text before its track text.
fn report_order(c: TextContainer) -> (usize, usize) {
    let slot = |s: Slot| Slot::ALL.iter().position(|&x| x == s).unwrap_or(0) + 1;
    match c {
        TextContainer::Disc => (0, 0),
        TextContainer::Area(s) => (slot(s), 0),
        TextContainer::Tracks(s) => (slot(s), 1),
    }
}

/// The order of an edit's item within its container (9.10): the item index, or for track
/// text the track number, then the item type.
fn item_order(t: TextTarget) -> (u32, u8) {
    match t {
        TextTarget::Disc(item) => (u32::try_from(item_index(DiscTextItem::ALL, item)).unwrap_or(u32::MAX), 0),
        TextTarget::Area(_, item) => {
            (u32::try_from(item_index(AreaTextItem::ALL, item)).unwrap_or(u32::MAX), 0)
        }
        TextTarget::Track { track, item, .. } => (track, item.type_byte()),
    }
}

/// The sectors an edited container writes (9.9 item 2), for 9.4 item 6.
struct ToWrite {
    container: TextContainer,
    lsns: Vec<u64>,
    /// The slot of an area or track text container.
    slot: Option<Slot>,
}

/// 9.4 item 6. The ranges are the three master TOC copies, TOC-1 and TOC-2 of every used
/// slot (edited or not, skipped or not), and the audio range of every area the reader
/// yields. The check fails if (a) a sector to be written lies in any range but its own
/// copy's, (b) a sector is written twice, or (c) TOC-1 and TOC-2 of an edited slot share a
/// sector, whether or not one is written. Nothing else is checked.
fn overlaps(
    toc: &Toc,
    areas: &[EditedArea],
    edited: &[TextContainer],
    writes: &[ToWrite],
) -> Vec<LayoutIssue> {
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Owner {
        Master(u8),
        Copy(Slot, u8),
        Audio(Slot),
    }
    let mut ranges: Vec<(u64, u64, Owner)> = Vec::new();
    for (n, start) in [(1u8, 510u64), (2, 520), (3, 530)] {
        ranges.push((start, start + 10, Owner::Master(n)));
    }
    for slot in Slot::ALL {
        let ptr = toc.master.pointer(slot);
        if !ptr.is_used() {
            continue;
        }
        let t = u64::from(ptr.toc_sectors);
        ranges.push((u64::from(ptr.toc1_lsn), u64::from(ptr.toc1_lsn) + t, Owner::Copy(slot, 1)));
        if ptr.toc2_lsn != 0 {
            ranges.push((u64::from(ptr.toc2_lsn), u64::from(ptr.toc2_lsn) + t, Owner::Copy(slot, 2)));
        }
    }
    for area in &toc.areas {
        ranges.push((
            u64::from(area.audio_start_lsn),
            u64::from(area.audio_end_lsn) + 1,
            Owner::Audio(area.slot),
        ));
    }
    let mut issues = Vec::new();
    // (c): named on the slot's first edited container, at the first shared sector.
    for a in areas {
        if a.toc2_lsn == 0 {
            continue;
        }
        let t = u64::from(toc.master.pointer(a.slot).toc_sectors);
        let shared = a.toc1_lsn.max(a.toc2_lsn);
        if shared < (a.toc1_lsn + t).min(a.toc2_lsn + t) {
            if let Some(&container) = edited
                .iter()
                .find(|c| matches!(c, TextContainer::Area(s) | TextContainer::Tracks(s) if *s == a.slot))
            {
                issues.push(LayoutIssue { container, problem: LayoutProblem::SectorOverlap { lsn: shared } });
            }
        }
    }
    // (a) and (b).
    let mut written: Vec<u64> = Vec::new();
    for w in writes {
        for (k, &lsn) in w.lsns.iter().enumerate() {
            let copy = u8::try_from(k + 1).unwrap_or(u8::MAX);
            let home = match w.slot {
                None => Owner::Master(copy),
                Some(slot) => Owner::Copy(slot, copy),
            };
            let elsewhere =
                ranges.iter().any(|&(start, end, owner)| owner != home && (start..end).contains(&lsn));
            if elsewhere || written.contains(&lsn) {
                issues.push(LayoutIssue {
                    container: w.container,
                    problem: LayoutProblem::SectorOverlap { lsn },
                });
            }
            written.push(lsn);
        }
    }
    issues
}

fn be16(b: &[u8], at: usize) -> u16 {
    let get = |i: usize| b.get(i).copied().unwrap_or(0);
    u16::from_be_bytes([get(at), get(at + 1)])
}

/// The length of the string at `at` up to its 0x00, which must lie before the end of the
/// sector.
fn terminated(sector: &[u8], at: usize) -> Option<usize> {
    sector.get(at..)?.iter().position(|&b| b == 0)
}

/// 9.4 item 8 for `SACDText` and area text: `count` offsets at `table`, storage from
/// `start`, and the bytes `[start, gap_end)` that no string uses must be 0x00.
fn string_layout(
    sector: &[u8],
    table: usize,
    count: usize,
    start: usize,
    gap_end: usize,
) -> Vec<LayoutProblem> {
    let mut problems = Vec::new();
    let mut used = vec![false; gap_end.saturating_sub(start)];
    for entry in 0..count {
        let offset = be16(sector, table + 2 * entry);
        let at = usize::from(offset);
        if at == 0 {
            continue;
        }
        if !(start..SECTOR_SIZE).contains(&at) {
            problems.push(LayoutProblem::OffsetOutOfRange { entry, offset });
            continue;
        }
        let Some(len) = terminated(sector, at) else {
            problems.push(LayoutProblem::Unterminated { entry });
            continue;
        };
        // The string and its terminator.
        for i in at..=at + len {
            if let Some(u) = used.get_mut(i - start) {
                *u = true;
            }
        }
    }
    for (i, &u) in used.iter().enumerate() {
        let at = start + i;
        if !u && sector.get(at).copied().unwrap_or(0) != 0 {
            problems.push(LayoutProblem::UnusedByteNotZero { at });
        }
    }
    problems
}

/// An item of a track's list: type, reserved byte, text bytes (9.5.3 item 1).
type Item = (u8, u8, Vec<u8>);

/// One track's item list at offset `o` of a `SACDTTxt` sector, walked as specification 3,
/// 3.8.1 does but within the sector (9.4 item 8).
fn track_items(sector: &[u8], o: usize, track: u8) -> Result<Vec<Item>, LayoutProblem> {
    let past = LayoutProblem::ItemListPastSector { track };
    let k = sector.get(o).copied().unwrap_or(0);
    let mut q = o + 4;
    let mut items = Vec::with_capacity(usize::from(k));
    for j in 0..k {
        if q + 2 > SECTOR_SIZE {
            return Err(past);
        }
        let (ty, reserved) = (sector.get(q).copied().unwrap_or(0), sector.get(q + 1).copied().unwrap_or(0));
        q += 2;
        let len = terminated(sector, q).ok_or(past)?;
        items.push((ty, reserved, sector.get(q..q + len).unwrap_or_default().to_vec()));
        if j + 1 < k {
            let from = q + len;
            q = sector
                .get(from..)
                .and_then(|rest| rest.iter().position(|&x| x != 0))
                .map_or(SECTOR_SIZE, |n| from + n);
        }
    }
    Ok(items)
}

/// 9.4 item 8 for `SACDTTxt`.
fn track_layout(sector: &[u8], track_count: usize) -> Result<(), LayoutProblem> {
    let reserved = 8 + 2 * track_count;
    if let Some(n) = sector.get(reserved..520).and_then(|r| r.iter().position(|&b| b != 0)) {
        return Err(LayoutProblem::ReservedByteNotZero { at: reserved + n });
    }
    for entry in 0..track_count {
        let offset = be16(sector, 8 + 2 * entry);
        let o = usize::from(offset);
        if o == 0 {
            continue;
        }
        if !(520..SECTOR_SIZE).contains(&o) || o + 4 > SECTOR_SIZE {
            return Err(LayoutProblem::OffsetOutOfRange { entry, offset });
        }
        track_items(sector, o, u8::try_from(entry + 1).unwrap_or(u8::MAX))?;
    }
    Ok(())
}

/// Every track's item list, from a sector that passed [`track_layout`].
fn track_lists(sector: &[u8], track_count: usize) -> Vec<Vec<Item>> {
    (0..track_count)
        .map(|i| match usize::from(be16(sector, 8 + 2 * i)) {
            0 => Vec::new(),
            o => track_items(sector, o, 0).unwrap_or_default(),
        })
        .collect()
}

/// Applies one edit to a track's list (9.5.3 item 1).
fn apply_track_edit(list: &mut Vec<Item>, ty: u8, value: Option<&[u8]>) {
    let Some(bytes) = value else {
        list.retain(|it| it.0 != ty);
        return;
    };
    match list.iter().rposition(|it| it.0 == ty) {
        Some(last) => {
            // The last occurrence keeps its place and reserved byte; the others go.
            if let Some(it) = list.get_mut(last) {
                it.2 = bytes.to_vec();
            }
            let mut i = 0;
            list.retain(|it| {
                let keep = it.0 != ty || i == last;
                i += 1;
                keep
            });
        }
        None => list.push((ty, 0x20, bytes.to_vec())),
    }
}

/// The text bytes of item `i` of a `SACDText` or area text sector, or `None` if it is
/// absent (9.5.2 item 1).
fn existing_string(sector: &[u8], table: usize, i: usize) -> Option<Vec<u8>> {
    let at = usize::from(be16(sector, table + 2 * i));
    if at == 0 {
        return None;
    }
    let len = terminated(sector, at)?;
    (len > 0).then(|| sector.get(at..at + len).unwrap_or_default().to_vec())
}

fn item_index<T: PartialEq + Copy>(all: &[T], item: T) -> usize {
    all.iter().position(|&x| x == item).unwrap_or(usize::MAX)
}

/// A container's sector after packing, if it fits, and the bytes its text needs.
struct Packed {
    sector: Option<Vec<u8>>,
    needed_bytes: usize,
}

/// `aligned_str(b)` of 9.5.1 item 2.
fn aligned_str(b: usize) -> usize {
    4 * (b + 1).div_ceil(4)
}

/// `aligned_item(b)` of 9.5.1 item 2.
fn aligned_item(b: usize) -> usize {
    4 * (b + 3).div_ceil(4)
}

/// 9.5.2: packs `SACDText` or area text.
fn pack_strings(sector: &[u8], c: TextContainer, table: usize, values: &[Option<Vec<u8>>]) -> Packed {
    let start = c.storage_start();
    let mut pos = start;
    let mut placed: Vec<(&[u8], usize)> = Vec::new();
    let mut offsets = Vec::with_capacity(values.len());
    for v in values {
        let off = match v.as_deref() {
            None => 0,
            Some(b) => match placed.iter().find(|(p, _)| *p == b) {
                Some(&(_, at)) => at,
                None => {
                    placed.push((b, pos));
                    let at = pos;
                    pos += aligned_str(b.len());
                    at
                }
            },
        };
        offsets.push(off);
    }
    let needed_bytes = pos - start;
    if pos > SECTOR_SIZE {
        return Packed { sector: None, needed_bytes };
    }
    let mut out = sector.to_vec();
    for (i, &off) in offsets.iter().enumerate() {
        put(&mut out, table + 2 * i, &(off as u16).to_be_bytes());
    }
    fill_zero(&mut out, start);
    for (b, at) in placed {
        put(&mut out, at, b);
    }
    Packed { sector: Some(out), needed_bytes }
}

/// 9.5.3 items 3 to 7: packs `SACDTTxt`.
fn pack_tracks(sector: &[u8], lists: &[Vec<Item>]) -> Packed {
    let start = 520;
    let blocks: Vec<Option<Vec<u8>>> = lists
        .iter()
        .map(|list| {
            if list.is_empty() {
                return None;
            }
            let mut k = vec![list.len().min(255) as u8, 0, 0, 0];
            for (ty, reserved, raw) in list {
                k.push(*ty);
                k.push(*reserved);
                k.extend_from_slice(raw);
                k.resize(k.len() + aligned_item(raw.len()) - 2 - raw.len(), 0);
            }
            Some(k)
        })
        .collect();
    let mut pos = start;
    let mut placed: Vec<(&[u8], usize)> = Vec::new();
    let mut offsets = Vec::with_capacity(blocks.len());
    for b in &blocks {
        let off = match b.as_deref() {
            None => 0,
            Some(b) => match placed.iter().find(|(p, _)| *p == b) {
                Some(&(_, at)) => at,
                None => {
                    placed.push((b, pos));
                    let at = pos;
                    pos += b.len();
                    at
                }
            },
        };
        offsets.push(off);
    }
    let needed_bytes = pos - start;
    if pos > SECTOR_SIZE || lists.iter().any(|l| l.len() > 255) {
        return Packed { sector: None, needed_bytes };
    }
    let mut out = sector.to_vec();
    for (i, &off) in offsets.iter().enumerate() {
        put(&mut out, 8 + 2 * i, &(off as u16).to_be_bytes());
    }
    fill_zero(&mut out, start);
    for (b, at) in placed {
        put(&mut out, at, b);
    }
    Packed { sector: Some(out), needed_bytes }
}

fn put(out: &mut [u8], at: usize, bytes: &[u8]) {
    if let Some(dst) = out.get_mut(at..at + bytes.len()) {
        dst.copy_from_slice(bytes);
    }
}

fn fill_zero(out: &mut [u8], from: usize) {
    if let Some(tail) = out.get_mut(from..) {
        tail.fill(0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn aligned_sizes() {
        assert_eq!(aligned_str(0), 4);
        assert_eq!(aligned_str(3), 4);
        assert_eq!(aligned_str(4), 8);
        assert_eq!(aligned_str(1999), 2000);
        assert_eq!(aligned_item(0), 4);
        assert_eq!(aligned_item(1), 4);
        assert_eq!(aligned_item(2), 8);
    }

    #[test]
    fn container_limits_and_names() {
        assert_eq!(TextContainer::Disc.limit_bytes(), 2000);
        assert_eq!(TextContainer::Area(Slot::TwoChannel).limit_bytes(), 1896);
        assert_eq!(TextContainer::Tracks(Slot::Multichannel).limit_bytes(), 1528);
        assert_eq!(TextContainer::Area(Slot::TwoChannel).to_string(), "area:2ch");
        assert_eq!(TextContainer::Tracks(Slot::Multichannel).to_string(), "tracks:mch");
        assert_eq!(TocCopy::Toc1(Slot::Multichannel).to_string(), "mch:toc1");
        assert_eq!(TocCopy::Master(2).to_string(), "master-copy-2");
        assert_eq!(TocCopy::Toc2(Slot::TwoChannel).to_string(), "2ch:toc2");
    }

    #[test]
    fn track_edits_keep_the_last_place() {
        let item = |ty, r, s: &str| (ty, r, s.as_bytes().to_vec());
        let mut list = vec![item(1, 0x20, "a"), item(2, 0x21, "p"), item(1, 0x22, "b"), item(0x41, 0, "?")];
        apply_track_edit(&mut list, 1, Some(b"new"));
        assert_eq!(list, vec![item(2, 0x21, "p"), item(1, 0x22, "new"), item(0x41, 0, "?")]);
        apply_track_edit(&mut list, 4, Some(b"c"));
        assert_eq!(list.last(), Some(&item(4, 0x20, "c")));
        apply_track_edit(&mut list, 2, None);
        assert_eq!(list, vec![item(1, 0x22, "new"), item(0x41, 0, "?"), item(4, 0x20, "c")]);
    }

    #[test]
    fn strings_share_and_pad() {
        let sector = vec![0u8; SECTOR_SIZE];
        let ab = Some(b"ab".to_vec());
        let p = pack_strings(
            &sector,
            TextContainer::Area(Slot::TwoChannel),
            144,
            &[ab.clone(), None, ab, Some(b"abcd".to_vec())],
        );
        assert_eq!(p.needed_bytes, 4 + 8);
        let s = p.sector.unwrap();
        assert_eq!(&s[144..152], &[0, 152, 0, 0, 0, 152, 0, 156]);
        assert_eq!(&s[152..168], b"ab\0\0abcd\0\0\0\0\0\0\0\0");
    }
}
