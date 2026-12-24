/* SPDX-License-Identifier: MIT OR Apache-2.0 */

/*
 * scarletbook: a clean-room reader for Super Audio CD (Scarletbook) disc images.
 *
 * Conventions, for every function:
 *
 * - Status. Calls return an SbStatus, an int32_t holding one of the SB_STATUS_*
 *   values (functions returning other types say so). On
 *   failure, sb_last_error_message() describes the error. The message belongs to the
 *   calling thread and stays valid until that thread's next call into this library,
 *   except a _free function: the _free functions neither clear nor set the message, so it
 *   can still be read after freeing handles on an error path. Only a panic caught inside
 *   a _free function sets it, as a bug report.
 *
 * - Handles. SbDisc, SbTrackAudio, SbRawFrames, SbPool, SbSeekIndex, SbCancel,
 *   SbProgress, SbPcmConverter, SbOutputOptions, SbOutputLayout, SbTags and SbDstLengths
 *   are opaque. Each is created by one
 *   function and released by exactly one call to its _free function; passing NULL to a
 *   _free function does nothing. A function that creates a handle sets *out to NULL when it fails, so
 *   freeing that pointer afterwards is safe.
 *   A const handle pointer does not mean the call leaves the handle unchanged: handles
 *   check at run time for a call made while a call of the same thread is using them (see
 *   "Callbacks and re-entrancy"; this is no guard between threads, see "Threads"), so most
 *   take const even in calls that change them, such as a read or a setter. A pointer is
 *   not const only for: a _free function and the prev of
 *   an _open_next function, which consume their handle; sb_pcm_convert_run; and an
 *   SbSeekIndex that the call records into (sb_seek_index_extend, sb_seek_index_merge's
 *   into, sb_seek_index_verify, the _absorb functions and the _open_next_indexed functions).
 *   An _open_next function sets *out to NULL before anything else, so out must never be
 *   the address of the variable holding prev: on failure, prev, which the caller still
 *   owns, would then have no pointer left and would leak. Use a second variable.
 *
 * - Pointers. Pointer arguments must be NULL or valid for the access the function
 *   documents. NULL where a value is required gives SB_STATUS_INVALID_ARGUMENT.
 *   Enumerations passed in (slots, string fields) are plain integers and are validated.
 *
 * - Strings are copied out as UTF-8 with a terminating NUL. len must not be NULL.
 *   *len receives the string's length without the NUL (0 when the string is absent).
 *   If the string is absent the call returns SB_STATUS_ABSENT and writes nothing to buf.
 *   If buf is NULL or cap <= *len, nothing is written to buf and the call returns
 *   SB_STATUS_BUFFER_TOO_SMALL: call again with cap > *len. A string can contain U+0000
 *   (a language code can), so use *len rather than strlen.
 *
 * - Buffers. Nothing is written past a buffer's size, and a NULL buffer counts as too
 *   small. A call that is given too small a buffer returns SB_STATUS_BUFFER_TOO_SMALL. How
 *   to learn the size needed depends on what the call copies:
 *   strings, as above: a call with cap 0 gives *len, and cap must be above it;
 *   byte data and lists (sb_disc_manufacturer, sb_seek_index_save, sb_disc_toc,
 *   sb_dst_lengths_get): a call with cap 0 gives *len or *count, and cap must be at least
 *   that, with no NUL added;
 *   stored frames (sb_raw_frames_read, sb_raw_frames_read_dst_equivalent and the raw_buf
 *   of sb_track_audio_read_with_stored): the size is in *info or *raw_info, and the same
 *   frame comes back from the next call;
 *   a size the caller works out, with nothing reported: sb_disc_read_sectors (count x
 *   2048), sb_track_audio_read and sb_dst_decode (channels x 4704), sb_pcm_convert_run
 *   and sb_output_dsf_chain_plan (count - 1 entries).
 *   sb_output_layout_read and sb_output_layout_fill are different: they copy up to len
 *   bytes of a file from offset, and *written says how many.
 *
 * - Threads. A handle may be moved between threads, but must not be used by two threads
 *   at once. The run-time check (see "Handles") is not a lock: two threads using one
 *   handle at once is undefined behaviour, even though such a call is sometimes refused
 *   with SB_STATUS_INVALID_ARGUMENT. A caller that shares a handle between threads must
 *   hold a lock of its own around every call that uses it. An SbPool, which only holds
 *   threads, may be used by several threads at once, and so may an SbCancel and an
 *   SbProgress, made to be used from another thread while the disc or handle they come
 *   from reads (sb_disc_cancel_token, sb_track_audio_progress). To read one image on several
 *   threads at once, give each thread a clone of its disc (sb_disc_clone): a handle of
 *   its own over the same image. Read and seek callbacks
 *   (sb_disc_open_callbacks) and positional read callbacks (sb_disc_open_callbacks_at)
 *   run on the thread that makes the call that needs them, also when a pool decodes; a
 *   positional one therefore runs on several threads at once when clones of its disc
 *   are used on several threads. A log callback (sb_disc_set_log) also runs there and on the
 *   threads of the pools decoding for the disc's track handles (sb_track_audio_set_pool;
 *   in a library built with the parallel feature, rayon's global pool by default). The
 *   library has no other threads. Its only global state is: the per-thread error
 *   message; two atomic counters that number the discs and images opened (so that a
 *   handle can tell the disc and image it belongs to; a clone keeps its original's
 *   numbers); one that numbers provisional readings (SbSpeculation's claim); the tables
 *   of the text character sets and of the PCM filters, built once on first use and only
 *   read after; and, on each thread that decodes for a pool, a DST decoder reused from
 *   frame to frame (a cache, not shared between threads).
 *
 * - Stack. Calls may use up to 68 KiB of the calling thread's stack (measured on x86-64
 *   Linux; sb_output_layout_read on a CPU with AVX2 is the deepest), and the callbacks
 *   they make run on top of that: give threads that call the library at least 136 KiB,
 *   more than musl's default of 128 KiB. The pool threads the library starts
 *   (sb_pool_new, rayon's global pool) get Rust's default of 2 MiB and use about 20 KiB.
 *
 * - Callbacks and re-entrancy. While a disc's callback runs, that disc and its track
 *   and raw frames handles are in use: calling into this library with them from the
 *   callback returns SB_STATUS_INVALID_ARGUMENT, and their _free functions do
 *   nothing; so is a seek index the call uses (sb_seek_index_extend, the _indexed
 *   functions). Other handles may be used. (A log callback invoked by a call that only
 *   reads the disc, such as sb_track_check, may read it too; one running on a pool
 *   thread must not use the disc or its track or raw frames handles at all, with any
 *   call, sb_track_audio_set_pool and the _free functions included.)
 *
 * - Types. Every integer is fixed-width (<stdint.h>) except size_t, used only for the
 *   lengths of caller buffers (and of the strings and data copied into them) and for
 *   SbPositionData's content_len and dst_equivalent_len, the lengths of the bytes its
 *   two pointers refer to. Flags are uint8_t, 1 or 0. No enumeration type is passed by
 *   value or stored in a struct:
 *   SbStatus is int32_t, and the other enumerations (SbSlot, SbFrameStatus, ...) only
 *   name the values of uint32_t arguments and fields. In C23 and C++ they are
 *   enumerations with those fixed underlying types. The one floating-point argument,
 *   a gain in decibels (sb_pcm_converter_new), is a double. There are no variadic functions.
 *   Callbacks use the C calling convention of the platform.
 *
 * - Layouts. Structs have the platform C compiler's natural alignment, with no packing
 *   pragmas, and no padding: fields are ordered so that each sits at its natural
 *   alignment, and reserved fields (written as 0) fill the rest. Each struct states its
 *   size and offsets, which the library's tests check; they are the same on every
 *   target, except in the four structs with a pointer: SbWarning ends with one (4 bytes
 *   on a 32-bit target), and SbMarker, SbComment and SbPositionData state their sizes
 *   for 64-bit and 32-bit targets.
 *
 * - Panics. No panic crosses the boundary: an internal error returns SB_STATUS_PANIC.
 *   The handles involved should then be freed and not used further. If the library is
 *   built with panic=abort, the process aborts instead.
 *
 * - Deprecation. A deprecated function is declared with SB_DEPRECATED("reason"), which
 *   makes GCC, Clang and MSVC warn where it is called; define SB_DEPRECATED(msg) as
 *   nothing before including this header to silence it. A deprecated function keeps
 *   working and keeps its ABI until a later SB_ABI_VERSION removes it. Deprecated since
 *   scarletbook-ffi 1.1.0: the sb_pcm_* functions and SbPcmConverter (#398).
 */

#ifndef SCARLETBOOK_H
#define SCARLETBOOK_H

/* Generated by cbindgen from crates/scarletbook-ffi. Do not edit. */

#include <stddef.h>
#include <stdint.h>
#if !defined(SB_DEPRECATED)
#if defined(__GNUC__) || defined(__clang__)
#define SB_DEPRECATED(msg) __attribute__((deprecated(msg)))
#elif defined(_MSC_VER)
#define SB_DEPRECATED(msg) __declspec(deprecated(msg))
#else
#define SB_DEPRECATED(msg)
#endif
#endif

/*
 The largest frame `sb_raw_frames_read` returns, in bytes (specification 4, 4.4.3): a
 buffer of this size always suffices.
 */
#define SB_MAX_FRAME_BYTES 65536

/*
 The version of this C ABI. It is incremented on every breaking change: a function,
 struct layout, enum value or macro of this header removed or changed, or a documented
 behaviour changed incompatibly. Additions (new functions, types, enum values, macros)
 keep it. 1 is the first released ABI; 2 made statuses, sizes and flags fixed-width
 integers and the structs free of padding, and bounds `sb_dst_decode`'s input. The
 compatibility policy, and what changed from 1 to 2, are in the repository's
 docs/c-abi.md ("ABI compatibility" and "From ABI 1 to ABI 2").
 */
#define SB_ABI_VERSION 2

/*
 What a read callback (`SbReadFn`, `SbReadAtFn`) returns for bytes it cannot read, when the
 sectors they belong to are to be treated as unreadable instead of the read failing: the
 library reads those sectors again one at a time, marks each that still returns this as
 unreadable (see `sb_disc_unreadable_add`) and reads on. Any other negative value fails
 the read with `SB_STATUS_IO`.
 */
#define SB_READ_UNREADABLE -2

/*
 Log levels, most severe first: the `level` of a message and the most verbose level a
 log callback receives. `SB_LOG_OFF` as a `level` argument turns the log off.
 */
#define SB_LOG_OFF 0

/*
 The reader failed, or decoding stopped on an internal error.
 */
#define SB_LOG_ERROR 1

/*
 A problem in the image: a warning (also reported by `sb_disc_warning` and
 `sb_track_audio_warning`), a malformed sector or a missing, invalid or discarded frame,
 with its LSN or frame number.
 */
#define SB_LOG_WARN 2

/*
 What was found: the sector format, the TOC copies used, the areas, the tracks opened.
 */
#define SB_LOG_INFO 3

/*
 What was done: every read (LSN, sector count, byte range), the format probes, the
 master TOC copy comparisons, the area scans.
 */
#define SB_LOG_DEBUG 4

/*
 Every frame returned, every frame the reassembler accepts, and each group of DST
 frames decoded.
 */
#define SB_LOG_TRACE 5

/*
 Loudspeaker layouts (`sb_area_loudspeaker_layout`), from the channel count and the low 3
 bits of the area configuration byte (specification 3, 3.4.1). Any other combination has
 no defined layout: `SB_LAYOUT_UNSPECIFIED`, with both fields in `SbAreaInfo` as stored.

 By channel count, for the counts that can give audio (1 to 6, specification 4, 4.8): 1, 3
 and 4 channels never declare a layout and are always `SB_LAYOUT_UNSPECIFIED`; 2 channels
 declare `SB_LAYOUT_STEREO` with configuration 0 only, 5 channels `SB_LAYOUT_THREE_TWO` with
 configuration 3 only, and 6 channels `SB_LAYOUT_FIVE_POINT_ONE` with configuration 4 only.
 `SB_LAYOUT_UNSPECIFIED` means the disc declares no arrangement, and
 `sb_area_channel_speaker` gives `SB_SPEAKER_UNSPECIFIED` for each channel; any loudspeaker
 a caller assigns to them is its own choice, not the disc's.
 */
#define SB_LAYOUT_UNSPECIFIED 0

/*
 Stereo: 2 channels, configuration 0.
 */
#define SB_LAYOUT_STEREO 1

/*
 5-channel (3/2): 5 channels, configuration 3.
 */
#define SB_LAYOUT_THREE_TWO 2

/*
 5.1-channel: 6 channels, configuration 4.
 */
#define SB_LAYOUT_FIVE_POINT_ONE 3

/*
 Loudspeakers (`sb_area_channel_speaker`). `SB_SPEAKER_UNSPECIFIED` is every channel of
 an area without a defined layout.
 */
#define SB_SPEAKER_UNSPECIFIED 0

/*
 Front left; "left" in stereo.
 */
#define SB_SPEAKER_FRONT_LEFT 1

/*
 Front right; "right" in stereo.
 */
#define SB_SPEAKER_FRONT_RIGHT 2

/*
 Centre.
 */
#define SB_SPEAKER_CENTRE 3

/*
 Low-frequency effects.
 */
#define SB_SPEAKER_LOW_FREQUENCY_EFFECTS 4

/*
 Surround left.
 */
#define SB_SPEAKER_SURROUND_LEFT 5

/*
 Surround right.
 */
#define SB_SPEAKER_SURROUND_RIGHT 6

/*
 Genre lists of `sb_disc_genre`: the master TOC's album genres (offset 40) and disc
 genres (offset 104).
 */
#define SB_GENRE_LIST_ALBUM 0

/*
 See `SB_GENRE_LIST_ALBUM`.
 */
#define SB_GENRE_LIST_DISC 1

/*
 Size of the manufacturer data `sb_disc_manufacturer` copies: bytes 8 to 2047 of the
 manufacturer sector.
 */
#define SB_MANUFACTURER_BYTES 2040

/*
 Size of a logical sector's user data in bytes (specification 0, 0.3), the unit of
 `sb_disc_read_sectors`.
 */
#define SB_SECTOR_SIZE 2048

/*
 Most threads of a decoding pool (`sb_pool_new`). A handle keeps at most
 `16 x threads` frames ahead, and never more than 512: fewer than 2 per thread beyond
 this many threads, which would mostly stay idle.
 */
#define SB_MAX_POOL_THREADS 256

/*
 `cutoff` of `sb_pcm_converter_new`: passband to 40 kHz, stopband from 48 kHz.
 */
#define SB_PCM_CUTOFF_DEFAULT 0

/*
 `cutoff` of `sb_pcm_converter_new`: passband to 30 kHz, stopband from 36 kHz.
 */
#define SB_PCM_CUTOFF_LOW 1

/*
 `cutoff` of `sb_pcm_converter_new`: passband to 80 kHz, stopband from 88.2 kHz at
 176 400 Hz and from 96 kHz at 352 800 Hz; those two rates only.
 */
#define SB_PCM_CUTOFF_WIDE 2

/*
 `fmt` of `sb_pcm_convert_run`: each sample an `int32_t` in the platform's byte order,
 sign-extended from 24 bits (-8 388 608 to 8 388 607).
 */
#define SB_PCM_S32 0

/*
 `fmt` of `sb_pcm_convert_run`: each sample 3 bytes, 24-bit two's complement, least
 significant byte first (the layout of 24-bit WAV and FLAC samples).
 */
#define SB_PCM_S24LE 1

/*
 The default checkpoint interval of a seek index, in sectors (`sb_seek_index_new`).
 */
#define SB_SEEK_DEFAULT_INTERVAL 64

/*
 The largest checkpoint interval of a seek index, in sectors.
 */
#define SB_SEEK_MAX_INTERVAL 65536

/*
 The default bound on the bytes of frames under assembly a seek index stores (1 MiB).
 */
#define SB_SEEK_DEFAULT_INLINE_BUDGET 1048576

/*
 `sb_disc_seek_policy_set`: exact reads only (the default).
 */
#define SB_SEEK_POLICY_EXACT 0

/*
 `sb_disc_seek_policy_set`: provisional reading allowed (specification 4, 4.2 item 8).
 */
#define SB_SEEK_POLICY_SPECULATIVE 1

/*
 `sb_disc_seek_policy_set`: provisional reading allowed, but suspect areas and ranges
 (`sb_track_audio_suspect`) are read exactly instead (specification 4, 4.2 item 8,
 sacd-spec `eafaaba`).
 */
#define SB_SEEK_POLICY_SPECULATIVE_EXACT_WHEN_SUSPECT 2

/*
 The default `min_gap_sectors` of `sb_disc_seek_policy_set` (4 MiB of sectors).
 */
#define SB_SEEK_DEFAULT_MIN_GAP 2048

/*
 `SbSpeculation.state`: exact positions, not a provisional reading.
 */
#define SB_SPECULATION_EXACT 0

/*
 `SbSpeculation.state`: provisional positions, not yet checked.
 */
#define SB_SPECULATION_PENDING 1

/*
 `SbSpeculation.state`: provisional positions confirmed: they are the specification's.
 */
#define SB_SPECULATION_CONFIRMED 2

/*
 `SbSpeculation.state`: provisional positions possibly different from the specification's
 below `exact_from`.
 */
#define SB_SPECULATION_REFUTED 3

/*
 `SbSpeculation.state`: provisional positions that will not be checked.
 */
#define SB_SPECULATION_UNVERIFIED 4

/*
 `sb_track_audio_suspect`: not suspect (exact positions, or a provisional reading with no
 reason to doubt it).
 */
#define SB_SUSPECT_NONE 0

/*
 `sb_track_audio_suspect`: the area's TOC places its audio sectors past the end of the
 image or over the other area's TOC or audio sectors.
 */
#define SB_SUSPECT_AREA_LAYOUT 1

/*
 `sb_track_audio_suspect`: the first frame records of the sectors read while choosing the
 provisional start decrease from one sector to a later one.
 */
#define SB_SUSPECT_FRAME_NUMBERS_DECREASE 2

/*
 `sb_track_audio_suspect`: a reason this interface does not know yet.
 */
#define SB_SUSPECT_OTHER 255

/*
 The major version of the `sb_disc_toc` layout this library writes. A reader refuses a
 layout of any other major version.
 */
#define SB_TOC_MAJOR 1

/*
 The minor version of the `sb_disc_toc` layout this library writes. Minor versions only
 append fields to the end of records (the record sizes in `SbTocHeader` grow); every
 offset of an earlier minor version stays.
 */
#define SB_TOC_MINOR 0

/*
 `SbTocStr.offset` of an absent string.
 */
#define SB_TOC_ABSENT 4294967295

/*
 Result of every call: an `int32_t`, whose values are the `SB_STATUS_*` constants. In C
 before C23, `SbStatus` is a typedef of `int32_t`; in C23 and C++, an enumeration whose
 underlying type is `int32_t`.
 */
enum SbStatus
#if defined(__cplusplus) || __STDC_VERSION__ >= 202311L
  : int32_t
#endif // defined(__cplusplus) || __STDC_VERSION__ >= 202311L
 {
  /*
   Success.
   */
  SB_STATUS_OK = 0,
  /*
   A track's audio has no more frames.
   */
  SB_STATUS_END = 1,
  /*
   The requested string is absent.
   */
  SB_STATUS_ABSENT = 2,
  /*
   Rejected: `not-scarletbook`. Also after a read that failed with an I/O error while no
   signature was found (specification 1, 1.3 item 5): the message then names the I/O
   error.
   */
  SB_STATUS_NOT_SCARLETBOOK = -1,
  /*
   Rejected: `master-toc-truncated`. Also after a read of the master TOC that failed
   with an I/O error (specification 1, 1.3 item 5): the message then names the I/O error.
   */
  SB_STATUS_MASTER_TOC_TRUNCATED = -2,
  /*
   Rejected: `master-toc-version-unsupported`.
   */
  SB_STATUS_MASTER_TOC_VERSION_UNSUPPORTED = -3,
  /*
   Rejected: `no-audio-areas`. Also when every area was skipped after an area TOC read
   that failed with an I/O error (specification 1, 1.3 item 5): the message then names
   the I/O error.
   */
  SB_STATUS_NO_AUDIO_AREAS = -4,
  /*
   Track refused: `channel-count-unsupported`.
   */
  SB_STATUS_CHANNEL_COUNT_UNSUPPORTED = -5,
  /*
   Track skipped: `track-empty`.
   */
  SB_STATUS_TRACK_EMPTY = -6,
  /*
   Track refused: `track-exceeds-capacity`.
   */
  SB_STATUS_TRACK_EXCEEDS_CAPACITY = -7,
  /*
   No area from that slot.
   */
  SB_STATUS_NO_SUCH_AREA = -8,
  /*
   No track with that number.
   */
  SB_STATUS_NO_SUCH_TRACK = -9,
  /*
   A NULL or otherwise invalid argument, or a handle used re-entrantly from a callback.
   */
  SB_STATUS_INVALID_ARGUMENT = -10,
  /*
   The output buffer is too small.
   */
  SB_STATUS_BUFFER_TOO_SMALL = -11,
  /*
   The reader failed.
   */
  SB_STATUS_IO = -12,
  /*
   The DST frame is invalid (`sb_dst_decode`).
   */
  SB_STATUS_INVALID_DST_FRAME = -13,
  /*
   An internal error (a bug in this library). Free the handles involved.
   */
  SB_STATUS_PANIC = -14,
  /*
   A frame range is reversed or extends past the area's play time (a caller error).
   */
  SB_STATUS_FRAME_RANGE_INVALID = -15,
  /*
   The operating system could not start a decoding pool's threads (`sb_pool_new`).
   */
  SB_STATUS_THREADS_UNAVAILABLE = -16,
  /*
   Memory for a copy the caller asked for could not be allocated
   (`sb_disc_open_memory`).
   */
  SB_STATUS_OUT_OF_MEMORY = -17,
  /*
   A sector range extends past the image's last sector (`sb_disc_read_sectors`).
   */
  SB_STATUS_SECTOR_RANGE_INVALID = -18,
  /*
   The call stopped because cancellation was requested (`sb_cancel_request`); the
   handle stays where it was and continues once the request is withdrawn.
   */
  SB_STATUS_CANCELLED = -19,
  /*
   An output file can't be written for the area's unspecified loudspeaker layout
   without a channel type (specification 8, 8.2.4 item 2; `sb_output_layout_new`).
   */
  SB_STATUS_OUTPUT_LAYOUT_UNSPECIFIED = -20,
  /*
   An edited master can't be written for the area or range (specification 8, 8.4.11);
   the message names the check that failed (`sb_output_layout_new`).
   */
  SB_STATUS_NOT_EDITED_MASTER = -21,
  /*
   A sector is unreadable: marked so (`sb_disc_unreadable_add`) or reported so by a
   read callback (`SB_READ_UNREADABLE`). Returned by `sb_disc_read_sectors`, which gives
   no bytes in its place, and by the seek index extension calls, which record nothing
   at or past it.
   */
  SB_STATUS_SECTOR_UNREADABLE = -22,
};
#ifndef __cplusplus
#if __STDC_VERSION__ >= 202311L
typedef enum SbStatus SbStatus;
#else
typedef int32_t SbStatus;
#endif // __STDC_VERSION__ >= 202311L
#endif // __cplusplus

/*
 How a decoded frame was produced (`SbFrameInfo.status`).
 */
enum SbFrameStatus
#if defined(__cplusplus) || __STDC_VERSION__ >= 202311L
  : uint32_t
#endif // defined(__cplusplus) || __STDC_VERSION__ >= 202311L
 {
  /*
   A plain DSD frame, passed through.
   */
  SB_FRAME_STATUS_DSD = 0,
  /*
   A DST frame, decoded.
   */
  SB_FRAME_STATUS_DECODED = 1,
  /*
   Missing: filled with 0x69.
   */
  SB_FRAME_STATUS_MISSING = 2,
  /*
   An invalid DST frame: filled with 0x55.
   */
  SB_FRAME_STATUS_INVALID = 3,
  /*
   Lost to unreadable sectors (`sb_disc_unreadable_add`, `SB_READ_UNREADABLE`): filled
   with 0x69, as a missing position. Never reported for a disc with no unreadable
   sectors.
   */
  SB_FRAME_STATUS_LOST = 4,
};
#ifndef __cplusplus
#if __STDC_VERSION__ >= 202311L
typedef enum SbFrameStatus SbFrameStatus;
#else
typedef uint32_t SbFrameStatus;
#endif // __STDC_VERSION__ >= 202311L
#endif // __cplusplus

/*
 What a timeline position holds, undecoded (`SbRawFrameInfo.kind`).
 */
enum SbFrameKind
#if defined(__cplusplus) || __STDC_VERSION__ >= 202311L
  : uint32_t
#endif // defined(__cplusplus) || __STDC_VERSION__ >= 202311L
 {
  /*
   A plain DSD frame: channels x 4704 bytes, interleaved.
   */
  SB_FRAME_KIND_DSD = 0,
  /*
   A DST-coded frame: its bytes as stored (the DST frame, 1 to 65 536 bytes).
   */
  SB_FRAME_KIND_DST = 1,
  /*
   No frame fills the position: no bytes (decoded reads fill it with 0x69).
   */
  SB_FRAME_KIND_MISSING = 2,
  /*
   Lost to unreadable sectors: no bytes, as a missing position (decoded reads fill it
   with 0x69 and report `SB_FRAME_STATUS_LOST`). Never reported for a disc with no
   unreadable sectors.
   */
  SB_FRAME_KIND_LOST = 3,
};
#ifndef __cplusplus
#if __STDC_VERSION__ >= 202311L
typedef enum SbFrameKind SbFrameKind;
#else
typedef uint32_t SbFrameKind;
#endif // __STDC_VERSION__ >= 202311L
#endif // __cplusplus

/*
 Area slots, as passed in `slot` arguments.
 */
enum SbSlot
#if defined(__cplusplus) || __STDC_VERSION__ >= 202311L
  : uint32_t
#endif // defined(__cplusplus) || __STDC_VERSION__ >= 202311L
 {
  /*
   The 2-channel slot.
   */
  SB_SLOT_TWO_CHANNEL = 0,
  /*
   The multichannel slot.
   */
  SB_SLOT_MULTICHANNEL = 1,
};
#ifndef __cplusplus
#if __STDC_VERSION__ >= 202311L
typedef enum SbSlot SbSlot;
#else
typedef uint32_t SbSlot;
#endif // __STDC_VERSION__ >= 202311L
#endif // __cplusplus

/*
 Disc-level strings for `sb_disc_string`: the 16 disc text items of specification 2,
 2.5.4, then the two catalogue numbers.
 */
enum SbDiscString
#if defined(__cplusplus) || __STDC_VERSION__ >= 202311L
  : uint32_t
#endif // defined(__cplusplus) || __STDC_VERSION__ >= 202311L
 {
  /*
   Album title.
   */
  SB_DISC_STRING_ALBUM_TITLE = 0,
  /*
   Album artist.
   */
  SB_DISC_STRING_ALBUM_ARTIST = 1,
  /*
   Album publisher.
   */
  SB_DISC_STRING_ALBUM_PUBLISHER = 2,
  /*
   Album copyright.
   */
  SB_DISC_STRING_ALBUM_COPYRIGHT = 3,
  /*
   Album title, phonetic.
   */
  SB_DISC_STRING_ALBUM_TITLE_PHONETIC = 4,
  /*
   Album artist, phonetic.
   */
  SB_DISC_STRING_ALBUM_ARTIST_PHONETIC = 5,
  /*
   Album publisher, phonetic.
   */
  SB_DISC_STRING_ALBUM_PUBLISHER_PHONETIC = 6,
  /*
   Album copyright, phonetic.
   */
  SB_DISC_STRING_ALBUM_COPYRIGHT_PHONETIC = 7,
  /*
   Disc title.
   */
  SB_DISC_STRING_DISC_TITLE = 8,
  /*
   Disc artist.
   */
  SB_DISC_STRING_DISC_ARTIST = 9,
  /*
   Disc publisher.
   */
  SB_DISC_STRING_DISC_PUBLISHER = 10,
  /*
   Disc copyright.
   */
  SB_DISC_STRING_DISC_COPYRIGHT = 11,
  /*
   Disc title, phonetic.
   */
  SB_DISC_STRING_DISC_TITLE_PHONETIC = 12,
  /*
   Disc artist, phonetic.
   */
  SB_DISC_STRING_DISC_ARTIST_PHONETIC = 13,
  /*
   Disc publisher, phonetic.
   */
  SB_DISC_STRING_DISC_PUBLISHER_PHONETIC = 14,
  /*
   Disc copyright, phonetic.
   */
  SB_DISC_STRING_DISC_COPYRIGHT_PHONETIC = 15,
  /*
   Album catalogue number (always present; may be empty; may contain control
   characters). `sb_disc_catalog_number_stored` gives the bytes as stored.
   */
  SB_DISC_STRING_ALBUM_CATALOG_NUMBER = 16,
  /*
   Disc catalogue number (always present; may be empty; may contain control
   characters). `sb_disc_catalog_number_stored` gives the bytes as stored.
   */
  SB_DISC_STRING_DISC_CATALOG_NUMBER = 17,
};
#ifndef __cplusplus
#if __STDC_VERSION__ >= 202311L
typedef enum SbDiscString SbDiscString;
#else
typedef uint32_t SbDiscString;
#endif // __STDC_VERSION__ >= 202311L
#endif // __cplusplus

/*
 Area strings for `sb_area_string`, in the order of specification 3, 3.3.
 */
enum SbAreaString
#if defined(__cplusplus) || __STDC_VERSION__ >= 202311L
  : uint32_t
#endif // defined(__cplusplus) || __STDC_VERSION__ >= 202311L
 {
  /*
   Description.
   */
  SB_AREA_STRING_DESCRIPTION = 0,
  /*
   Copyright.
   */
  SB_AREA_STRING_COPYRIGHT = 1,
  /*
   Description, phonetic.
   */
  SB_AREA_STRING_DESCRIPTION_PHONETIC = 2,
  /*
   Copyright, phonetic.
   */
  SB_AREA_STRING_COPYRIGHT_PHONETIC = 3,
};
#ifndef __cplusplus
#if __STDC_VERSION__ >= 202311L
typedef enum SbAreaString SbAreaString;
#else
typedef uint32_t SbAreaString;
#endif // __STDC_VERSION__ >= 202311L
#endif // __cplusplus

/*
 Track strings for `sb_track_string`: the text item types 0x01 to 0x07 and 0x81 to 0x87
 of specification 3, 3.8, then the ISRC.
 */
enum SbTrackString
#if defined(__cplusplus) || __STDC_VERSION__ >= 202311L
  : uint32_t
#endif // defined(__cplusplus) || __STDC_VERSION__ >= 202311L
 {
  /*
   Title (type 0x01).
   */
  SB_TRACK_STRING_TITLE = 0,
  /*
   Performer (type 0x02).
   */
  SB_TRACK_STRING_PERFORMER = 1,
  /*
   Songwriter (type 0x03).
   */
  SB_TRACK_STRING_SONGWRITER = 2,
  /*
   Composer (type 0x04).
   */
  SB_TRACK_STRING_COMPOSER = 3,
  /*
   Arranger (type 0x05).
   */
  SB_TRACK_STRING_ARRANGER = 4,
  /*
   Message (type 0x06).
   */
  SB_TRACK_STRING_MESSAGE = 5,
  /*
   Extra message (type 0x07).
   */
  SB_TRACK_STRING_EXTRA_MESSAGE = 6,
  /*
   Title, phonetic (type 0x81).
   */
  SB_TRACK_STRING_TITLE_PHONETIC = 7,
  /*
   Performer, phonetic (type 0x82).
   */
  SB_TRACK_STRING_PERFORMER_PHONETIC = 8,
  /*
   Songwriter, phonetic (type 0x83).
   */
  SB_TRACK_STRING_SONGWRITER_PHONETIC = 9,
  /*
   Composer, phonetic (type 0x84).
   */
  SB_TRACK_STRING_COMPOSER_PHONETIC = 10,
  /*
   Arranger, phonetic (type 0x85).
   */
  SB_TRACK_STRING_ARRANGER_PHONETIC = 11,
  /*
   Message, phonetic (type 0x86).
   */
  SB_TRACK_STRING_MESSAGE_PHONETIC = 12,
  /*
   Extra message, phonetic (type 0x87).
   */
  SB_TRACK_STRING_EXTRA_MESSAGE_PHONETIC = 13,
  /*
   ISRC (may contain control characters; its syntax is not validated).
   */
  SB_TRACK_STRING_ISRC = 14,
};
#ifndef __cplusplus
#if __STDC_VERSION__ >= 202311L
typedef enum SbTrackString SbTrackString;
#else
typedef uint32_t SbTrackString;
#endif // __STDC_VERSION__ >= 202311L
#endif // __cplusplus

/*
 Output file formats, as passed in `format` arguments.
 */
enum SbOutputFormat
#if defined(__cplusplus) || __STDC_VERSION__ >= 202311L
  : uint32_t
#endif // defined(__cplusplus) || __STDC_VERSION__ >= 202311L
 {
  /*
   DSF with the tag of the options (specification 8, 8.2).
   */
  SB_OUTPUT_FORMAT_DSF = 0,
  /*
   DSDIFF with plain DSD sound data (8.4.5).
   */
  SB_OUTPUT_FORMAT_DSDIFF_DSD = 1,
  /*
   DSDIFF with DST sound data (8.4.6); made with `sb_output_layout_new_dst`.
   */
  SB_OUTPUT_FORMAT_DSDIFF_DST = 2,
};
#ifndef __cplusplus
#if __STDC_VERSION__ >= 202311L
typedef enum SbOutputFormat SbOutputFormat;
#else
typedef uint32_t SbOutputFormat;
#endif // __STDC_VERSION__ >= 202311L
#endif // __cplusplus

/*
 The integer-valued output options of `sb_output_options_set`: specification 8, 8.6's
 writer's choices (W numbers). Each value's meaning and the default are given per option.
 */
enum SbOutputOption
#if defined(__cplusplus) || __STDC_VERSION__ >= 202311L
  : uint32_t
#endif // defined(__cplusplus) || __STDC_VERSION__ >= 202311L
 {
  /*
   W1: 1 (bits reversed, the default) or 8 (unchanged).
   */
  SB_OUTPUT_OPTION_DSF_BITS_PER_SAMPLE = 0,
  /*
   W2: 0 refuses an unspecified layout (the default), or a DSF channel type 1 to 7
   with the area's channel count.
   */
  SB_OUTPUT_OPTION_DSF_UNSPECIFIED_CHANNEL_TYPE = 1,
  /*
   W15: 1 writes `LSCO` 65 535 for an unspecified layout; 0 (the default) none.
   */
  SB_OUTPUT_OPTION_DSDIFF_UNSPECIFIED_LOUDSPEAKER_CONFIGURATION = 2,
  /*
   W16: 1 (the default) writes `LSCO` for a defined layout; 0 none.
   */
  SB_OUTPUT_OPTION_DSDIFF_LOUDSPEAKER_CONFIGURATION = 3,
  /*
   W17: the absolute start frame `A`, or -1 (the default) for no `ABSS`.
   */
  SB_OUTPUT_OPTION_DSDIFF_ABSOLUTE_START = 4,
  /*
   W19: 1 writes a `DSTC` frame CRC after each `DSTF`; 0 (the default) none.
   */
  SB_OUTPUT_OPTION_DSDIFF_DST_CRC = 5,
  /*
   W20: 1 (the default) writes the `DSTI` sound index; 0 none.
   */
  SB_OUTPUT_OPTION_DSDIFF_DST_INDEX = 6,
  /*
   W21: 0 (the default) for `DSTI` offsets at the `DSTF` chunk header, 1 at its frame
   data.
   */
  SB_OUTPUT_OPTION_DSDIFF_DST_INDEX_OFFSET = 7,
  /*
   W29: -1 (the default) finds the source track; 0 none; 1 to 255 that track.
   */
  SB_OUTPUT_OPTION_SOURCE_TRACK = 8,
  /*
   1 writes an edited master (8.4.11); 0 (the default) does not.
   */
  SB_OUTPUT_OPTION_DSDIFF_EDITED_MASTER = 9,
  /*
   W24: 1 writes `DIIN`; 0 (the default) does not (an edited master always has one).
   */
  SB_OUTPUT_OPTION_DSDIFF_EDITED_MASTER_INFO = 10,
  /*
   W28: 1 gives a file with a source track its one-track program; 0 (the default) not.
   */
  SB_OUTPUT_OPTION_DSDIFF_SOURCE_TRACK_MARKERS = 11,
  /*
   W30: 1 gives a frame range without a source track its clipped program; 0 (the
   default) not.
   */
  SB_OUTPUT_OPTION_DSDIFF_CLIPPED_PROGRAM = 12,
  /*
   W22: 1 counts the pad byte of odd text in `D`; 0 (the default) not.
   */
  SB_OUTPUT_OPTION_DSDIFF_TEXT_PAD_COUNTED = 13,
  /*
   W24: -1 (the default) writes `DIAR` and `DITI` in an edited master only; 0 never;
   1 whenever `DIIN` is written.
   */
  SB_OUTPUT_OPTION_DSDIFF_ARTIST_TITLE = 14,
  /*
   W23: 0 (the default) for markers without text, 1 for the track title on track
   starts.
   */
  SB_OUTPUT_OPTION_DSDIFF_MARKER_TEXT = 15,
  /*
   W26: -1 removes other code points from DSDIFF text; a byte 0x20 to 0x7E replaces
   them (the default `?`).
   */
  SB_OUTPUT_OPTION_DSDIFF_TEXT_REPLACEMENT = 16,
  /*
   W31: 1 writes empty DSDIFF text with `k = 0`; 0 (the default) leaves it out.
   */
  SB_OUTPUT_OPTION_DSDIFF_EMPTY_TEXT = 17,
  /*
   W3: 0 (the default) tags a DSF file from the TOC, 1 writes no tag (a tag set or raw
   tag is set with `sb_output_options_set_tags` or `sb_output_options_set_raw_tag`).
   */
  SB_OUTPUT_OPTION_TAGS = 18,
  /*
   W11: 0 the disc's text, 1 the album's, 2 (the default) the disc's or else the
   album's.
   */
  SB_OUTPUT_OPTION_TEXT_SOURCE = 19,
  /*
   W11: the genre sources, a bit mask: 1 the track's, 2 the album's, 4 the disc's (the
   default 7).
   */
  SB_OUTPUT_OPTION_GENRES = 20,
  /*
   W4: 1 (the default) writes an ID3 footer; 0 none.
   */
  SB_OUTPUT_OPTION_ID3_FOOTER = 21,
  /*
   W5: ID3 padding bytes without a footer (default 0).
   */
  SB_OUTPUT_OPTION_ID3_PADDING = 22,
  /*
   W7: 0 UTF-8 (the default), 1 ISO 8859-1 where allowed, else UTF-8, 2 UTF-16 LE with
   BOM, 3 UTF-16 BE with BOM, 4 UTF-16BE without.
   */
  SB_OUTPUT_OPTION_ID3_ENCODING = 23,
  /*
   W8: 1 terminates the last string of text frames; 0 (the default) not.
   */
  SB_OUTPUT_OPTION_ID3_TERMINATE_LAST = 24,
  /*
   W9: -1 (the default) removes control characters; a code point replaces them.
   */
  SB_OUTPUT_OPTION_ID3_CONTROL_REPLACEMENT = 25,
  /*
   W11: 0 (the default) the arranger in `TIPL`, 1 in `TXXX`.
   */
  SB_OUTPUT_OPTION_ID3_ARRANGER = 26,
  /*
   W11: 1 writes `TSOT` and `TSOP`; 0 (the default) not.
   */
  SB_OUTPUT_OPTION_ID3_PHONETIC = 27,
  /*
   W11: 1 (the default) writes `TRCK` with `/count`; 0 without.
   */
  SB_OUTPUT_OPTION_ID3_TRACK_COUNT = 28,
  /*
   W11: 0 (the default) no album-artist frame, 1 `TPE2`, 2 `TXXX`.
   */
  SB_OUTPUT_OPTION_ID3_ALBUM_ARTIST = 29,
  /*
   W11: 1 (the default) writes `TCOP`; 0 not.
   */
  SB_OUTPUT_OPTION_ID3_COPYRIGHT = 30,
  /*
   W11: 1 writes a sequence number outside the set alone in `TPOS`; 0 (the default)
   not.
   */
  SB_OUTPUT_OPTION_ID3_ALBUM_SET_ALONE = 31,
  /*
   W11: 0 (the default) the date in `TDRL`, 1 in `TDRC`.
   */
  SB_OUTPUT_OPTION_ID3_DATE = 32,
  /*
   W24 (specification 8, 8.6 row 24 and 8.4.8, sacd-spec e069569): 1 (the default)
   writes `EMID` in `DIIN`; 0 leaves it out of a file that is not an edited master. An
   edited master requires `EMID` (8.4.11 item 1), so 0 makes one
   `SB_STATUS_INVALID_ARGUMENT`. A `DIIN` left with none of its chunks is written or
   left out as `SB_OUTPUT_OPTION_DSDIFF_EMPTY_INFO` says.
   */
  SB_OUTPUT_OPTION_DSDIFF_EDITED_MASTER_ID_WRITTEN = 33,
  /*
   W24 (specification 8, 8.6 row 24 and 8.4.8, sacd-spec e069569): what fills `DIAR`
   and `DITI` when they are written: 0 (the default) the album artist and album items;
   1 the source track's performer and title items (specification 3, 3.8, types 0x02 and
   0x01), none in a file without a source track; 2 each of those, or else the album
   item.
   */
  SB_OUTPUT_OPTION_DSDIFF_ARTIST_TITLE_SOURCE = 34,
  /*
   Departure D1 of specification 8, 8.7 (sacd-spec `e069569`): 1 writes a plain DSD
   file's `CMPR` with `D = 20`, counting its pad byte, instead of 19; 0 (the default)
   does not. The bytes are the same apart from `D`; DST files are unchanged. **A file
   written with 1 is not a conforming DSDIFF file.**
   */
  SB_OUTPUT_OPTION_DSDIFF_DEPARTURE_D1 = 35,
  /*
   Departure D2 of specification 8, 8.7 (sacd-spec `e069569`): 1 writes `DIAR`, `DITI`,
   marker and comment text as ISO 8859-1, U+0020 to U+007E and U+00A0 to U+00FF as one
   byte each and every other code point removed (`SB_OUTPUT_OPTION_DSDIFF_TEXT_REPLACEMENT`
   is then ignored), with `k` counting the bytes written; 0 (the default) does not. `EMID` stays
   bytes 0x20 to 0x7E. **A file written with 1 is not a conforming DSDIFF file.**
   */
  SB_OUTPUT_OPTION_DSDIFF_DEPARTURE_D2 = 36,
  /*
   W32 (specification 8, 8.6 row 32; 8.2.7, sacd-spec 67b8563): -1 (the default) for a
   DSF file holding its range of positions; otherwise, with
   `SB_OUTPUT_OPTION_DSF_CHAIN_END`, the file holds the byte range of its range
   `[a_i, b_i)` in a chain whose first range starts at this frame `a_1`.
   `sb_output_dsf_chain_plan` gives both values per file. The byte range is always one
   of 8.2.7 item 3's `[p_i, p_{i+1})` (sacd-spec fa558a8, item 2), that of the chain
   `[a_1, a_i)`, `[a_i, b_i)`, `[b_i, b_K)`. Both are set or neither,
   with `a_1 <= a_i < b_i <= b_K` and `[b_i, b_K)` passing the checks of 8.1 item 2
   (`sb_range_check`), DSF only; otherwise the layout is `SB_STATUS_INVALID_ARGUMENT`.
   */
  SB_OUTPUT_OPTION_DSF_CHAIN_FIRST = 37,
  /*
   W32: -1 (the default), or the end `b_K` of the chain's last range (8.2.7 item 3);
   the file whose range ends there is the last of the chain. See
   `SB_OUTPUT_OPTION_DSF_CHAIN_FIRST`.
   */
  SB_OUTPUT_OPTION_DSF_CHAIN_END = 38,
  /*
   W34 (specification 8, 8.6 row 34 and 8.4.8, sacd-spec 048aa1a): 1 (the default)
   writes a `DIIN` that would hold none of its chunks (no `EMID`, markers, `DIAR` or
   `DITI`; only outside an edited master) with `D = 0`, 12 bytes; 0 leaves it out.
   */
  SB_OUTPUT_OPTION_DSDIFF_EMPTY_INFO = 39,
};
#ifndef __cplusplus
#if __STDC_VERSION__ >= 202311L
typedef enum SbOutputOption SbOutputOption;
#else
typedef uint32_t SbOutputOption;
#endif // __STDC_VERSION__ >= 202311L
#endif // __cplusplus

/*
 The string-valued output options of `sb_output_options_set_string`.
 */
enum SbOutputString
#if defined(__cplusplus) || __STDC_VERSION__ >= 202311L
  : uint32_t
#endif // defined(__cplusplus) || __STDC_VERSION__ >= 202311L
 {
  /*
   W24: the text of `EMID` (default empty); text bytes 0x20 to 0x7E.
   */
  SB_OUTPUT_STRING_DSDIFF_EDITED_MASTER_ID = 0,
  /*
   W10: a separator at which ID3 values are split; NULL (the default) for none.
   */
  SB_OUTPUT_STRING_ID3_SPLIT = 1,
  /*
   W11, W12: the separator joining both messages in one `COMM`; NULL (the default)
   for one frame each.
   */
  SB_OUTPUT_STRING_ID3_JOIN_MESSAGES = 2,
  /*
   W12: the `COMM` language, three lower-case letters or `XXX` (the default).
   */
  SB_OUTPUT_STRING_ID3_LANGUAGE = 3,
  /*
   W12: the description of the message's `COMM` (default empty).
   */
  SB_OUTPUT_STRING_ID3_MESSAGE_DESCRIPTION = 4,
  /*
   W12: the description of the extra message's `COMM` (default `extra message`).
   */
  SB_OUTPUT_STRING_ID3_EXTRA_MESSAGE_DESCRIPTION = 5,
  /*
   W12: the `TXXX` description of the arranger (default `arranger`).
   */
  SB_OUTPUT_STRING_ID3_ARRANGER_DESCRIPTION = 6,
  /*
   W12: the `TXXX` description of the album artist (default `album artist`).
   */
  SB_OUTPUT_STRING_ID3_ALBUM_ARTIST_DESCRIPTION = 7,
};
#ifndef __cplusplus
#if __STDC_VERSION__ >= 202311L
typedef enum SbOutputString SbOutputString;
#else
typedef uint32_t SbOutputString;
#endif // __STDC_VERSION__ >= 202311L
#endif // __cplusplus

/*
 The chunk orders of `sb_output_options_set_order`.
 */
enum SbOutputOrder
#if defined(__cplusplus) || __STDC_VERSION__ >= 202311L
  : uint32_t
#endif // defined(__cplusplus) || __STDC_VERSION__ >= 202311L
 {
  /*
   W14, inside `PROP`: 0 `FS  `, 1 `CHNL`, 2 `CMPR`, 3 `ABSS`, 4 `LSCO`, each once
   (the default 0 1 2 3 4).
   */
  SB_OUTPUT_ORDER_PROPERTY = 0,
  /*
   W13, the local chunks after `FVER`: 0 `PROP`, 1 the sound data, 2 `DSTI`, 3 `DIIN`,
   4 `COMT`, each the file holds once, `PROP` before the sound data (the default 0 4
   3 1 2).
   */
  SB_OUTPUT_ORDER_LOCAL = 1,
  /*
   W14, inside `DIIN`: 0 `EMID`, 1 the markers, 2 `DIAR`, 3 `DITI`, each once (the
   default 0 1 2 3); chunks that aren't written are skipped.
   */
  SB_OUTPUT_ORDER_INFO = 2,
};
#ifndef __cplusplus
#if __STDC_VERSION__ >= 202311L
typedef enum SbOutputOrder SbOutputOrder;
#else
typedef uint32_t SbOutputOrder;
#endif // __STDC_VERSION__ >= 202311L
#endif // __cplusplus

/*
 Tag items (specification 8, 8.3.5), as passed in `item` arguments.
 */
enum SbTagItem
#if defined(__cplusplus) || __STDC_VERSION__ >= 202311L
  : uint32_t
#endif // defined(__cplusplus) || __STDC_VERSION__ >= 202311L
 {
  /*
   Track title.
   */
  SB_TAG_ITEM_TRACK_TITLE = 0,
  /*
   Track performer.
   */
  SB_TAG_ITEM_PERFORMER = 1,
  /*
   Songwriter.
   */
  SB_TAG_ITEM_SONGWRITER = 2,
  /*
   Composer.
   */
  SB_TAG_ITEM_COMPOSER = 3,
  /*
   Arranger.
   */
  SB_TAG_ITEM_ARRANGER = 4,
  /*
   Message.
   */
  SB_TAG_ITEM_MESSAGE = 5,
  /*
   Extra message.
   */
  SB_TAG_ITEM_EXTRA_MESSAGE = 6,
  /*
   Track title, phonetic.
   */
  SB_TAG_ITEM_TITLE_PHONETIC = 7,
  /*
   Track performer, phonetic.
   */
  SB_TAG_ITEM_PERFORMER_PHONETIC = 8,
  /*
   The source track's number.
   */
  SB_TAG_ITEM_TRACK_NUMBER = 9,
  /*
   The area's track count.
   */
  SB_TAG_ITEM_TRACK_COUNT = 10,
  /*
   ISRC.
   */
  SB_TAG_ITEM_ISRC = 11,
  /*
   Genre names.
   */
  SB_TAG_ITEM_GENRE = 12,
  /*
   Album or disc title.
   */
  SB_TAG_ITEM_ALBUM = 13,
  /*
   Album or disc artist.
   */
  SB_TAG_ITEM_ALBUM_ARTIST = 14,
  /*
   Album or disc publisher.
   */
  SB_TAG_ITEM_PUBLISHER = 15,
  /*
   Album or disc copyright.
   */
  SB_TAG_ITEM_COPYRIGHT = 16,
  /*
   Album sequence number.
   */
  SB_TAG_ITEM_DISC_NUMBER = 17,
  /*
   Album set size.
   */
  SB_TAG_ITEM_DISC_COUNT = 18,
  /*
   Date, `yyyy-MM-dd`, `yyyy-MM` or `yyyy`.
   */
  SB_TAG_ITEM_DATE = 19,
};
#ifndef __cplusplus
#if __STDC_VERSION__ >= 202311L
typedef enum SbTagItem SbTagItem;
#else
typedef uint32_t SbTagItem;
#endif // __STDC_VERSION__ >= 202311L
#endif // __cplusplus

/*
 What a layout's `sb_output_layout_fill` needs per position (`SbOutputLayoutInfo`).
 */
enum SbOutputInput
#if defined(__cplusplus) || __STDC_VERSION__ >= 202311L
  : uint32_t
#endif // defined(__cplusplus) || __STDC_VERSION__ >= 202311L
 {
  /*
   The content (decoded, `C x 4704` bytes).
   */
  SB_OUTPUT_INPUT_CONTENT = 0,
  /*
   The DST equivalents.
   */
  SB_OUTPUT_INPUT_DST_EQUIVALENTS = 1,
  /*
   The DST equivalents, and the content for the frame CRCs.
   */
  SB_OUTPUT_INPUT_DST_EQUIVALENTS_AND_CONTENT = 2,
};
#ifndef __cplusplus
#if __STDC_VERSION__ >= 202311L
typedef enum SbOutputInput SbOutputInput;
#else
typedef uint32_t SbOutputInput;
#endif // __STDC_VERSION__ >= 202311L
#endif // __cplusplus

/*
 What a region of an output file holds.
 */
enum SbOutputRegionKind
#if defined(__cplusplus) || __STDC_VERSION__ >= 202311L
  : uint32_t
#endif // defined(__cplusplus) || __STDC_VERSION__ >= 202311L
 {
  /*
   Bytes before the sound data.
   */
  SB_OUTPUT_REGION_KIND_HEADER = 0,
  /*
   The sound data.
   */
  SB_OUTPUT_REGION_KIND_SOUND_DATA = 1,
  /*
   Chunks after the sound data, or the DSF tag.
   */
  SB_OUTPUT_REGION_KIND_TRAILER = 2,
};
#ifndef __cplusplus
#if __STDC_VERSION__ >= 202311L
typedef enum SbOutputRegionKind SbOutputRegionKind;
#else
typedef uint32_t SbOutputRegionKind;
#endif // __STDC_VERSION__ >= 202311L
#endif // __cplusplus

/*
 The cancellation request of a disc's reads (`sb_disc_cancel_token`): one per image,
 shared by the disc, its clones and their track and raw frames handles. Unlike those
 handles it may be used by several threads at once.
 */
typedef struct SbCancel SbCancel;

/*
 An opened disc image.

 Its state sits in a `RefCell`: every call takes a shared reference to the handle and
 borrows the state, so a call made from inside one of this disc's callbacks finds the
 state borrowed and fails cleanly instead of aliasing it.
 */
typedef struct SbDisc SbDisc;

/*
 The lengths of a range's DST equivalents (specification 8, 8.4.6 "Sizes").
 */
typedef struct SbDstLengths SbDstLengths;

/*
 The layout of one output file.
 */
typedef struct SbOutputLayout SbOutputLayout;

/*
 Output options: the writer's choices of specification 8, 8.6.
 */
typedef struct SbOutputOptions SbOutputOptions;

/*
 A DSD64 to 24-bit PCM converter (`sb_pcm_converter_new`): one rate, cutoff, channel
 count and gain. It belongs to no disc. Converters share nothing: give each thread
 that converts one of its own. Deprecated since scarletbook-ffi 1.1.0 (#398), with the
 `sb_pcm_*` functions (see `sb_pcm_converter_new`).
 */
typedef struct SbPcmConverter SbPcmConverter;

/*
 A pool of decoding threads (`sb_pool_new`), shared by the track audio handles given it.
 Unlike the other handles it holds no state of its own beyond its threads, so it may be
 used by several threads at once.
 */
typedef struct SbPool SbPool;

/*
 How far a track audio or raw frames handle has read (`sb_track_audio_progress`,
 `sb_raw_frames_progress`). Unlike those handles it may be used by several threads at
 once, while the handle reads.
 */
typedef struct SbProgress SbProgress;

/*
 The reading state of one frame range's stored content, or of an area's stored frame
 list, without decoding. Each `sb_raw_frames_read` call reads through the disc it was
 opened from or a clone of it, as for `SbTrackAudio`.
 */
typedef struct SbRawFrames SbRawFrames;

/*
 A seek index of one area (`sb_seek_index_new`, `sb_seek_index_load`): the area's
 reading state every `interval` sectors, so that a range opened with it
 (`sb_range_audio_open_indexed`) starts near its first frame instead of at the area's
 first sector. It belongs to no disc handle: a disc and its clones (`sb_disc_clone`),
 which read the same image, can all use it.

 Keep one index per image. Its key (the area and the image's sector count) cannot tell
 apart two images of the same size and layout, such as two rips of one disc, and an
 index fed from both would mix their state. Within a process an index is therefore of
 the image of the first handle it takes checkpoints from (`sb_track_audio_absorb`,
 `sb_raw_frames_absorb`, `sb_seek_index_extend`), and refuses handles and discs of any
 other image with `SB_STATUS_INVALID_ARGUMENT`. That identity is not saved: a loaded
 index (`sb_seek_index_load`) takes the image of its first absorb or extend, and is
 trusted to be of it (loading is safe, not exact).
 */
typedef struct SbSeekIndex SbSeekIndex;

/*
 Tag items of a file (specification 8, 8.3.5).
 */
typedef struct SbTags SbTags;

/*
 The decoding state of one track or frame range. Each `sb_track_audio_read` call reads through the
 disc it was opened from or a clone of it; that disc must be live for those calls (it may be freed
 before the track handle, which can then only be freed).
 */
typedef struct SbTrackAudio SbTrackAudio;

/*
 Receives one log message: `level` is one of `SB_LOG_ERROR` to `SB_LOG_TRACE`, `message`
 a NUL-terminated UTF-8 line without a trailing newline, valid only during the call.
 */
typedef void (*SbLogFn)(void *user, int32_t level, const char *message);

/*
 Reads up to `len` bytes into `buf`; returns the count (0 at the end), -1 on error, or
 `SB_READ_UNREADABLE`.
 */
typedef int64_t (*SbReadFn)(void *user, uint8_t *buf, size_t len);

/*
 Seeks to `offset` from `whence` (0: start, 1: current, 2: end); returns the new
 position or -1 on error.
 */
typedef int64_t (*SbSeekFn)(void *user, int64_t offset, int32_t whence);

/*
 Reads up to `len` bytes at byte `offset` of the image into `buf`; returns the count (0
 at or past the end), -1 on error, or `SB_READ_UNREADABLE`. May be called from several threads at once (see
 `sb_disc_open_callbacks_at`).
 */
typedef int64_t (*SbReadAtFn)(void *user, uint64_t offset, uint8_t *buf, size_t len);

/*
 Disc-level information.

 Layout: 32 bytes, without padding: `sectors` at offset 0, `sector_size` at 8,
 `version_major` and `version_minor` at 12 and 13, `album_set_size` at 14,
 `album_sequence_number` at 16, `hybrid` and `manufacturer_sector` at 18 and 19, `year`
 at 20, `month` and `day` at 22 and 23, `area_count` at 24, `warning_count` at 28.
 Aligned to 8 (to 4 where `uint64_t` is, as on 32-bit x86).
 */
typedef struct SbDiscInfo {
  /*
   Number of logical sectors in the image.
   */
  uint64_t sectors;
  /*
   Stored sector size: 2048, 2054 or 2064.
   */
  uint32_t sector_size;
  /*
   Master TOC version.
   */
  uint8_t version_major;
  /*
   Master TOC version.
   */
  uint8_t version_minor;
  /*
   Album set size.
   */
  uint16_t album_set_size;
  /*
   Album sequence number.
   */
  uint16_t album_sequence_number;
  /*
   Hybrid disc flag: 1 or 0.
   */
  uint8_t hybrid;
  /*
   Whether the manufacturer sector is present: 1 or 0.
   */
  uint8_t manufacturer_sector;
  /*
   Date (0 = not set).
   */
  uint16_t year;
  /*
   Date (0 = not set).
   */
  uint8_t month;
  /*
   Date (0 = not set).
   */
  uint8_t day;
  /*
   Number of areas (1 or 2).
   */
  uint32_t area_count;
  /*
   Number of warnings.
   */
  uint32_t warning_count;
} SbDiscInfo;

/*
 Information about one area.

 Layout: 52 bytes, aligned to 4, without padding (13 fields of 4 bytes).
 */
typedef struct SbAreaInfo {
  /*
   `SbSlot` it came from.
   */
  uint32_t slot;
  /*
   2 for a `TWOCHTOC` area, 6 for `MULCHTOC`.
   */
  uint32_t kind_channels;
  /*
   LSN of the TOC copy used.
   */
  uint32_t toc_lsn;
  /*
   Area TOC size in sectors.
   */
  uint32_t toc_sectors;
  /*
   Channel count (audio only for 1 to 6).
   */
  uint32_t channel_count;
  /*
   Area configuration byte.
   */
  uint32_t area_config;
  /*
   Sample frequency code (4 = DSD64).
   */
  uint32_t sample_frequency_code;
  /*
   Frame format (low 4 bits; informative).
   */
  uint32_t frame_format;
  /*
   Maximum byte rate.
   */
  uint32_t max_byte_rate;
  /*
   Play time in frames.
   */
  uint32_t playtime_frames;
  /*
   First audio LSN.
   */
  uint32_t audio_start_lsn;
  /*
   Last audio LSN (inclusive).
   */
  uint32_t audio_end_lsn;
  /*
   Number of tracks, numbered from 1.
   */
  uint32_t track_count;
} SbAreaInfo;

/*
 A genre entry as stored (specification 2, 2.4): `sb_disc_genre`.

 Layout: 2 bytes, aligned to 1, without padding.
 */
typedef struct SbGenre {
  /*
   Genre table (category) byte: 1 is the general table, 2 a Japanese one.
   */
  uint8_t category;
  /*
   Genre index byte.
   */
  uint8_t index;
} SbGenre;

/*
 A text channel's locale entry as stored (specification 2, 2.5.1): `sb_disc_text_channel`,
 `sb_area_text_channel`.

 Layout: 4 bytes, aligned to 1, without padding: `language` at 0, `charset` at 2,
 `reserved` at 3.
 */
typedef struct SbTextChannel {
  /*
   The language code's two bytes as stored (an ISO 639-1 code such as "en"), nothing
   removed: 0x00 0x00 is an unset code. The trimmed language of specification 2, 2.5.1
   item 1 is these bytes with every trailing 0x00 and 0x20 removed; no other byte is
   removed or replaced, so **it may contain control characters**, 0x00 included (0x00
   0x65 is U+0000 U+0065). The two bytes are not NUL-terminated: read both. Escape or
   filter them before printing them or putting them in a tag or file name.
   */
  uint8_t language[2];
  /*
   Character set code, the stored byte (the low 3 bits select the character set).
   */
  uint8_t charset;
  /*
   Written as 0.
   */
  uint8_t reserved;
} SbTextChannel;

/*
 A timecode as stored: its three bytes, minutes, seconds and frames (specification 0,
 0.5), not validated (a stored 255:255:255 is given as such).

 Layout: 3 bytes, aligned to 1, without padding (3 fields of 1 byte).
 */
typedef struct SbTimecode {
  /*
   Minutes.
   */
  uint8_t minutes;
  /*
   Seconds.
   */
  uint8_t seconds;
  /*
   Frames.
   */
  uint8_t frames;
} SbTimecode;

/*
 More of an area's TOC fields (specification 3, 3.4 and 3.5): `sb_area_details`.

 Layout: 8 bytes, aligned to 1, without padding (8 fields of 1 byte).
 */
typedef struct SbAreaDetails {
  /*
   Area TOC version (offset 8).
   */
  uint8_t version_major;
  /*
   Area TOC version (offset 9).
   */
  uint8_t version_minor;
  /*
   Maximum available channels (offset 34), as stored.
   */
  uint8_t max_available_channels;
  /*
   Area mute flags (offset 35), as stored.
   */
  uint8_t mute_flags;
  /*
   Track attribute: the low 4 bits of offset 48.
   */
  uint8_t track_attribute;
  /*
   Track offset (offset 68), as stored.
   */
  uint8_t track_offset;
  /*
   Text channel count (offset 80), as stored; `sb_area_text_channel` reads the first
   `min(count, 10)` locale entries.
   */
  uint8_t text_channel_count;
  /*
   Character set code of area locale entry 0 (offset 90), with which all area text is
   decoded, also when the text channel count is 0.
   */
  uint8_t text_charset;
} SbAreaDetails;

/*
 What an area's TOC claims against the audio sectors the image holds (specification 4,
 4.2 and 4.8): `sb_area_capacity`. Figures for the caller's own plausibility check of the
 area's length; the caller chooses the threshold. Every field is defined whatever the TOC
 holds, with no overflow and no NaN.

 Layout: 48 bytes, without padding: `audio_sectors` at offset 0, `capacity` at 8,
 `plain_frame_bound` at 16, `frames_per_sector` at 24, `playtime_frames` at 32,
 `max_track_end` at 36, `has_plain_frame_bound` at 40, then `reserved` at 41 to 47.
 Aligned to 8 (to 4 where `uint64_t` and `double` are, as on 32-bit x86).
 */
typedef struct SbAreaCapacity {
  /*
   `n = max(0, S1' - S0 + 1)`, the area's audio sectors that exist in the image
   (specification 4, 4.2 item 1): 0 when they all lie past its end.
   */
  uint64_t audio_sectors;
  /*
   The capacity `7 x n` (specification 4, 4.8 item 3): a track ending past it is refused
   with `SB_STATUS_TRACK_EXCEEDS_CAPACITY`.
   */
  uint64_t capacity;
  /*
   `floor(n x 2045 / (C x 4704))`, the most plain DSD frames the area's sectors can
   carry, `C` its channel count; valid only when `has_plain_frame_bound` is 1, else 0.
   It bounds plain DSD frames of any image, not DST frames.
   */
  uint64_t plain_frame_bound;
  /*
   `max(playtime_frames, max_track_end) / audio_sectors`; positive infinity when
   `audio_sectors` is 0, whatever the TOC claims, so that a `> limit` test treats such
   an area as implausible. Never NaN.
   */
  double frames_per_sector;
  /*
   The area's play time in frames (`SbAreaInfo.playtime_frames`).
   */
  uint32_t playtime_frames;
  /*
   The largest track end frame (start plus duration, after clamping); 0 when the area
   has no tracks.
   */
  uint32_t max_track_end;
  /*
   1 when `plain_frame_bound` is valid; 0 when the channel count is not 1 to 6, for
   which no audio is produced (specification 4, 4.8 item 1).
   */
  uint8_t has_plain_frame_bound;
  /*
   Reserved: written as 0.
   */
  uint8_t reserved[7];
} SbAreaCapacity;

/*
 Information about one track.

 Layout: 28 bytes, aligned to 4, without padding: the five `uint32_t` at offsets 0 to
 16, the five 1-byte fields at 20 to 24, then `reserved` at 25 to 27.
 */
typedef struct SbTrackInfo {
  /*
   Track number.
   */
  uint32_t number;
  /*
   Start LSN, as stored.
   */
  uint32_t start_lsn;
  /*
   Length in sectors, as stored.
   */
  uint32_t length_sectors;
  /*
   First frame (after clamping).
   */
  uint32_t start_frame;
  /*
   Duration in frames (after clamping).
   */
  uint32_t duration_frames;
  /*
   Start flags byte.
   */
  uint8_t start_flags;
  /*
   Duration flags byte.
   */
  uint8_t duration_flags;
  /*
   Whether the area has genres (`SACD_IGL`): 1 or 0.
   */
  uint8_t has_genre;
  /*
   Genre table byte.
   */
  uint8_t genre_category;
  /*
   Genre index byte.
   */
  uint8_t genre_index;
  /*
   Reserved: written as 0.
   */
  uint8_t reserved[3];
} SbTrackInfo;

/*
 A warning.

 Layout: `lsn` at offset 0, `slot` at 8, `track` at 12, `code` at 16. On 64-bit
 targets 24 bytes, aligned to 8, without padding. On 32-bit targets the pointer `code`
 takes 4 bytes: 20 bytes in all, and 4 bytes of padding at the end where `int64_t` is
 aligned to 8 (as on 32-bit Arm).
 */
typedef struct SbWarning {
  /*
   The LSN the warning concerns, or -1: the malformed sector of
   `audio-sector-malformed`, the master TOC copy used (520 or 530) of
   `master-toc-copy-used`.
   */
  int64_t lsn;
  /*
   `SbSlot`, or -1 if the warning concerns no area.
   */
  int32_t slot;
  /*
   Track number, or 0 if the warning concerns no track.
   */
  uint32_t track;
  /*
   The diagnostic code of specification 7 (a static string). The TOC recovery that
   is on by default adds `master-toc-copy-used` (with `lsn`) and `area-toc2-used`
   (with `slot`, `lsn` -1 and `track` 0).
   */
  const char *code;
} SbWarning;

/*
 Information about one decoded frame.

 Layout: 16 bytes, aligned to 4, without padding (4 fields of 4 bytes).
 */
typedef struct SbFrameInfo {
  /*
   The frame number.
   */
  uint32_t number;
  /*
   `SbFrameStatus`.
   */
  uint32_t status;
  /*
   For an invalid DST frame, the rule of specification 5, 5.6; otherwise 0.
   */
  uint32_t dst_rule;
  /*
   Bytes written: channels x 4704.
   */
  uint32_t size;
} SbFrameInfo;

/*
 Information about one undecoded timeline position.

 Layout: 12 bytes, aligned to 4, without padding (3 fields of 4 bytes).
 */
typedef struct SbRawFrameInfo {
  /*
   The frame number.
   */
  uint32_t number;
  /*
   `SbFrameKind`.
   */
  uint32_t kind;
  /*
   The frame's size in bytes (0 for a missing position): the bytes written, or with
   `SB_STATUS_BUFFER_TOO_SMALL` the bytes needed. At most `SB_MAX_FRAME_BYTES`.
   */
  uint32_t size;
} SbRawFrameInfo;

/*
 Whether a handle's positions are provisional (specification 4, 4.2 item 8, sacd-spec
 `82eac6c`), or the verdict an event reports (`sb_disc_seek_event_next`).

 Layout: 40 bytes, aligned to 8, without padding (2 fields of 8 bytes, then 6 of 4).
 */
typedef struct SbSpeculation {
  /*
   The provisional reading's number (0 for exact positions): events and handles name it
   alike.
   */
  uint64_t claim;
  /*
   `L`, the sector the provisional reading began at (0 before the handle's first read,
   which is when it chooses, and for exact positions). The malformed count and warnings
   of a provisional handle begin there (4.4.5 item 5).
   */
  uint64_t lsn;
  /*
   The area's slot.
   */
  uint32_t slot;
  /*
   `SB_SPECULATION_*`.
   */
  uint32_t state;
  /*
   `u`, the first position read provisionally.
   */
  uint32_t first;
  /*
   For `SB_SPECULATION_REFUTED`: the last position returned, `UINT32_MAX` if none.
   */
  uint32_t last_returned;
  /*
   For `SB_SPECULATION_REFUTED`: positions from this frame on are exact (positions
   `first` to `exact_from - 1` are possibly different, whether or not missing).
   */
  uint32_t exact_from;
  /*
   0.
   */
  uint32_t reserved;
} SbSpeculation;

/*
 A DSDIFF comment for `sb_output_options_add_comment` (specification 8, 8.4.8).

 Layout: `text` at offset 0, three `uint32_t`, then four `uint8_t`; 24 bytes on 64-bit
 targets, 20 on 32-bit ones, without padding.
 */
typedef struct SbComment {
  /*
   NUL-terminated UTF-8 text, written as text bytes (8.4.9); NULL for empty.
   */
  const char *text;
  /*
   Year, 0 to 65 535.
   */
  uint32_t year;
  /*
   0 general, 1 channel, 2 sound source, 3 file history.
   */
  uint32_t kind;
  /*
   The reference of its kind (8.4.8), 0 to 65 535.
   */
  uint32_t reference;
  /*
   Month, 0 to 12.
   */
  uint8_t month;
  /*
   Day, 0 to 31.
   */
  uint8_t day;
  /*
   Hour, 0 to 23.
   */
  uint8_t hour;
  /*
   Minutes, 0 to 59.
   */
  uint8_t minutes;
} SbComment;

/*
 A DSDIFF marker for `sb_output_options_add_marker` (specification 8, 8.4.7).

 Layout: `text` at offset 0, then four `uint32_t`; 24 bytes on 64-bit targets, 20 on
 32-bit ones, without padding.
 */
typedef struct SbMarker {
  /*
   NUL-terminated UTF-8 text, or NULL for none. Each code point is written as the one
   byte of the same value: U+0020 to U+007E, or with departure D2
   (`SB_OUTPUT_OPTION_DSDIFF_DEPARTURE_D2`) also U+00A0 to U+00FF. A code point above
   U+00FF is refused by `sb_output_options_add_marker`; others when a layout is made.
   */
  const char *text;
  /*
   The frame of the area's timeline, from the range's first to its end.
   */
  uint32_t frame;
  /*
   0 track start, 1 track stop, 2 program start, 4 index.
   */
  uint32_t kind;
  /*
   Track flags (0 to 65 535), written on a track start only.
   */
  uint32_t track_flags;
  /*
   0.
   */
  uint32_t reserved;
} SbMarker;

/*
 A layout's description (`sb_output_layout_info`).

 Layout: 48 bytes, aligned to 8, without padding (2 fields of 8 bytes, then 8 of 4).
 */
typedef struct SbOutputLayoutInfo {
  /*
   The file's size in bytes.
   */
  uint64_t size;
  /*
   The memory the layout holds, in bytes.
   */
  uint64_t memory;
  /*
   The format (`SbOutputFormat`).
   */
  uint32_t format;
  /*
   The area's slot.
   */
  uint32_t slot;
  /*
   The range's first frame.
   */
  uint32_t first;
  /*
   The range's end frame (exclusive).
   */
  uint32_t end;
  /*
   The area's channel count.
   */
  uint32_t channels;
  /*
   The source track's number, or 0.
   */
  uint32_t source_track;
  /*
   What `sb_output_layout_fill` needs (`SbOutputInput`).
   */
  uint32_t input;
  /*
   The number of regions.
   */
  uint32_t regions;
} SbOutputLayoutInfo;

/*
 A region of an output file (`sb_output_layout_region`).

 Layout: 24 bytes, aligned to 8, without padding.
 */
typedef struct SbOutputRegion {
  /*
   Its first byte's offset.
   */
  uint64_t offset;
  /*
   Its length.
   */
  uint64_t len;
  /*
   What it holds (`SbOutputRegionKind`).
   */
  uint32_t kind;
  /*
   0.
   */
  uint32_t reserved;
} SbOutputRegion;

/*
 The content a caller holds of one position, for `sb_output_layout_fill`.

 Layout: two pointer and length pairs, then two `uint32_t`; 40 bytes on 64-bit targets,
 24 on 32-bit ones, without padding.
 */
typedef struct SbPositionData {
  /*
   Its content (`C x 4704` bytes), or NULL when the layout doesn't need it.
   */
  const uint8_t *content;
  /*
   The content's length.
   */
  size_t content_len;
  /*
   Its DST equivalent as the file holds it, or NULL when the layout doesn't need it.
   */
  const uint8_t *dst_equivalent;
  /*
   The DST equivalent's length.
   */
  size_t dst_equivalent_len;
  /*
   The position's frame number.
   */
  uint32_t number;
  /*
   0.
   */
  uint32_t reserved;
} SbPositionData;

/*
 One file of a chain of ranges (`sb_output_dsf_chain_plan`; specification 8, 8.2.7,
 sacd-spec e069569).

 Layout: 40 bytes, aligned to 8, without padding (2 fields of 8 bytes, then 6 of 4).
 */
typedef struct SbDsfChainFile {
  /*
   `p_i`, the first byte of each channel's byte timeline the file holds (8.2.7 items 1
   to 3); 0 when `status` is not `SB_STATUS_OK`.
   */
  uint64_t byte_first;
  /*
   `p_{i+1}`, the end of those bytes: the stream holds `S = byte_end - byte_first`
   bytes per channel.
   */
  uint64_t byte_end;
  /*
   `a_i`, the range's first frame.
   */
  uint32_t first;
  /*
   `b_i`, the range's end frame (exclusive).
   */
  uint32_t end;
  /*
   `a_1` of the file's chain, for the option `SB_OUTPUT_OPTION_DSF_CHAIN_FIRST`; 0 when `status` is not
   `SB_STATUS_OK`.
   */
  uint32_t chain_first;
  /*
   `b_K` of the file's chain, for the option `SB_OUTPUT_OPTION_DSF_CHAIN_END`; 0 when `status` is not
   `SB_STATUS_OK`.
   */
  uint32_t chain_end;
  /*
   `SB_STATUS_OK`, or the status of the checks that skip or refuse the range (8.1 item
   2): the one `sb_output_layout_new` gives for it, such as `SB_STATUS_TRACK_EMPTY`.
   Such a range splits the chain (8.2.7 item 3).
   */
  int32_t status;
  /*
   0.
   */
  uint32_t reserved;
} SbDsfChainFile;

/*
 The header of a `sb_disc_toc` layout, at offset 0.

 Layout: 56 bytes, aligned to 4: `magic` at 0, `major` at 8, `minor` at 10, `size` at
 12, `disc_offset` at 16, the four record sizes at 20, 22, 24 and 26, `areas_offset` at
 28, `area_count` at 32, `warnings_offset` at 36, `warning_count` at 40,
 `strings_offset` at 44, `strings_size` at 48, `reserved` at 52.
 */
typedef struct SbTocHeader {
  /*
   The bytes "SBTOC" and three NULs.
   */
  uint8_t magic[8];
  /*
   `SB_TOC_MAJOR` of the library that wrote the layout.
   */
  uint16_t major;
  /*
   `SB_TOC_MINOR` of the library that wrote the layout.
   */
  uint16_t minor;
  /*
   The layout's size in bytes (what `*len` receives).
   */
  uint32_t size;
  /*
   Offset of the `SbTocDisc` record.
   */
  uint32_t disc_offset;
  /*
   Size of the disc record (256 in format 1.0).
   */
  uint16_t disc_record_size;
  /*
   Size of each area record (152 in format 1.0).
   */
  uint16_t area_record_size;
  /*
   Size of each track record (168 in format 1.0).
   */
  uint16_t track_record_size;
  /*
   Size of each warning record (24 in format 1.0).
   */
  uint16_t warning_record_size;
  /*
   Offset of the first area record; the others follow, `area_record_size` apart, in
   `sb_disc_area` index order.
   */
  uint32_t areas_offset;
  /*
   Number of area records (`SbDiscInfo.area_count`).
   */
  uint32_t area_count;
  /*
   Offset of the first warning record; the others follow, `warning_record_size` apart,
   in `sb_disc_warning` index order.
   */
  uint32_t warnings_offset;
  /*
   Number of warning records (`SbDiscInfo.warning_count`).
   */
  uint32_t warning_count;
  /*
   Offset of the string area, where every `SbTocStr` points.
   */
  uint32_t strings_offset;
  /*
   Size of the string area.
   */
  uint32_t strings_size;
  /*
   Written as 0.
   */
  uint32_t reserved;
} SbTocHeader;

/*
 A string in a `sb_disc_toc` layout: `length` bytes at byte `offset` of the layout,
 followed by a NUL that `length` does not count; `offset` is `SB_TOC_ABSENT` (and
 `length` 0) for an absent string, where the per-field call returns
 `SB_STATUS_ABSENT`. Text is UTF-8, as from `sb_disc_string`, and may contain control
 characters as described there; `length` is authoritative. Stored catalogue numbers and
 the manufacturer sector are bytes as stored.

 Layout: 8 bytes, aligned to 4: `offset` at 0, `length` at 4.
 */
typedef struct SbTocStr {
  /*
   Byte offset from the start of the layout, or `SB_TOC_ABSENT`.
   */
  uint32_t offset;
  /*
   Length in bytes, without the trailing NUL.
   */
  uint32_t length;
} SbTocStr;

/*
 The disc record of a `sb_disc_toc` layout.

 Layout (format 1.0): 256 bytes, aligned to 8: `info` at 0, `album_genres` at 32,
 `disc_genres` at 40, `text_channel_count` at 48, `text_charset` at 49, `disc_flags` at
 50, `reserved` at 51, `text_channels` at 52, `reserved2` at 84, `strings` at 88,
 `catalog_numbers_stored` at 232, `manufacturer` at 248.
 */
typedef struct SbTocDisc {
  /*
   As `sb_disc_info`.
   */
  struct SbDiscInfo info;
  /*
   As `sb_disc_genre` with `SB_GENRE_LIST_ALBUM`, indexes 0 to 3.
   */
  struct SbGenre album_genres[4];
  /*
   As `sb_disc_genre` with `SB_GENRE_LIST_DISC`, indexes 0 to 3.
   */
  struct SbGenre disc_genres[4];
  /*
   As `sb_disc_text_channel_count`, as stored (may exceed 8).
   */
  uint8_t text_channel_count;
  /*
   The master TOC's text character set code byte, as stored.
   */
  uint8_t text_charset;
  /*
   The disc flags byte, as stored (`SbDiscInfo.hybrid` is its bit 7).
   */
  uint8_t disc_flags;
  /*
   Written as 0.
   */
  uint8_t reserved;
  /*
   As `sb_disc_text_channel`, for the first `min(text_channel_count, 8)`; zero after.
   */
  struct SbTextChannel text_channels[8];
  /*
   Written as 0.
   */
  uint32_t reserved2;
  /*
   As `sb_disc_string`, fields 0 to 17 (`SbDiscString`).
   */
  struct SbTocStr strings[18];
  /*
   As `sb_disc_catalog_number_stored`: the album's, then the disc's.
   */
  struct SbTocStr catalog_numbers_stored[2];
  /*
   As `sb_disc_manufacturer`: absent when `info.manufacturer_sector` is 0.
   */
  struct SbTocStr manufacturer;
} SbTocDisc;

/*
 An area record of a `sb_disc_toc` layout.

 Layout (format 1.0): 152 bytes, aligned to 4: `info` at 0, `details` at 52,
 `loudspeaker_layout` at 60, `channel_speakers` at 64, `playtime_stored` at 70,
 `reserved` at 73, `reserved2` at 74, `tracks_offset` at 76, `strings` at 80,
 `text_channels` at 112.
 */
typedef struct SbTocArea {
  /*
   As `sb_disc_area`.
   */
  struct SbAreaInfo info;
  /*
   As `sb_area_details`.
   */
  struct SbAreaDetails details;
  /*
   As `sb_area_loudspeaker_layout`.
   */
  uint32_t loudspeaker_layout;
  /*
   As `sb_area_channel_speaker`, for the first `min(info.channel_count, 6)`; 0 after.
   */
  uint8_t channel_speakers[6];
  /*
   As `sb_area_playtime_stored`.
   */
  struct SbTimecode playtime_stored;
  /*
   Written as 0.
   */
  uint8_t reserved;
  /*
   Written as 0.
   */
  uint16_t reserved2;
  /*
   Offset of the area's first track record; the others follow, `track_record_size`
   apart, `info.track_count` in all, in track number order from 1.
   */
  uint32_t tracks_offset;
  /*
   As `sb_area_string`, fields 0 to 3 (`SbAreaString`).
   */
  struct SbTocStr strings[4];
  /*
   As `sb_area_text_channel`, for the first `min(details.text_channel_count, 10)`;
   zero after.
   */
  struct SbTextChannel text_channels[10];
} SbTocArea;

/*
 A track record of a `sb_disc_toc` layout.

 Layout (format 1.0): 168 bytes, aligned to 4: `info` at 0, `start_stored` at 28,
 `duration_stored` at 31, `reserved` at 34, `strings` at 36, `reserved2` at 164.
 */
typedef struct SbTocTrack {
  /*
   As `sb_track_info`.
   */
  struct SbTrackInfo info;
  /*
   As `sb_track_timecodes_stored`: the start.
   */
  struct SbTimecode start_stored;
  /*
   As `sb_track_timecodes_stored`: the duration.
   */
  struct SbTimecode duration_stored;
  /*
   Written as 0.
   */
  uint8_t reserved[2];
  /*
   As `sb_track_string`, fields 0 to 14 (`SbTrackString`); entry 15 is reserved and
   always absent.
   */
  struct SbTocStr strings[16];
  /*
   Written as 0; keeps records a multiple of 8 bytes.
   */
  uint32_t reserved2;
} SbTocTrack;

/*
 A warning record of a `sb_disc_toc` layout.

 Layout (format 1.0): 24 bytes, aligned to 8: `lsn` at 0, `slot` at 8, `track` at 12,
 `code` at 16.
 */
typedef struct SbTocWarning {
  /*
   As `SbWarning.lsn`.
   */
  int64_t lsn;
  /*
   As `SbWarning.slot`.
   */
  int32_t slot;
  /*
   As `SbWarning.track`.
   */
  uint32_t track;
  /*
   The code's name, as `SbWarning.code`.
   */
  struct SbTocStr code;
} SbTocWarning;

#ifdef __cplusplus
extern "C" {
#endif // __cplusplus

/*
 The ABI version the library was built with; compare it with `SB_ABI_VERSION` from the
 header you compiled against.
 */
uint32_t sb_abi_version(void);

/*
 The library version, a static NUL-terminated string.
 */
const char *sb_version(void);

/*
 How the library was built, a static NUL-terminated string of space-separated
 `key=value` pairs, values without spaces, in this order:

 - `version`: as `sb_version()`;
 - `target`: the target triple, for example `x86_64-unknown-linux-gnu`;
 - `profile`: the Cargo profile (`dist` for the release assets, `release`, `dev`) and
   `opt-level` its optimisation level;
 - `features`: the library's enabled Cargo features, comma-separated (`parallel`), or
   `none`;
 - `target-features`: the CPU features the code was compiled for, comma-separated, as
   the compiler names them (a generic x86-64 build lists `fxsr,sse,sse2`), or `none`;
 - `rustc`: the compiler version;
 - `commit`: the commit of this repository the library was built from:
   `SCARLETBOOK_COMMIT` at build time, else `GITHUB_SHA` in this repository's own GitHub
   Actions runs, else git's HEAD when the source is this repository's work tree, else
   `unknown` (a build from a vendored copy or a package, or by another repository's CI,
   reports no commit of its own).

 More keys may be added; parse by key, not by position. The call allocates nothing and
 does no I/O.
 */
const char *sb_build_info(void);

/*
 The message of the calling thread's last failed call (empty if the last call that
 returns a status succeeded). Valid until the thread's next call into this library,
 except a `_free` function: the `_free` functions neither clear nor set it, so it can
 still be read after freeing handles on an error path. Only a panic caught inside a
 `_free` function sets it, as a bug report.
 */
const char *sb_last_error_message(void);

/*
 The name of a status code (a static string), or "unknown".
 */
const char *sb_status_name(int32_t status);

/*
 Opens a disc image file. `path` is a NUL-terminated UTF-8 path. On failure `*out` is
 set to NULL.

 # Safety

 `path` must be NULL or a valid NUL-terminated string; `out` NULL or valid for a write.
 */
SbStatus sb_disc_open_file(const char *path, struct SbDisc **out);

/*
 `sb_disc_open_file`, reporting to a log callback from the format detection on (see
 `sb_disc_set_log`).

 # Safety

 As `sb_disc_open_file` and `sb_disc_set_log`.
 */
SbStatus sb_disc_open_file_with_log(const char *path,
                                    SbLogFn log,
                                    void *log_user,
                                    int32_t level,
                                    struct SbDisc **out);

/*
 Opens a disc image held in memory. The bytes are copied; the caller may free `data`
 when the call returns. On failure `*out` is set to NULL; `SB_STATUS_OUT_OF_MEMORY` if
 the copy cannot be allocated.

 # Safety

 `data` must be NULL (only with `len` 0) or valid for `len` bytes of reads; `out` NULL
 or valid for a write.
 */
SbStatus sb_disc_open_memory(const uint8_t *data, size_t len, struct SbDisc **out);

/*
 `sb_disc_open_memory`, reporting to a log callback from the format detection on (see
 `sb_disc_set_log`).

 # Safety

 As `sb_disc_open_memory` and `sb_disc_set_log`.
 */
SbStatus sb_disc_open_memory_with_log(const uint8_t *data,
                                      size_t len,
                                      SbLogFn log,
                                      void *log_user,
                                      int32_t level,
                                      struct SbDisc **out);

/*
 Opens a disc image read through callbacks. On failure `*out` is set to NULL.

 The callbacks run during this call and during `sb_track_audio_read`,
 `sb_raw_frames_read` and `sb_disc_read_sectors`, on the calling thread. A callback that calls back into this
 library with this disc or one of its track audio or raw frames handles gets
 `SB_STATUS_INVALID_ARGUMENT` (and their _free functions do nothing); other handles may
 be used.

 # Safety

 `read` and `seek` must be safe to call with `user`, from any thread the disc is moved
 to, until the disc is freed; they must not unwind; `read` must write at most `len`
 bytes to `buf`. `out` must be NULL or valid for a write.
 */
SbStatus sb_disc_open_callbacks(SbReadFn read,
                                SbSeekFn seek,
                                void *user,
                                struct SbDisc **out);

/*
 `sb_disc_open_callbacks`, reporting to a log callback from the format detection on
 (see `sb_disc_set_log`). `user` goes to the read and seek callbacks, `log_user` to the
 log callback.

 # Safety

 As `sb_disc_open_callbacks` and `sb_disc_set_log`.
 */
SbStatus sb_disc_open_callbacks_with_log(SbReadFn read,
                                         SbSeekFn seek,
                                         void *user,
                                         SbLogFn log,
                                         void *log_user,
                                         int32_t level,
                                         struct SbDisc **out);

/*
 Opens a disc image of `size` bytes read through a positional read callback, which is
 given the offset of each read and so can serve the disc and its clones (`sb_disc_clone`)
 on several threads at once. On failure `*out` is set to NULL.

 The callback runs during this call and during `sb_track_audio_read` and
 `sb_raw_frames_read`, on the calling thread, with the rules of `sb_disc_open_callbacks`
 for calling back into this library; clones of the disc used on several threads call it
 on those threads at the same time. `size` is the image's length (what `seek` to the end
 gives for `sb_disc_open_callbacks`): a short count or -1 fails the read that needed it
 (`SB_STATUS_IO`).

 # Safety

 `read_at` must be safe to call with `user` from any thread, concurrently, until the
 disc and all its clones are freed; it must not unwind, and must write at most `len`
 bytes to `buf`. `out` must be NULL or valid for a write.
 */
SbStatus sb_disc_open_callbacks_at(SbReadAtFn read_at,
                                   uint64_t size,
                                   void *user,
                                   struct SbDisc **out);

/*
 `sb_disc_open_callbacks_at`, reporting to a log callback from the format detection on
 (see `sb_disc_set_log`). `user` goes to the read callback, `log_user` to the log
 callback.

 # Safety

 As `sb_disc_open_callbacks_at` and `sb_disc_set_log`.
 */
SbStatus sb_disc_open_callbacks_at_with_log(SbReadAtFn read_at,
                                            uint64_t size,
                                            void *user,
                                            SbLogFn log,
                                            void *log_user,
                                            int32_t level,
                                            struct SbDisc **out);

/*
 Opens a clone of a disc: the same image with a reading position of its own, sharing
 the disc's parsed TOC, warnings and sector format, without the log callback (see
 `sb_disc_clone_with_log`). For reads of one image on several threads at once, give each
 thread a clone: each is a handle of its own, used by one thread at a time as any handle.
 On failure `*out` is set to NULL.

 A disc and its clones read the same image: a track audio or raw frames handle opened
 from any of them may be read through any other (`sb_track_audio_read`,
 `sb_raw_frames_read`), and continued through any other (`_open_next`). Each may be freed
 before or after the others.

 Discs opened from a file or from memory can be cloned; reads through a file use the
 same file handle, at their own offsets (on Windows, the system may serialise reads
 through one handle). A disc opened with read and seek callbacks has a single position:
 cloning it fails with `SB_STATUS_INVALID_ARGUMENT`. The clone checks the image again
 (its length and TOC sectors): `SB_STATUS_IO` if that read fails.

 # Safety

 `disc` must be NULL or a live handle; `out` NULL or valid for a write.
 */
SbStatus sb_disc_clone(const struct SbDisc *disc, struct SbDisc **out);

/*
 `sb_disc_clone`, with the clone reporting to a log callback of its own from the check
 of the image on (see `sb_disc_set_log`). The callback is the clone's: replacing or
 freeing the original's does not affect it.

 # Safety

 As `sb_disc_clone` and `sb_disc_set_log`.
 */
SbStatus sb_disc_clone_with_log(const struct SbDisc *disc,
                                SbLogFn log,
                                void *log_user,
                                int32_t level,
                                struct SbDisc **out);

/*
 Opens a clone of any disc read through new read and seek callbacks (see
 `sb_disc_open_callbacks`), for example over a second handle of the image's file: as
 `sb_disc_clone`, with the clone reading through `read` and `seek`. The reader is
 checked: it must have the image's length and the same TOC sectors, else
 `SB_STATUS_INVALID_ARGUMENT`; that cannot prove every sector the same, which is the
 caller's responsibility. The clone has a single position: `sb_disc_clone` refuses it,
 while `sb_disc_clone_callbacks` takes it. On failure `*out` is set to NULL.

 # Safety

 As `sb_disc_clone` for `disc` and `out`, and as `sb_disc_open_callbacks` for `read`,
 `seek` and `user`, until the clone is freed.
 */
SbStatus sb_disc_clone_callbacks(const struct SbDisc *disc,
                                 SbReadFn read,
                                 SbSeekFn seek,
                                 void *user,
                                 struct SbDisc **out);

/*
 `sb_disc_clone_callbacks`, with the clone reporting to a log callback of its own (see
 `sb_disc_clone_with_log`). `user` goes to the read and seek callbacks, `log_user` to the
 log callback.

 # Safety

 As `sb_disc_clone_callbacks` and `sb_disc_set_log`.
 */
SbStatus sb_disc_clone_callbacks_with_log(const struct SbDisc *disc,
                                          SbReadFn read,
                                          SbSeekFn seek,
                                          void *user,
                                          SbLogFn log,
                                          void *log_user,
                                          int32_t level,
                                          struct SbDisc **out);

/*
 Sets, replaces or removes (`log` NULL or `level` `SB_LOG_OFF`) a disc's log callback.
 It receives the messages at `level` and more severe ones (`SB_LOG_ERROR` <
 `SB_LOG_WARN` < ... < `SB_LOG_TRACE`), from the next call on. To also get the format
 detection and TOC messages, open the disc with a `_with_log` function. Without a
 callback, or above its level, no message is formatted.

 Calls with this disc and its track handles invoke the callback on the calling thread
 while they run, in order. A track handle decoding on a pool (`sb_track_audio_set_pool`;
 in a library built with the `parallel` feature, every track handle) also invokes it
 from the pool's threads, which decode ahead of the caller: at `SB_LOG_TRACE` (groups
 of frames decoded) and `SB_LOG_ERROR` (an internal error), possibly concurrently with
 other calls of it and after the call that started the work has returned; such lines
 can interleave with the calling thread's. Frame problems are reported on the calling
 thread, in frame order. Once sb_disc_set_log or sb_disc_free returns, the previous
 callback is not called again (they wait for calls on other threads to return).

 A pool thread's message can also be delivered on a thread that waits for a frame inside
 `sb_track_audio_read` when that thread is one of a pool's (the pool runs pending work
 there; for example a callback on a pool thread that reads another handle), and the callback
 can be entered again on a thread that is already inside it (when the callback itself
 calls this library, with any handle, and that call waits for decoding). A callback
 that takes a non-recursive lock which it, or the caller around its calls to this
 library, already holds can therefore deadlock.

 Lines about problems are capped: at most 4096 per kind (malformed sectors and
 discarded frames per area scan, missing and invalid frames per track), then one line
 saying the rest are suppressed. The counts (`sb_track_audio_counts`,
 `sb_track_audio_malformed_sectors`) are kept in full.

 The message is valid only during the call. The callback must not unwind. It may call
 this library with other handles. With this disc or its track handles, it may do so only
 when it runs on the thread of the call that invoked it, where a call that conflicts
 with the running one fails with `SB_STATUS_INVALID_ARGUMENT`; from a pool thread that
 would use the handle from two threads at once (`sb_track_audio_set_pool` and the
 `_free` functions included).

 Returns `SB_STATUS_INVALID_ARGUMENT` for a level outside `SB_LOG_OFF` to
 `SB_LOG_TRACE`, or when called from one of this disc's callbacks; the log is then
 unchanged.

 # Safety

 `disc` must be NULL or a live handle. `log` must be safe to call with `user` from any
 thread, concurrently, until it is replaced or the disc is freed.
 */
SbStatus sb_disc_set_log(const struct SbDisc *disc, SbLogFn log, void *user, int32_t level);

/*
 Frees a disc. NULL is ignored, and so is a disc whose callback is running (the call is
 then a no-op). Track audio handles opened from it can afterwards only be freed, or
 read through a clone of it (`sb_disc_clone`). Its clones stay usable.

 # Safety

 `disc` must be NULL or a live handle, freed only once.
 */
void sb_disc_free(struct SbDisc *disc);

/*
 Disc-level information.

 # Safety

 `disc` must be NULL or a live handle; `out` NULL or valid for a write.
 */
SbStatus sb_disc_info(const struct SbDisc *disc, struct SbDiscInfo *out);

/*
 Copies a disc-level string (`SbDiscString`).

 These strings are returned as the specification defines them and **may contain control
 characters**. ISRCs and catalogue numbers (specification 2, 2.6.5 item 4) keep C0,
 U+007F (DEL) and U+0080 to U+009F (C1). Text items (2.6.4 item 3) have each C0 code
 point replaced with a space, so U+001B (ESC) is the only escape-sequence starter
 removed, but keep DEL and C1. U+009B (CSI), for example, starts a terminal control
 sequence on terminals that honour 8-bit controls, so do not pass a string straight to
 printf or a terminal: escape or filter it for its use, including tags and file names.
 `*len` is the string's authoritative length; use it, not strlen (the copy-out
 convention in the header's introduction).

 # Safety

 `disc` must be NULL or a live handle; `buf` NULL or valid for `cap` bytes; `len` NULL
 or valid for a write.
 */
SbStatus sb_disc_string(const struct SbDisc *disc,
                        uint32_t field,
                        char *buf,
                        size_t cap,
                        size_t *len);

/*
 Information about area `index` (0 or 1, in slot order).

 # Safety

 `disc` must be NULL or a live handle; `out` NULL or valid for a write.
 */
SbStatus sb_disc_area(const struct SbDisc *disc, uint32_t index, struct SbAreaInfo *out);

/*
 Writes the loudspeaker layout (`SB_LAYOUT_*`) of the area from `slot` to `*layout`.

 # Safety

 `disc` must be NULL or a live handle; `layout` NULL or valid for a write.
 */
SbStatus sb_area_loudspeaker_layout(const struct SbDisc *disc, uint32_t slot, uint32_t *layout);

/*
 Writes the loudspeaker (`SB_SPEAKER_*`) of channel `index` of the area from `slot` to
 `*speaker`. Channels are numbered from 0 in the order they appear in a decoded frame,
 up to the channel count less 1; a larger index is an invalid argument. The order is
 informative (specification 3, 3.4.1). An area without a defined layout gives
 `SB_SPEAKER_UNSPECIFIED` for every channel.

 # Safety

 `disc` must be NULL or a live handle; `speaker` NULL or valid for a write.
 */
SbStatus sb_area_channel_speaker(const struct SbDisc *disc,
                                 uint32_t slot,
                                 uint32_t index,
                                 uint32_t *speaker);

/*
 Copies an area string (`SbAreaString`) of the area from `slot`.

 These strings are returned as specification 2, 2.6.4 item 3 defines them and **may
 contain control characters**: each C0 code point is replaced with a space, so U+001B
 (ESC) is the only escape-sequence starter removed, but U+007F (DEL) and U+0080 to
 U+009F (C1) are kept. U+009B (CSI), for example, starts a terminal control sequence on
 terminals that honour 8-bit controls, so do not pass a string straight to printf or a
 terminal: escape or filter it for its use, including tags and file names. `*len` is the
 string's authoritative length; use it, not strlen (the copy-out convention in the
 header's introduction).

 # Safety

 As `sb_disc_string`.
 */
SbStatus sb_area_string(const struct SbDisc *disc,
                        uint32_t slot,
                        uint32_t field,
                        char *buf,
                        size_t cap,
                        size_t *len);

/*
 Genre `index` (0 to 3) of the master TOC's album (`SB_GENRE_LIST_ALBUM`) or disc
 (`SB_GENRE_LIST_DISC`) genres, as stored.

 # Safety

 `disc` must be NULL or a live handle; `out` NULL or valid for a write.
 */
SbStatus sb_disc_genre(const struct SbDisc *disc,
                       uint32_t list,
                       uint32_t index,
                       struct SbGenre *out);

/*
 The master TOC's text channel count (offset 128), as stored (0 to 255);
 `sb_disc_text_channel` reads the first `min(count, 8)` locale entries.

 # Safety

 `disc` must be NULL or a live handle; `count` NULL or valid for a write.
 */
SbStatus sb_disc_text_channel_count(const struct SbDisc *disc, uint32_t *count);

/*
 The locale entry of master TOC text channel `index`, below `min(count, 8)` of
 `sb_disc_text_channel_count` (the reported locale list, specification 2, 2.5.2);
 `SB_STATUS_INVALID_ARGUMENT` for another index.

 The language code is two bytes as stored (`SbTextChannel.language`): they **may be
 control characters**, 0x00 included (specification 2, 2.5.1 item 1), and are not
 NUL-terminated. Read both bytes; escape or filter them before printing them or putting
 them in a tag or file name.

 # Safety

 `disc` must be NULL or a live handle; `out` NULL or valid for a write.
 */
SbStatus sb_disc_text_channel(const struct SbDisc *disc, uint32_t index, struct SbTextChannel *out);

/*
 Copies a catalogue number as stored: `field` is `SB_DISC_STRING_ALBUM_CATALOG_NUMBER`
 or `SB_DISC_STRING_DISC_CATALOG_NUMBER`, and the bytes are the field's up to its first
 0x00 (all 16 if there is none), padding kept, unmapped and untrimmed (specification 2,
 2.6.5 step 1); `sb_disc_string` gives the trimmed string. The copy-out convention is
 that of strings, with a terminating NUL, but the bytes are as stored: not necessarily
 UTF-8 (they contain no 0x00). Empty when the field starts with 0x00; never absent.

 # Safety

 As `sb_disc_string`.
 */
SbStatus sb_disc_catalog_number_stored(const struct SbDisc *disc,
                                       uint32_t field,
                                       char *buf,
                                       size_t cap,
                                       size_t *len);

/*
 Copies the manufacturer data: bytes 8 to 2047 of the master TOC's manufacturer sector
 (LSN 519), opaque (specification 2, 2.7), when its `SACD_Man` signature is present
 (`SbDiscInfo.manufacturer_sector`). `*len` (required) receives the size,
 `SB_MANUFACTURER_BYTES`, or 0 and `SB_STATUS_ABSENT` without the sector. With `buf`
 NULL or `cap` below the size, the call returns `SB_STATUS_BUFFER_TOO_SMALL` and
 writes nothing else. No NUL is added.

 # Safety

 `disc` must be NULL or a live handle; `buf` NULL or valid for `cap` bytes of writes;
 `len` NULL or valid for a write.
 */
SbStatus sb_disc_manufacturer(const struct SbDisc *disc, uint8_t *buf, size_t cap, size_t *len);

/*
 The total play time of the area from `slot` as stored (area TOC offset 64,
 specification 3); `SbAreaInfo.playtime_frames` is its frame number.

 # Safety

 `disc` must be NULL or a live handle; `out` NULL or valid for a write.
 */
SbStatus sb_area_playtime_stored(const struct SbDisc *disc, uint32_t slot, struct SbTimecode *out);

/*
 The start and duration of track `number` of the area from `slot` as stored in the area
 TOC's `SACDTRL2` (specification 3, 3.7.2): before the clamping of 3.9.2, whatever their
 range. `SbTrackInfo.start_frame` and `duration_frames` are their frame numbers after
 clamping. Both outputs are required.

 # Safety

 `disc` must be NULL or a live handle; `start` and `duration` NULL or valid for writes.
 */
SbStatus sb_track_timecodes_stored(const struct SbDisc *disc,
                                   uint32_t slot,
                                   uint32_t number,
                                   struct SbTimecode *start,
                                   struct SbTimecode *duration);

/*
 More TOC fields of the area from `slot` (`SbAreaDetails`).

 # Safety

 `disc` must be NULL or a live handle; `out` NULL or valid for a write.
 */
SbStatus sb_area_details(const struct SbDisc *disc, uint32_t slot, struct SbAreaDetails *out);

/*
 What the TOC of the area from `slot` claims against the audio sectors the image holds
 (`SbAreaCapacity`; specification 4, 4.2 and 4.8). It reads nothing: the figures come
 from the TOC and the image size known since the disc was opened. Fails with
 `SB_STATUS_NO_SUCH_AREA`.

 # Safety

 `disc` must be NULL or a live handle; `out` NULL or valid for a write.
 */
SbStatus sb_area_capacity(const struct SbDisc *disc, uint32_t slot, struct SbAreaCapacity *out);

/*
 The locale entry of text channel `index` of the area from `slot`, below
 `min(SbAreaDetails.text_channel_count, 10)` (the reported area locale list,
 specification 3, 3.5); `SB_STATUS_INVALID_ARGUMENT` for another index.

 The language code is two bytes as stored (`SbTextChannel.language`): they **may be
 control characters**, 0x00 included (specification 2, 2.5.1 item 1), and are not
 NUL-terminated. Read both bytes; escape or filter them before printing them or putting
 them in a tag or file name.

 # Safety

 `disc` must be NULL or a live handle; `out` NULL or valid for a write.
 */
SbStatus sb_area_text_channel(const struct SbDisc *disc,
                              uint32_t slot,
                              uint32_t index,
                              struct SbTextChannel *out);

/*
 Information about track `number` (1-based) of the area from `slot`.

 # Safety

 `disc` must be NULL or a live handle; `out` NULL or valid for a write.
 */
SbStatus sb_track_info(const struct SbDisc *disc,
                       uint32_t slot,
                       uint32_t number,
                       struct SbTrackInfo *out);

/*
 Copies a track string (`SbTrackString`).

 These strings are returned as the specification defines them and **may contain control
 characters**. ISRCs and catalogue numbers (specification 2, 2.6.5 item 4) keep C0,
 U+007F (DEL) and U+0080 to U+009F (C1). Text items (2.6.4 item 3) have each C0 code
 point replaced with a space, so U+001B (ESC) is the only escape-sequence starter
 removed, but keep DEL and C1. U+009B (CSI), for example, starts a terminal control
 sequence on terminals that honour 8-bit controls, so do not pass a string straight to
 printf or a terminal: escape or filter it for its use, including tags and file names.
 `*len` is the string's authoritative length; use it, not strlen (the copy-out
 convention in the header's introduction).

 # Safety

 As `sb_disc_string`.
 */
SbStatus sb_track_string(const struct SbDisc *disc,
                         uint32_t slot,
                         uint32_t number,
                         uint32_t field,
                         char *buf,
                         size_t cap,
                         size_t *len);

/*
 Warning `index` (0 to `warning_count - 1`) emitted while reading the TOC.

 # Safety

 `disc` must be NULL or a live handle; `out` NULL or valid for a write.
 */
SbStatus sb_disc_warning(const struct SbDisc *disc, uint32_t index, struct SbWarning *out);

/*
 Marks the `count` sectors from `lsn` of the disc's image as unreadable (#435), for the
 disc and its clones, which share one set. Every track audio or raw frames handle that
 reads them afterwards (opened before or after this call) never asks the image for
 them and never decodes from part of a frame: each timeline position whose frame has a
 byte in them, or starts in them, is reported lost (`SB_FRAME_STATUS_LOST`,
 `SB_FRAME_KIND_LOST`) and counted by `sb_track_audio_lost` and `sb_raw_frames_lost`,
 not as missing; reading resumes at the next frame that starts in a readable sector, at
 its own frame number, and every other position is as without the mark. A handle
 that has already demultiplexed the frames of a sector (a track audio handle holds a
 bounded window of them ahead) keeps them; sectors it has only read ahead into its
 buffer are checked again when processed. A seek index takes reading state from past a
 marked sector only from a read that met the same marks before that point (#441). The
 TOC, read when the disc was opened, is not affected. A range
 past `UINT64_MAX` ends there; `count` 0 marks nothing.

 # Safety

 `disc` must be NULL or a live handle.
 */
SbStatus sb_disc_unreadable_add(const struct SbDisc *disc, uint64_t lsn, uint64_t count);

/*
 Marks the `count` sectors from `lsn` readable again (see `sb_disc_unreadable_add`).
 Handles that already read them keep what they read.

 # Safety

 `disc` must be NULL or a live handle.
 */
SbStatus sb_disc_unreadable_remove(const struct SbDisc *disc, uint64_t lsn, uint64_t count);

/*
 The `index`th run of unreadable sectors of the disc's image, in increasing order:
 its first sector in `*lsn` and its length in `*count`. Runs are merged, and include
 the sectors a read callback reported (`SB_READ_UNREADABLE`). Returns `SB_STATUS_ABSENT`
 past the last run, writing nothing.

 # Safety

 `disc` must be NULL or a live handle; `lsn` and `count` NULL or valid for writes
 (both are required).
 */
SbStatus sb_disc_unreadable_range(const struct SbDisc *disc,
                                  uint64_t index,
                                  uint64_t *lsn,
                                  uint64_t *count);

/*
 Copies the user data of the logical sectors `[lsn, lsn + count)` into `buf`, 2048
 bytes (`SB_SECTOR_SIZE`) per sector in order, whatever the image's stored sector size
 (`SbDiscInfo.sector_size`): the data a 2048-byte-sector image holds at those sectors.
 Works on every disc handle, clones and callback discs included; the disc's read
 callbacks run during this call, and its log reports the read as it does other reads.

 A read is whole or nothing (specification 1, 1.3): if any sector of the range is at or
 past `SbDiscInfo.sectors`, the call returns `SB_STATUS_SECTOR_RANGE_INVALID` and
 writes nothing; with `buf` NULL or `cap < count x 2048`, `SB_STATUS_BUFFER_TOO_SMALL`,
 and writes nothing. `count` 0 reads nothing and returns `SB_STATUS_OK` for any `lsn`
 up to `SbDiscInfo.sectors`. Nothing is ever written past `count x 2048` bytes of
 `buf`; after `SB_STATUS_IO`, what those bytes hold is unspecified. A range holding a
 sector marked unreadable (`sb_disc_unreadable_add`) returns
 `SB_STATUS_SECTOR_UNREADABLE` without reading; so does one the read callback reports
 unreadable (`SB_READ_UNREADABLE`), whose sectors are then marked, and the bytes are
 then unspecified.

 The image is read many sectors at a time, not sector by sector: a range of an image of
 2048-byte stored sectors in one read, of other images in reads of 64 stored sectors.

 # Safety

 `disc` must be NULL or a live handle; `buf` NULL or valid for `cap` bytes of writes.
 */
SbStatus sb_disc_read_sectors(const struct SbDisc *disc,
                              uint64_t lsn,
                              uint32_t count,
                              uint8_t *buf,
                              size_t cap);

/*
 Whether track `number` of the area from `slot` produces audio: `SB_STATUS_OK`, or the
 per-track outcome (`SB_STATUS_TRACK_EMPTY`, `SB_STATUS_CHANNEL_COUNT_UNSUPPORTED`,
 `SB_STATUS_TRACK_EXCEEDS_CAPACITY`).

 # Safety

 `disc` must be NULL or a live handle.
 */
SbStatus sb_track_check(const struct SbDisc *disc, uint32_t slot, uint32_t number);

/*
 Opens the decoded audio of a track. Fails with the per-track outcome if the track has
 no audio. On failure `*out` is set to NULL.

 # Safety

 `disc` must be NULL or a live handle; `out` NULL or valid for a write.
 */
SbStatus sb_track_audio_open(const struct SbDisc *disc,
                             uint32_t slot,
                             uint32_t number,
                             struct SbTrackAudio **out);

/*
 Opens the decoded audio of track `number` of the area from `slot`, continuing `prev`
 (an earlier track's or range's handle from the same disc or a clone of it) without rescanning the area
 where the result is the same. Reading an area's tracks in increasing order this way
 reads each audio sector once. With `prev` NULL this is `sb_track_audio_open`.

 On success `prev` is consumed (freed) and `*out` receives the new handle. On failure
 `prev` is left untouched (still to be freed by the caller) and `*out` is set to NULL,
 with one exception: after `SB_STATUS_PANIC`, treat `prev` as consumed and neither use
 nor free it (an internal error after ownership was taken would otherwise risk a double
 free; the handle may leak). Check a track with `sb_track_check` first to keep `prev`
 across tracks without audio.

 Do not pass the address of the variable holding `prev` as `out`
 (`sb_track_audio_open_next(d, h, slot, n, &h)`): `*out` is set to NULL before anything
 else, so on failure the only pointer to `prev`, which the caller still owns, would be
 lost and `prev` would leak. Use a second variable. The same holds for every `_open_next`
 function.

 # Safety

 `disc` must be NULL or a live handle; `prev` NULL or a live handle, not used again
 after a successful call; `out` NULL or valid for a write.
 */
SbStatus sb_track_audio_open_next(const struct SbDisc *disc,
                                  struct SbTrackAudio *prev,
                                  uint32_t slot,
                                  uint32_t number,
                                  struct SbTrackAudio **out);

/*
 Track `number`'s track with pause (specification 4, 4.7.1 item 5): `[a, b)` with
 `a = 0` for track 1 and the track's own start otherwise, and `b` the larger of the
 track's own end and the start of the track with the next number (the play time for
 the last track). With tracks out of order or overlapping these ranges may overlap.
 Pass `*first` and `*end` to `sb_range_audio_open`. Both pointers are required.
 Fails with `SB_STATUS_NO_SUCH_AREA` or `SB_STATUS_NO_SUCH_TRACK`.

 # Safety

 `disc` must be NULL or a live handle; `first` and `end` NULL or valid for writes.
 */
SbStatus sb_track_range_with_pause(const struct SbDisc *disc,
                                   uint32_t slot,
                                   uint32_t number,
                                   uint32_t *first,
                                   uint32_t *end);

/*
 Whether the frame range `[first, end)` of the area from `slot` produces audio:
 `SB_STATUS_OK`, or `SB_STATUS_FRAME_RANGE_INVALID` unless `first <= end <= P` (`P`
 the area's play time, `SbAreaInfo.playtime_frames`; a caller error), or the outcomes
 of specification 4, 4.8 applied to the range as to a track (4.7.1 item 4):
 `SB_STATUS_CHANNEL_COUNT_UNSUPPORTED`, `SB_STATUS_TRACK_EMPTY` when `first == end`,
 `SB_STATUS_TRACK_EXCEEDS_CAPACITY`.

 # Safety

 `disc` must be NULL or a live handle.
 */
SbStatus sb_range_check(const struct SbDisc *disc, uint32_t slot, uint32_t first, uint32_t end);

/*
 Opens the decoded audio of the frame range `[first, end)` of the area from `slot`:
 the timeline positions `first` to `end - 1`, numbered, filled and counted exactly as a
 track's. `[0, P)`, with `P` the area's play time, is the whole area with its pauses.
 The handle is read, queried and freed with the `sb_track_audio_*` functions. Fails as
 `sb_range_check` does; on failure `*out` is set to NULL.

 # Safety

 `disc` must be NULL or a live handle; `out` NULL or valid for a write.
 */
SbStatus sb_range_audio_open(const struct SbDisc *disc,
                             uint32_t slot,
                             uint32_t first,
                             uint32_t end,
                             struct SbTrackAudio **out);

/*
 Opens the decoded audio of the frame range `[first, end)` of the area from `slot`,
 continuing `prev` (an earlier track's or range's handle from the same disc or a clone of it) as
 `sb_track_audio_open_next` does, with the same ownership rules. With `prev` NULL this
 is `sb_range_audio_open`.

 # Safety

 As `sb_track_audio_open_next`.
 */
SbStatus sb_range_audio_open_next(const struct SbDisc *disc,
                                  struct SbTrackAudio *prev,
                                  uint32_t slot,
                                  uint32_t first,
                                  uint32_t end,
                                  struct SbTrackAudio **out);

/*
 The channel count of a track's audio (1 to 6), or 0 for NULL or a handle in use.

 # Safety

 `audio` must be NULL or a live handle.
 */
uint32_t sb_track_audio_channels(const struct SbTrackAudio *audio);

/*
 Decodes the next frame of a track into `buf` (interleaved, channels x 4704 bytes).
 Returns `SB_STATUS_END` after the last frame. `disc` must be the live disc the track
 was opened from or a clone of it (`sb_disc_clone`). The disc's read callbacks, if any,
 run during this call.

 With `buf` NULL or `cap` below channels x 4704 (`sb_track_audio_channels`), the call
 returns `SB_STATUS_BUFFER_TOO_SMALL`, does not write `*info`, and reads nothing: the
 next call with room gets the same frame. This differs from `sb_raw_frames_read`, whose
 frames vary in size, which reports the size needed in `*info`.

 # Safety

 `audio` and `disc` must be NULL or live handles; `buf` NULL or valid for `cap` bytes of
 writes; `info` NULL or valid for a write.
 */
SbStatus sb_track_audio_read(const struct SbTrackAudio *audio,
                             const struct SbDisc *disc,
                             uint8_t *buf,
                             size_t cap,
                             struct SbFrameInfo *info);

/*
 Makes a track or range audio handle keep each position's stored content next to its
 decoding, for `sb_track_audio_read_with_stored`: from one read of the area's sectors,
 what `sb_raw_frames_read` gives for each position and what `sb_track_audio_read` gives,
 decoded where the handle decodes (`sb_track_audio_set_pool`) with the same frames held
 ahead. Call it before the first read (`SB_STATUS_INVALID_ARGUMENT` afterwards); handles
 continued from it (`sb_track_audio_open_next`, `sb_range_audio_open_next`) keep it.
 Each DST frame's bytes (at most `SB_MAX_FRAME_BYTES`) are then kept until the position
 is read.

 # Safety

 `audio` must be NULL or a live handle.
 */
SbStatus sb_track_audio_keep_stored(const struct SbTrackAudio *audio);

/*
 Reads the next position of a handle that keeps stored content
 (`sb_track_audio_keep_stored`): its decoded audio into `buf` and `*info`, exactly as
 `sb_track_audio_read` writes them, and its stored content into `raw_buf` and
 `*raw_info`, exactly as `sb_raw_frames_read` writes them for the same position (with
 `dst_equivalent` 1, as `sb_raw_frames_read_dst_equivalent` does: the position's DST
 equivalent). Returns `SB_STATUS_END` after the last position.

 `buf` needs channels x 4704 bytes, `raw_buf` the position's size (`SB_MAX_FRAME_BYTES`
 always suffices; a missing position has none, unless `dst_equivalent`). If `raw_buf`
 is too small, the call writes `*info` and `*raw_info` (with the size needed) but
 neither buffer, returns `SB_STATUS_BUFFER_TOO_SMALL`, and keeps the position for the
 next call (or for `sb_track_audio_read`, which then drops its stored content). A handle
 continued with a position held (`sb_track_audio_open_next`, `sb_range_audio_open_next`)
 drops it, as `sb_raw_frames_open_next` does: the reading stands after it, so a range
 that starts at or before it scans afresh and returns it again. The handle's other calls
 behave as for any track audio handle; `sb_track_audio_read` may be mixed with this one.

 # Safety

 `audio` and `disc` must be NULL or live handles; `buf` NULL or valid for `cap` bytes of
 writes; `raw_buf` NULL or valid for `raw_cap` bytes of writes, not overlapping `buf`;
 `info` and `raw_info` NULL or valid for a write.
 */
SbStatus sb_track_audio_read_with_stored(const struct SbTrackAudio *audio,
                                         const struct SbDisc *disc,
                                         uint8_t *buf,
                                         size_t cap,
                                         struct SbFrameInfo *info,
                                         uint8_t *raw_buf,
                                         size_t raw_cap,
                                         struct SbRawFrameInfo *raw_info,
                                         uint8_t dst_equivalent);

/*
 The missing and invalid DST frame counts of the frames returned so far.

 # Safety

 `audio` must be NULL or a live handle; `missing` and `invalid` NULL or valid for writes
 (both are required; nothing is written unless both are given).
 */
SbStatus sb_track_audio_counts(const struct SbTrackAudio *audio,
                               uint64_t *missing,
                               uint64_t *invalid);

/*
 The number of positions returned so far that were lost to unreadable sectors
 (`SB_FRAME_STATUS_LOST`, see `sb_disc_unreadable_add`); they are not in the missing
 count of `sb_track_audio_counts`.

 # Safety

 `audio` must be NULL or a live handle; `lost` NULL or valid for a write.
 */
SbStatus sb_track_audio_lost(const struct SbTrackAudio *audio, uint64_t *lost);

/*
 The number of malformed audio sectors processed so far by this handle's scan of its
 area. The scan starts at the area's first audio sector, not at the track; a handle from
 `sb_track_audio_open_next` keeps counting from where the earlier tracks left off.

 # Safety

 `audio` must be NULL or a live handle; `count` NULL or valid for a write.
 */
SbStatus sb_track_audio_malformed_sectors(const struct SbTrackAudio *audio, uint64_t *count);

/*
 `audio-sector-malformed` warning `index` of this handle's scan of its area so far, with
 its slot and LSN (specification 4, 4.4.5): per area, not per track, and each sector
 once (sectors of earlier tracks of a continued handle are not reported again). At
 most 4096 are kept per scan; `sb_track_audio_malformed_sectors` counts them all.
 Returns `SB_STATUS_INVALID_ARGUMENT` past the last one.

 # Safety

 `audio` must be NULL or a live handle; `out` NULL or valid for a write.
 */
SbStatus sb_track_audio_warning(const struct SbTrackAudio *audio,
                                uint32_t index,
                                struct SbWarning *out);

/*
 Frees a track audio handle. NULL is ignored, and so is a handle whose read is running
 (the call is then a no-op).

 # Safety

 `audio` must be NULL or a live handle, freed only once.
 */
void sb_track_audio_free(struct SbTrackAudio *audio);

/*
 Starts a pool of `threads` decoding threads for `sb_track_audio_set_pool`: 1 to
 `SB_MAX_POOL_THREADS`, or 0 for one per logical CPU (at most `SB_MAX_POOL_THREADS`,
 whatever `RAYON_NUM_THREADS` says). The pool belongs to the caller: no global pool is
 created or used. On failure `*out` is set to NULL: `SB_STATUS_INVALID_ARGUMENT` for
 more than `SB_MAX_POOL_THREADS` threads, `SB_STATUS_THREADS_UNAVAILABLE` when the
 operating system cannot start them (those already started then exit).

 A pool may be used by several threads at once and shared by the track audio handles of
 any number of discs. It is reference-counted: each handle given it holds a reference,
 so `sb_pool_free` may come before or after `sb_track_audio_free`. Its threads exit,
 without being waited for, once the pool and every handle given it are freed (or given
 another pool), after finishing the frames already sent to them.

 The calling thread is not one of the pool's: `sb_track_audio_read` reads the disc and
 returns each frame there, and the caller then does its own work with it. When that work
 is substantial (writing the frames out, converting them) and the pool has a thread per
 logical CPU, there is one runnable thread more than CPUs. A pool of one thread fewer
 than the logical CPUs then leaves a CPU to the caller. Measured on 16 vCPUs (#146),
 decoding a 50-minute 2-channel DST area with `sb_track_audio_read` and writing each
 frame to files on the calling thread took 7.7 % longer than `bench decode` (whose
 writing runs on a pool thread) with 16 threads, and 4.6 % longer with 15. For a caller
 that does little with each frame, one per logical CPU (0) was as fast or slightly
 faster. The best count depends on the machine and the caller's work: measure it with
 the `decode_pool` benchmark.

 # Safety

 `out` must be NULL or valid for a write.
 */
SbStatus sb_pool_new(uint32_t threads, struct SbPool **out);

/*
 The number of threads of a pool, or 0 for NULL.

 # Safety

 `pool` must be NULL or a live handle.
 */
uint32_t sb_pool_threads(const struct SbPool *pool);

/*
 Frees a pool. NULL is ignored. Track audio handles given it keep its threads running
 until they are freed or given another pool; the call does not wait for the threads.

 # Safety

 `pool` must be NULL or a live handle, freed only once, and not in use by another call.
 */
void sb_pool_free(struct SbPool *pool);

/*
 Makes a track or range audio handle decode its DST frames on `pool` from the next
 `sb_track_audio_read` on or, with `pool` NULL, where handles decode by default: on the
 calling thread (in a library built with the `parallel` feature, on rayon's global
 pool). Handles continued from it by `sb_track_audio_open_next` and
 `sb_range_audio_open_next` keep the choice. The handle holds a reference to the pool
 (see `sb_pool_new`).

 The reading stays on the calling thread: `sb_track_audio_read` reads the disc (and
 runs its read callbacks) and returns the frames there, in order, while the pool's
 threads decode DST frames ahead of it. The disc's log callback is then also invoked
 from the pool's threads (see `sb_disc_set_log`). The frames returned, their statuses
 and the counts are exactly those of decoding on the calling thread, whatever the pool
 and whenever it is set or changed (frames already sent to an earlier pool finish
 there). A pool of one thread decodes on the calling thread too.

 Memory stays bounded whatever the image: a handle holds at most `16 x threads` frame
 positions ahead of the caller, and never more than 512, each at most one stored frame
 (`SB_MAX_FRAME_BYTES`) and one decoded frame (channels x 4704 bytes): about 48 MB at
 most, about 6.8 MB for 2 channels and 20 MB for 6 with typical DST frames, plus its read
 buffer: 64 KiB, or up to 1 MiB, kept for the handle's life, once it has made a read sized
 to its range (after a provisional start or a resume from a seek index). Each of the pool's threads also keeps decoder tables of up to
 about 3.4 MB.

 Returns `SB_STATUS_INVALID_ARGUMENT` when the handle is in use by a callback.

 # Safety

 `audio` and `pool` must be NULL or live handles.
 */
SbStatus sb_track_audio_set_pool(const struct SbTrackAudio *audio,
                                 const struct SbPool *pool);

/*
 Opens the frames of the frame range `[first, end)` of the area from `slot` without
 decoding them (for example to copy DST frames unchanged into a DSDIFF file): for each
 position from `first` to `end - 1`, its number, its kind and its bytes as stored. The
 positions, missing frames and malformed sectors are exactly those of
 `sb_range_audio_open` on the same range; decoding a DST frame's bytes with
 `sb_dst_decode` gives that position's decoded audio. A track's frames are the range
 `[start_frame, start_frame + duration_frames)` of its `SbTrackInfo`; `[0, P)`, with
 `P` the area's play time, is the whole area. Fails as `sb_range_check` does; on
 failure `*out` is set to NULL.

 # Safety

 `disc` must be NULL or a live handle; `out` NULL or valid for a write.
 */
SbStatus sb_raw_frames_open(const struct SbDisc *disc,
                            uint32_t slot,
                            uint32_t first,
                            uint32_t end,
                            struct SbRawFrames **out);

/*
 Opens the frames of the frame range `[first, end)` of the area from `slot` without
 decoding them, continuing `prev` (an earlier range's raw frames handle from the same
 disc) without rescanning the area where the result is the same: reading an area's
 ranges in increasing order this way reads each audio sector once. The ownership rules
 are those of `sb_track_audio_open_next`: on success `prev` is consumed, on failure it
 is left untouched (except after `SB_STATUS_PANIC`). With `prev` NULL this is
 `sb_raw_frames_open`.

 # Safety

 `disc` must be NULL or a live handle; `prev` NULL or a live handle, not used again
 after a successful call; `out` NULL or valid for a write.
 */
SbStatus sb_raw_frames_open_next(const struct SbDisc *disc,
                                 struct SbRawFrames *prev,
                                 uint32_t slot,
                                 uint32_t first,
                                 uint32_t end,
                                 struct SbRawFrames **out);

/*
 Opens the **stored frame list** of the area from `slot` (specification 4, 4.6.1 item
 2): every accepted frame of the area in frame number order, including frames numbered
 at or past the play time, read with `sb_raw_frames_read` (each as stored, never
 `SB_FRAME_KIND_MISSING`: positions not listed are missing). With unreadable sectors
 (`sb_disc_unreadable_add`), each lost position below the play time is listed too, in
 frame number order, as `SB_FRAME_KIND_LOST` with no bytes; `sb_raw_frames_lost`
 counts them. Every audio sector is
 processed. `sb_raw_frames_missing` gives 0 and `sb_raw_frames_read_dst_equivalent`
 refuses: DST equivalents are written only for tracks and ranges (4.6.1 item 4). Fails
 with `SB_STATUS_NO_SUCH_AREA` or `SB_STATUS_CHANNEL_COUNT_UNSUPPORTED` (4.6.1 item 1);
 on failure `*out` is set to NULL. The handle may be passed as `prev` to
 `sb_raw_frames_open_next`, which then opens its range afresh.

 # Safety

 `disc` must be NULL or a live handle; `out` NULL or valid for a write.
 */
SbStatus sb_stored_frame_list_open(const struct SbDisc *disc,
                                   uint32_t slot,
                                   struct SbRawFrames **out);

/*
 The channel count of a raw frames handle's area (1 to 6), or 0 for NULL or a handle
 in use.

 # Safety

 `raw` must be NULL or a live handle.
 */
uint32_t sb_raw_frames_channels(const struct SbRawFrames *raw);

/*
 Copies the next position's frame, as stored, into `buf` and describes it in `*info`:
 its number, its `SbFrameKind` and its size (`channels x 4704` for a plain frame, the
 DST frame's length for a DST frame, 0 for a missing or lost position, never more than
 `SB_MAX_FRAME_BYTES`). Returns `SB_STATUS_END` after the last position. `disc` must be
 the live disc the handle was opened from or a clone of it; its read callbacks, if any,
 run during this call. Invalid DST frames are not reported: validity is known only by decoding
 (`sb_dst_decode`).

 The kind is fixed by the DST flag of the sector the frame starts in (specification 4,
 4.3.1). A frame of a DST area stored as an uncoded DST frame (the byte 0x00, a plain DST
 frame header, then `channels x 4704` bytes; specification 5, 5.2.1) is
 `SB_FRAME_KIND_DST`, returned with its 0x00 prefix as stored; `SB_FRAME_KIND_DSD` is a
 frame of a plain sector, without a prefix.

 On any failure other than `SB_STATUS_BUFFER_TOO_SMALL` (an I/O error, a handle in use,
 a handle of a disc that is not this one or a clone of it) and on `SB_STATUS_END`,
 `*info` is not written.

 If `buf` is NULL or `cap` is below the frame's size, nothing is copied, `*info` (if not
 NULL) still receives the number, kind and needed size, and the call returns
 `SB_STATUS_BUFFER_TOO_SMALL`: the same frame is returned by the next call. A buffer of
 `SB_MAX_FRAME_BYTES` bytes always suffices; a missing position needs none.

 # Safety

 `raw` and `disc` must be NULL or live handles; `buf` NULL or valid for `cap` bytes of
 writes; `info` NULL or valid for a write.
 */
SbStatus sb_raw_frames_read(const struct SbRawFrames *raw,
                            const struct SbDisc *disc,
                            uint8_t *buf,
                            size_t cap,
                            struct SbRawFrameInfo *info);

/*
 As `sb_raw_frames_read`, but copies the position's **DST equivalent** (specification 4,
 4.6.1 item 3): a DST frame that decodes to exactly the position's audio. For a DST
 frame its stored bytes; for a plain frame the byte 0x00 followed by its
 `channels x 4704` bytes; for a missing position 0x00 followed by `channels x 4704`
 bytes of 0x69. `*info` gives the stored kind and the equivalent's size (at most
 `SB_MAX_FRAME_BYTES`, so a buffer of that size always suffices; every position needs
 one). An uncoded DST frame (`SB_FRAME_KIND_DST` with its 0x00 prefix) is already its
 own equivalent and is passed through unchanged, like every DST frame. Positions may be
 read with either function in any mix. `*info` is written as for `sb_raw_frames_read`;
 a stored frame list handle gets `SB_STATUS_INVALID_ARGUMENT`.

 # Safety

 As `sb_raw_frames_read`.
 */
SbStatus sb_raw_frames_read_dst_equivalent(const struct SbRawFrames *raw,
                                           const struct SbDisc *disc,
                                           uint8_t *buf,
                                           size_t cap,
                                           struct SbRawFrameInfo *info);

/*
 The number of missing positions returned so far by `sb_raw_frames_read` (those
 decoded reads fill with 0x69).

 # Safety

 `raw` must be NULL or a live handle; `missing` NULL or valid for a write.
 */
SbStatus sb_raw_frames_missing(const struct SbRawFrames *raw, uint64_t *missing);

/*
 The number of lost positions returned so far by `sb_raw_frames_read`
 (`SB_FRAME_KIND_LOST`, see `sb_disc_unreadable_add`); they are not in the count of
 `sb_raw_frames_missing`. For a stored frame list, its lost entries.

 # Safety

 `raw` must be NULL or a live handle; `lost` NULL or valid for a write.
 */
SbStatus sb_raw_frames_lost(const struct SbRawFrames *raw, uint64_t *lost);

/*
 The number of malformed audio sectors processed so far by this handle's scan of its
 area, as `sb_track_audio_malformed_sectors`. The scan stops at the first frame at or
 after the position asked for, so it may count sectors of that next frame before the
 frame is returned (no further: a raw frames handle does not read ahead in groups).

 # Safety

 `raw` must be NULL or a live handle; `count` NULL or valid for a write.
 */
SbStatus sb_raw_frames_malformed_sectors(const struct SbRawFrames *raw, uint64_t *count);

/*
 `audio-sector-malformed` warning `index` of this handle's scan of its area so far, as
 `sb_track_audio_warning`. Returns `SB_STATUS_INVALID_ARGUMENT` past the last one.

 # Safety

 `raw` must be NULL or a live handle; `out` NULL or valid for a write.
 */
SbStatus sb_raw_frames_warning(const struct SbRawFrames *raw,
                               uint32_t index,
                               struct SbWarning *out);

/*
 Frees a raw frames handle. NULL is ignored, and so is a handle whose read is running
 (the call is then a no-op).

 # Safety

 `raw` must be NULL or a live handle, freed only once.
 */
void sb_raw_frames_free(struct SbRawFrames *raw);

/*
 Decodes one DST frame of `channels` channels (1 to 6) into the first `channels x 4704`
 bytes of `out`. On `SB_STATUS_INVALID_DST_FRAME`, `*rule` (if not NULL) receives the
 rule of specification 5, 5.6 and the output bytes are unspecified. A frame is at most
 `SB_MAX_FRAME_BYTES` long (specification 4, 4.4.3 and 7, 7.6): a longer `len` returns
 `SB_STATUS_INVALID_ARGUMENT` without reading `frame`. With `out` NULL or `out_len` below
 `channels x 4704`, the call returns `SB_STATUS_BUFFER_TOO_SMALL` and writes nothing.

 # Safety

 `frame` must be NULL (only with `len` 0) or valid for `len` bytes of reads; `out` NULL or
 valid for `out_len` bytes of writes and not overlapping `frame`; `rule` NULL or valid for
 a write.
 */
SbStatus sb_dst_decode(const uint8_t *frame,
                       size_t len,
                       uint32_t channels,
                       uint8_t *out,
                       size_t out_len,
                       uint32_t *rule);

/*
 Makes a converter of DSD64 (2 822 400 Hz, 1-bit) audio of `channels` channels (1 to
 6) to 24-bit PCM at `rate_hz` (88 200, 176 400 or 352 800), with low-pass `cutoff`
 (`SB_PCM_CUTOFF_*`; `SB_PCM_CUTOFF_WIDE` not at 88 200 Hz) and a gain of `gain_db`
 decibels (-120 to +24; 0 for none). On failure `*out` is set to NULL and the call
 returns `SB_STATUS_INVALID_ARGUMENT`.

 The input is Super Audio CD frames as `sb_track_audio_read` returns them: 4704 bytes,
 that is 37 632 one-bit samples, per channel per frame (1/75 s), channels interleaved
 byte by byte, the earliest sample of each byte in its most significant bit. The output
 is `sb_pcm_samples_per_frame` samples per channel per frame (1176, 2352 or 4704),
 interleaved, linear-phase, aligned to the DSD timeline (no delay), rounded half to even
 and not dithered. A constant input of all 1 bits is full scale (it clips); Super Audio
 CD content stays well below.

 Deprecated since scarletbook-ffi 1.1.0 (#398), like the other `sb_pcm_*` functions:
 DSD-to-PCM conversion moves to the consumer side, and `scarletbook-pcm`, which these
 functions wrap, is decommissioned: frozen at 0.7.0 on crates.io, with no further
 releases. The functions keep working, unchanged; the header marks them
 `SB_DEPRECATED`, so C and C++ callers see a warning. Removing them later would bump
 `SB_ABI_VERSION`.

 # Safety

 `out` must be NULL or valid for a write.
 */
SB_DEPRECATED("the sb_pcm_* functions are deprecated: scarletbook-pcm is decommissioned, frozen at 0.7.0 with no further releases; convert DSD to PCM on the consumer side (scarletbook-rs#398)")
SbStatus sb_pcm_converter_new(uint32_t rate_hz,
                              uint32_t cutoff,
                              uint32_t channels,
                              double gain_db,
                              struct SbPcmConverter **out);

/*
 Frees a converter. NULL is ignored.

 Deprecated since scarletbook-ffi 1.1.0 (#398); see `sb_pcm_converter_new`.

 # Safety

 `conv` must be NULL or a live handle, freed only once.
 */
SB_DEPRECATED("the sb_pcm_* functions are deprecated: scarletbook-pcm is decommissioned, frozen at 0.7.0 with no further releases; convert DSD to PCM on the consumer side (scarletbook-rs#398)")
void sb_pcm_converter_free(struct SbPcmConverter *conv);

/*
 The output samples per channel of one frame (`*out`): 1176 at 88 200 Hz, 2352 at
 176 400 Hz, 4704 at 352 800 Hz. A frame is 37 632 DSD samples per channel.

 Deprecated since scarletbook-ffi 1.1.0 (#398); see `sb_pcm_converter_new`.

 # Safety

 `conv` must be NULL or a live handle; `out` NULL or valid for a write.
 */
SB_DEPRECATED("the sb_pcm_* functions are deprecated: scarletbook-pcm is decommissioned, frozen at 0.7.0 with no further releases; convert DSD to PCM on the consumer side (scarletbook-rs#398)")
SbStatus sb_pcm_samples_per_frame(const struct SbPcmConverter *conv,
                                  uint32_t *out);

/*
 Converts a run of consecutive frames of one area, `frames_len` bytes at `frames` (a
 whole number of frames of `channels x 4704` bytes; 0 converts nothing), into `out` in
 format `fmt` (`SB_PCM_S32` or `SB_PCM_S24LE`): `frames_len / (channels x 4704) x
 sb_pcm_samples_per_frame x channels` samples, interleaved, of 4 or 3 bytes each
 (`out` need not be aligned). `before` and `after` are the frames just before and
 just after the run, each exactly `channels x 4704` bytes, or NULL where the run starts
 or ends the area (the audio beyond is then the idle pattern 0x69, so NULL gives the
 output of a neighbour frame of 0x69 bytes). `clipped`, if not NULL,
 receives 6 counts: the samples of each channel clamped to the 24-bit range (0 beyond
 the converter's channels). A clipped sample means the gain is too high.

 The output depends only on the input bits, not on the platform or on how an area is
 split into calls: converting frame f with frames f - 1 and f + 1 as `before` and
 `after` gives exactly the bytes of frame f in a conversion of the whole area in one
 call, so frames can be converted in any order and on any number of threads (one
 converter each). Only the few hundred bytes per channel of `before` and `after` nearest
 the run are read.

 With `out` NULL or `out_len` below the output's size, the call returns
 `SB_STATUS_BUFFER_TOO_SMALL` and writes nothing; bytes of `out` past the output's size
 are never written. `SB_STATUS_INVALID_ARGUMENT`: an unknown `fmt`, a `frames_len` that
 is not a whole number of frames, `frames` NULL with a non-zero `frames_len`, or the
 handle in use.

 Deprecated since scarletbook-ffi 1.1.0 (#398); see `sb_pcm_converter_new`.

 # Safety

 `conv` must be NULL or a live handle; `before` and `after` NULL or valid for
 `channels x 4704` bytes of reads; `frames` NULL or valid for `frames_len` bytes of
 reads; `out` NULL or valid for `out_len` bytes of writes and not overlapping the
 inputs; `clipped` NULL or valid for 6 `uint64_t` writes.
 */
SB_DEPRECATED("the sb_pcm_* functions are deprecated: scarletbook-pcm is decommissioned, frozen at 0.7.0 with no further releases; convert DSD to PCM on the consumer side (scarletbook-rs#398)")
SbStatus sb_pcm_convert_run(struct SbPcmConverter *conv,
                            const uint8_t *before,
                            const uint8_t *frames,
                            size_t frames_len,
                            const uint8_t *after,
                            uint32_t fmt,
                            void *out,
                            size_t out_len,
                            uint64_t *clipped);

/*
 Makes an empty seek index of the area from `slot` of `disc`, with a checkpoint every
 `interval` sectors (1 to `SB_SEEK_MAX_INTERVAL`; `SB_SEEK_DEFAULT_INTERVAL` is 64) and
 at most `inline_budget` bytes of stored frames under assembly
 (`SB_SEEK_DEFAULT_INLINE_BUDGET`; 0 stores none, which is always correct and only
 slower on hostile images).

 An index is the reading state of the area: ranges opened with it
 (`sb_range_audio_open_indexed`, `sb_raw_frames_open_indexed`) start at its last
 checkpoint before their first frame, with exactly the frames, counts and warnings of a
 scan from the area's first sector. It fills as handles opened with it read
 (`sb_track_audio_absorb`, `sb_raw_frames_absorb`), or at once with
 `sb_seek_index_extend`. It holds about 24 bytes per `interval` audio sectors, plus at
 most `inline_budget` bytes and 16 KiB (`sb_seek_index_memory`). On failure `*out` is
 set to NULL: `SB_STATUS_NO_SUCH_AREA`, or `SB_STATUS_INVALID_ARGUMENT` for a bad slot
 or interval.

 # Safety

 `disc` must be NULL or a live handle; `out` NULL or valid for a write.
 */
SbStatus sb_seek_index_new(const struct SbDisc *disc,
                           uint32_t slot,
                           uint32_t interval,
                           uint64_t inline_budget,
                           struct SbSeekIndex **out);

/*
 Reads the index's area on from its frontier, about `max_sectors` sectors (at least to
 the next checkpoint), recording checkpoints; `*complete` (if not NULL) receives 1 if
 the index now covers the whole area, else 0. Calling it until complete builds the index in one
 pass over the area, for example on a second disc handle of the same image on another
 thread. The disc's read and log callbacks run during this call. Fails with
 `SB_STATUS_INVALID_ARGUMENT` for an index of another area or image size, one built from
 another image in this process (see `SbSeekIndex`), or one that does not match the
 image's sectors; `SB_STATUS_IO` if a read fails (the checkpoints recorded before stay).

 # Safety

 `disc` and `index` must be NULL or live handles; `complete` NULL or valid for a write.
 */
SbStatus sb_seek_index_extend(const struct SbDisc *disc,
                              struct SbSeekIndex *index,
                              uint64_t max_sectors,
                              uint8_t *complete);

/*
 Reads the index's area past its unreadable sectors (`sb_disc_unreadable_add`), about
 `max_sectors` sectors (at least to the next point it can record), recording the state
 of a read that meets them, so that ranges opened past them start near their first
 frame instead of scanning the area from its first sector (#443). `*complete` (if not
 NULL) receives 1 once that state reaches the area's end for the sectors marked now (or
 nothing is marked, or past the 4096 runs of marks it keeps), else 0. Unlike
 `sb_seek_index_extend` it does not stop at a marked sector. Call it until complete, for
 example on a second disc handle of the same image on another thread, then merge
 (`sb_seek_index_merge`). The disc's read and log callbacks run during this call. Fails
 as `sb_seek_index_extend`.

 # Safety

 `disc` and `index` must be NULL or live handles; `complete` NULL or valid for a write.
 */
SbStatus sb_seek_index_extend_past_marks(const struct SbDisc *disc,
                                         struct SbSeekIndex *index,
                                         uint64_t max_sectors,
                                         uint8_t *complete);

/*
 The LSN up to which the index holds the area's reading state (`*lsn`, required), and
 whether it covers the whole area (`*complete`, optional: 1 or 0).

 # Safety

 `index` must be NULL or a live handle; `lsn` and `complete` NULL or valid for writes.
 */
SbStatus sb_seek_index_frontier(const struct SbSeekIndex *index, uint64_t *lsn, uint8_t *complete);

/*
 The bytes the index holds in memory.

 # Safety

 `index` must be NULL or a live handle; `bytes` NULL or valid for a write.
 */
SbStatus sb_seek_index_memory(const struct SbSeekIndex *index, uint64_t *bytes);

/*
 Takes into `into` the checkpoints of `from`, an index of the same area, image size and
 interval (for example one built on another thread); `into` then reaches the farther of
 the two frontiers. Fails with `SB_STATUS_INVALID_ARGUMENT`, both indexes unchanged,
 for indexes of different areas, sizes or intervals, built from two images in this
 process (see `SbSeekIndex`), or that disagree. Merging an index into itself does
 nothing.

 # Safety

 `into` and `from` must be NULL or live handles.
 */
SbStatus sb_seek_index_merge(struct SbSeekIndex *into, const struct SbSeekIndex *from);

/*
 Saves the index as bytes, to load it with `sb_seek_index_load` the next time the image
 is opened. `*len` (required) receives the size; with `buf` NULL or `cap` below it, the
 call returns `SB_STATUS_BUFFER_TOO_SMALL` and writes nothing else (a size query).

 # Safety

 `index` must be NULL or a live handle; `buf` NULL or valid for `cap` bytes of writes;
 `len` NULL or valid for a write.
 */
SbStatus sb_seek_index_save(const struct SbSeekIndex *index, uint8_t *buf, size_t cap, size_t *len);

/*
 A copy of `index` without the reading state it holds of scans that met unreadable
 sectors (`sb_disc_unreadable_add`, #441), as a new handle in `*out`: what an index of
 the same reads without marks holds. Saved (`sb_seek_index_save`), it is in the form
 that library versions without that state load; they refuse an index that holds it
 (`SB_STATUS_INVALID_ARGUMENT`). Reads from the copy return the same as from `index`,
 except that a range opened past a marked sector scans the area from its first sector
 until a read records that state again. `index` is unchanged. The copy is without the
 verdicts on provisional readings `index` holds, as for `sb_disc_seek_index_set`.

 # Safety

 `index` must be NULL or a live handle; `out` NULL or valid for a write.
 */
SbStatus sb_seek_index_without_damage(const struct SbSeekIndex *index, struct SbSeekIndex **out);

/*
 Loads a seek index of the area from `slot` of `disc` from `len` bytes saved by
 `sb_seek_index_save`. The bytes may be anything: every bound and invariant is checked
 before use, and the memory taken is proportional to `len`. On failure `*out` is set to
 NULL: `SB_STATUS_INVALID_ARGUMENT` for bytes that are not a valid index of this area
 and image size, `SB_STATUS_NO_SUCH_AREA`. An index that passes is still checked
 against the image's sectors as it is used: on a mismatch a handle discards it (a
 warning in the log) and scans from the area's first sector, with the right result.

 `inline_budget` bounds the bytes of stored frames under assembly the loaded index holds
 (`SB_SEEK_DEFAULT_INLINE_BUDGET` is 1 MiB, as for `sb_seek_index_new`): its budget is the
 smaller of the saved one and this, and stored frames beyond it are dropped (their
 checkpoints replayed instead, with the same results).

 The checks make loading safe, not exact: bytes forged to pass them can make reads
 return other frames than the image holds. If exact output matters, rebuild an index
 read from untrusted storage (`sb_seek_index_new` and `sb_seek_index_extend`) instead.

 # Safety

 `disc` must be NULL or a live handle; `buf` NULL or valid for `len` bytes of reads;
 `out` NULL or valid for a write.
 */
SbStatus sb_seek_index_load(const struct SbDisc *disc,
                            uint32_t slot,
                            const uint8_t *buf,
                            size_t len,
                            uint64_t inline_budget,
                            struct SbSeekIndex **out);

/*
 Frees a seek index. NULL is ignored. Handles opened with it hold no reference to it.
 A call from one of a disc's callbacks while the index is in use by the call that
 invoked the callback does nothing.

 # Safety

 `index` must be NULL or a live handle, freed only once.
 */
void sb_seek_index_free(struct SbSeekIndex *index);

/*
 Keeps a seek index of the area from `slot` in `disc`, empty to begin with (see
 `sb_seek_index_new` for `interval` and `inline_budget`), replacing one kept before:
 from then on every track audio and raw frames handle of that area opened through the
 disc or any of its clones (`sb_disc_clone`, `sb_disc_clone_callbacks`) starts from it,
 and reads through them (`sb_track_audio_read`, `sb_raw_frames_read`) and continuations
 (`_open_next`) build it. The disc and its clones keep one index, used and grown from any thread; a
 handle's frames, statuses, counts and warnings are those without an index. Fails with
 `SB_STATUS_NO_SUCH_AREA` or `SB_STATUS_INVALID_ARGUMENT`.

 # Safety

 `disc` must be NULL or a live handle.
 */
SbStatus sb_disc_seek_index_enable(const struct SbDisc *disc,
                                   uint32_t slot,
                                   uint32_t interval,
                                   uint64_t inline_budget);

/*
 Keeps a copy of `index` (for example one loaded with `sb_seek_index_load`) as the seek
 index of its area in `disc` and its clones, as `sb_disc_seek_index_enable` does an
 empty one. The copy is without the verdicts on provisional readings that `index` holds:
 they stay on `index`, so drain them with `sb_seek_index_event_next`, as
 `sb_disc_seek_event_next` does not return them. Fails with
 `SB_STATUS_INVALID_ARGUMENT` for an index of another area or image size, or
 `SB_STATUS_NO_SUCH_AREA`.

 # Safety

 `disc` and `index` must be NULL or live handles.
 */
SbStatus sb_disc_seek_index_set(const struct SbDisc *disc,
                                uint32_t slot,
                                const struct SbSeekIndex *index);

/*
 A copy of the seek index `disc` (and its clones) keeps for the area from `slot`, as a
 new handle in `*out`, for example to save it (`sb_seek_index_save`). Returns
 `SB_STATUS_ABSENT`, with `*out` NULL, when none is kept.

 # Safety

 `disc` must be NULL or a live handle; `out` NULL or valid for a write.
 */
SbStatus sb_disc_seek_index_get(const struct SbDisc *disc, uint32_t slot, struct SbSeekIndex **out);

/*
 Stops keeping a seek index of the area from `slot` in `disc` and its clones.

 # Safety

 `disc` must be NULL or a live handle.
 */
SbStatus sb_disc_seek_index_disable(const struct SbDisc *disc, uint32_t slot);

/*
 Reads the area from `slot` on from the frontier of the seek index `disc` keeps, about
 `max_sectors` sectors, building it (see `sb_seek_index_extend`); `*complete` (if not
 NULL) receives 1 if it now covers the whole area, else 0. Call it on a clone in a thread of its
 own to build the index while other clones read. Fails with
 `SB_STATUS_INVALID_ARGUMENT` when no index is kept or it does not match the image,
 `SB_STATUS_IO` if a read fails.

 # Safety

 `disc` must be NULL or a live handle; `complete` NULL or valid for a write.
 */
SbStatus sb_disc_seek_index_extend(const struct SbDisc *disc,
                                   uint32_t slot,
                                   uint64_t max_sectors,
                                   uint8_t *complete);

/*
 Reads the area from `slot` past its unreadable sectors, about `max_sectors` sectors,
 recording the state of a read that meets them in the seek index `disc` keeps (see
 `sb_seek_index_extend_past_marks`); `*complete` (if not NULL) receives 1 once it
 reaches the area's end for the sectors marked now, else 0. Call it on a clone in a
 thread of its own once sectors are marked: the first range opened past a new mark then
 starts near it. Fails with `SB_STATUS_INVALID_ARGUMENT` when no index is kept or it
 does not match the image, `SB_STATUS_IO` if a read fails.

 # Safety

 `disc` must be NULL or a live handle; `complete` NULL or valid for a write.
 */
SbStatus sb_disc_seek_index_extend_past_marks(const struct SbDisc *disc,
                                              uint32_t slot,
                                              uint64_t max_sectors,
                                              uint8_t *complete);

/*
 As `sb_range_audio_open`, starting from `index` (a seek index of the area, or NULL for
 none): at its last checkpoint before frame `first`, with exactly the frames, counts and
 warnings of `sb_range_audio_open`. The handle copies what it needs and holds no
 reference to `index`; it records the checkpoints it crosses past the index's frontier,
 which `sb_track_audio_absorb` hands to an index. Fails as `sb_range_audio_open`, or
 with `SB_STATUS_INVALID_ARGUMENT` for an index of another area or image size.

 # Safety

 `disc` must be NULL or a live handle; `index` NULL or a live handle; `out` NULL or
 valid for a write.
 */
SbStatus sb_range_audio_open_indexed(const struct SbDisc *disc,
                                     uint32_t slot,
                                     uint32_t first,
                                     uint32_t end,
                                     const struct SbSeekIndex *index,
                                     struct SbTrackAudio **out);

/*
 As `sb_range_audio_open_next`, with `index` (NULL for none): `prev`'s recorded
 checkpoints are first taken into `index`, then `prev` is continued where that gives the
 same result, or the range starts from the index. Ownership of `prev` is as for
 `sb_track_audio_open_next`; every check, the index's included, comes before `prev` is
 taken.

 # Safety

 As `sb_range_audio_open_next`; `index` NULL or a live handle.
 */
SbStatus sb_range_audio_open_next_indexed(const struct SbDisc *disc,
                                          struct SbTrackAudio *prev,
                                          uint32_t slot,
                                          uint32_t first,
                                          uint32_t end,
                                          struct SbSeekIndex *index,
                                          struct SbTrackAudio **out);

/*
 As `sb_raw_frames_open`, starting from `index` (NULL for none), as
 `sb_range_audio_open_indexed` does for decoded audio.

 # Safety

 As `sb_range_audio_open_indexed`.
 */
SbStatus sb_raw_frames_open_indexed(const struct SbDisc *disc,
                                    uint32_t slot,
                                    uint32_t first,
                                    uint32_t end,
                                    const struct SbSeekIndex *index,
                                    struct SbRawFrames **out);

/*
 As `sb_raw_frames_open_next`, with `index` (NULL for none), as
 `sb_range_audio_open_next_indexed` does for decoded audio.

 # Safety

 As `sb_raw_frames_open_next`; `index` NULL or a live handle.
 */
SbStatus sb_raw_frames_open_next_indexed(const struct SbDisc *disc,
                                         struct SbRawFrames *prev,
                                         uint32_t slot,
                                         uint32_t first,
                                         uint32_t end,
                                         struct SbSeekIndex *index,
                                         struct SbRawFrames **out);

/*
 Takes into `index` the checkpoints a track audio handle recorded past the index's
 frontier (one opened with an index; others recorded none), and a provisional handle's
 reading, to check (see `sb_seek_index_verify`). Call it whenever convenient, for
 example before freeing the handle; the handle then drops what it recorded. Fails with
 `SB_STATUS_INVALID_ARGUMENT`, `index` unchanged, if the handle read another image than
 the one the index was built from in this process (see `SbSeekIndex`; the handle then
 stops recording), or its checkpoints are of another area, image size or interval, or
 do not join the index, or it holds a provisional reading and is of another area or
 image size, or was opened with an index of another interval (#476), or it holds damage
 checkpoints of another area, image size or interval (#496; in these cases the handle is
 left as it was, for its own index). A handle with nothing to take (no checkpoints, no
 damage checkpoints and no provisional reading) returns `SB_STATUS_OK` whatever its
 area or interval, `index` unchanged.

 # Safety

 `audio` and `index` must be NULL or live handles.
 */
SbStatus sb_track_audio_absorb(const struct SbTrackAudio *audio, struct SbSeekIndex *index);

/*
 As `sb_track_audio_absorb`, for a raw frames handle (a stored frame list's records
 none).

 # Safety

 `raw` and `index` must be NULL or live handles.
 */
SbStatus sb_raw_frames_absorb(const struct SbRawFrames *raw, struct SbSeekIndex *index);

/*
 Sets how `disc` starts ranges of the area from `slot` that its seek index (if any)
 cannot reach cheaply: `SB_SEEK_POLICY_EXACT` (the default) or
 `SB_SEEK_POLICY_SPECULATIVE`, which lets a handle begin a range far into the area after a
 short search of the frame timecodes instead of reading the area up to it
 (**provisional reading**, specification 4, 4.2 item 8, sacd-spec `82eac6c`).

 Opting in is accepting provisional positions: they equal a straight read whenever no
 frame numbered at or after the range was accepted before the provisional start and the
 frame under assembly there is none or numbered below the range (always on a well-formed
 disc), but no reader can know that without reading the sectors before the range, and
 on hostile images they can differ. Query a handle with `sb_track_audio_speculation`
 after its first read; with a seek index kept (`sb_disc_seek_index_enable`), provisional
 readings are checked as the index is built (`sb_disc_seek_verify`) and their verdicts
 returned by `sb_disc_seek_event_next`.

 `SB_SEEK_POLICY_SPECULATIVE_EXACT_WHEN_SUSPECT` is `SB_SEEK_POLICY_SPECULATIVE`, except
 that areas and ranges whose provisional reading would be suspect (`sb_track_audio_suspect`)
 are read exactly.

 A provisional start is used when the exact start lies more than `min_gap_sectors`
 (`SB_SEEK_DEFAULT_MIN_GAP`) before the range's estimated position; 0 allows one whenever
 the exact start lies before it at all. `min_gap_sectors` is ignored with
 `SB_SEEK_POLICY_EXACT`. The policy is the
 handle's own: clones (`sb_disc_clone`) start with a copy. Fails with
 `SB_STATUS_NO_SUCH_AREA`, or `SB_STATUS_INVALID_ARGUMENT` for another `policy`.

 # Safety

 `disc` must be NULL or a live handle.
 */
SbStatus sb_disc_seek_policy_set(const struct SbDisc *disc,
                                 uint32_t slot,
                                 uint32_t policy,
                                 uint64_t min_gap_sectors);

/*
 Writes to `*out` whether `audio`'s positions are provisional (see
 `sb_disc_seek_policy_set`): `SB_SPECULATION_EXACT`, or the state of its provisional
 reading. A handle chooses its start on its first read: query it after that.

 # Safety

 `audio` must be NULL or a live handle; `out` NULL or valid for a write.
 */
SbStatus sb_track_audio_speculation(const struct SbTrackAudio *audio, struct SbSpeculation *out);

/*
 As `sb_track_audio_speculation`, for a raw frames handle (a stored frame list's are
 exact).

 # Safety

 `raw` must be NULL or a live handle; `out` NULL or valid for a write.
 */
SbStatus sb_raw_frames_speculation(const struct SbRawFrames *raw, struct SbSpeculation *out);

/*
 Writes to `*out` why `audio`'s provisional reading is **suspect** (specification 4, 4.2
 item 8, sacd-spec `eafaaba`): `SB_SUSPECT_NONE`, or an `SB_SUSPECT_*` reason of the
 library's own to doubt it. The mark is informative: the reading is provisional and is
 settled (`sb_track_audio_speculation`) as any other. Query it after the handle's first
 read, which is when it chooses its start.

 # Safety

 `audio` must be NULL or a live handle; `out` NULL or valid for a write.
 */
SbStatus sb_track_audio_suspect(const struct SbTrackAudio *audio, uint32_t *out);

/*
 As `sb_track_audio_suspect`, for a raw frames handle (a stored frame list's positions are
 exact).

 # Safety

 `raw` must be NULL or a live handle; `out` NULL or valid for a write.
 */
SbStatus sb_raw_frames_suspect(const struct SbRawFrames *raw, uint32_t *out);

/*
 Builds the seek index `disc` keeps for the area from `slot` by about `max_sectors` more
 sectors and checks the provisional readings it then reaches: as
 `sb_disc_seek_index_extend`, whose verdicts `sb_disc_seek_event_next` returns. `*complete`
 (if not NULL) is 1 when, at this call's last look at the index, the index covered the whole
 area and every provisional reading it held had its verdict; else 0, with nothing wrong:
 call again. That includes a complete index holding a reading that another clone registered
 during this call, which this call's check did not see.

 1 covers only the readings the index held by then. A reading joins the index when its first
 frame is read, and one that joins later, even before this call returns, has no verdict and
 no event until a later call. A caller that must have every verdict runs its loop over this
 call once more after its readers have finished, then checks each reading's own state.

 Each call makes one round: about `max_sectors` sectors of the pass (at least to the next
 checkpoint, so that 0 makes progress), then the check of the readings the index reached and
 held when the round began, which `max_sectors` does not limit. Once no clone registers new
 readings, a loop ends. Call it on a clone in a thread of its own while other clones read.
 The disc's read callback runs during this call, with the rules of
 `sb_disc_open_callbacks` for calling back into this library. Fails as
 `sb_disc_seek_index_extend`.

 # Safety

 `disc` must be NULL or a live handle; `complete` NULL or valid for a write.
 */
SbStatus sb_disc_seek_verify(const struct SbDisc *disc,
                             uint32_t slot,
                             uint64_t max_sectors,
                             uint8_t *complete);

/*
 The next verdict on a provisional reading of the area from `slot` of `disc` or any of its
 clones, in `*out`: `SB_SPECULATION_CONFIRMED`, `SB_SPECULATION_REFUTED` (drop or re-read
 what was served from positions `first` to `exact_from - 1`; an exact read of them is now
 cheap) or `SB_SPECULATION_UNVERIFIED`. Returns `SB_STATUS_END` when there is none. The
 disc and its clones share one queue, which keeps the last 1 024 verdicts; each verdict
 is returned once, by whichever handle asks first. A call moves the verdicts queued so
 far to the asking handle, which returns them one by one: verdicts it has not returned
 when it is freed are lost (a handle's own reports, `sb_track_audio_speculation`, keep
 them).

 # Safety

 `disc` must be NULL or a live handle; `out` NULL or valid for a write.
 */
SbStatus sb_disc_seek_event_next(const struct SbDisc *disc,
                                 uint32_t slot,
                                 struct SbSpeculation *out);

/*
 Checks the provisional readings a caller-kept seek index has taken
 (`sb_track_audio_absorb`) and that its checkpoints now reach, reading through `disc` (a
 disc of the index's image); `*settled` (if not NULL) receives the number checked. Their
 verdicts are returned by `sb_seek_index_event_next`; `sb_seek_index_extend` checks them
 too. Fails with `SB_STATUS_INVALID_ARGUMENT` for a disc of another image (see
 `SbSeekIndex`), `SB_STATUS_IO` if a read fails.

 # Safety

 `disc` and `index` must be NULL or live handles; `settled` NULL or valid for a write.
 */
SbStatus sb_seek_index_verify(const struct SbDisc *disc,
                              struct SbSeekIndex *index,
                              uint32_t *settled);

/*
 The next verdict on a provisional reading a caller-kept seek index has checked, in
 `*out` (see `sb_disc_seek_event_next`); `SB_STATUS_END` when there is none.

 # Safety

 `index` must be NULL or a live handle; `out` NULL or valid for a write.
 */
SbStatus sb_seek_index_event_next(const struct SbSeekIndex *index, struct SbSpeculation *out);

/*
 Hands out the cancellation request of `disc`'s reads, in `*out`: a handle of its own,
 for another thread to cancel them with `sb_cancel_request`. A disc and its clones
 (`sb_disc_clone*`) have the same request, so cancelling stops the reads of all of
 them. Call it on the disc's thread (it uses the disc), before handing the token to the
 thread that cancels. On failure `*out` is set to NULL.

 # Safety

 `disc` must be NULL or a live handle; `out` NULL or valid for a write.
 */
SbStatus sb_disc_cancel_token(const struct SbDisc *disc, struct SbCancel **out);

/*
 Requests, from any thread, that the reads of the token's disc and its clones stop.
 Until `sb_cancel_withdraw`, every call that reads audio sectors through them
 (`sb_track_audio_read`, `sb_raw_frames_read`, the seek index extension and verification
 calls) returns `SB_STATUS_CANCELLED`: a call that starts then at once, a call in
 progress after at most 32 more sectors read (or, during the reads sized to the range
 after a provisional start or a resume from a seek index, after the read in progress, of
 at most 512 sectors, 1 MiB),
 plus the decoding of one group of frames
 already started for the frame it is returning. The handles keep their state, frames
 read ahead included: once the request is withdrawn they continue exactly where they
 were (a provisional search, `SB_SEEK_POLICY_SPECULATIVE`, cancelled before it chose its
 start starts again). They can also be freed. Opening, cloning and the calls that read
 no audio sectors are not cancelled.

 The request is sticky: it stays, for the disc and every clone, until
 `sb_cancel_withdraw`, so a caller that keeps the disc withdraws it before reading
 again. A disc opened afresh (`sb_disc_open_*`), even of the same file, has a token of its
 own and is not affected.

 # Safety

 `token` must be NULL or a live handle.
 */
SbStatus sb_cancel_request(const struct SbCancel *token);

/*
 Withdraws the request of `sb_cancel_request`, from any thread: reads go on again.

 # Safety

 `token` must be NULL or a live handle.
 */
SbStatus sb_cancel_withdraw(const struct SbCancel *token);

/*
 Whether cancellation is requested: `*requested` is 1 or 0.

 # Safety

 `token` must be NULL or a live handle; `requested` NULL or valid for a write.
 */
SbStatus sb_cancel_requested(const struct SbCancel *token, uint8_t *requested);

/*
 Frees a cancellation token. NULL is ignored. It may outlive its disc; freeing it
 neither requests nor withdraws anything.

 # Safety

 `token` must be NULL or a live handle, freed only once, and not in use by another call.
 */
void sb_cancel_free(struct SbCancel *token);

/*
 Hands out how far a track or range audio handle has read, in `*out`: a handle of its
 own, which `sb_progress_get` reads from any thread while `audio` reads. Call it on the
 handle's thread, when the handle is not in use (it uses the handle). Every call for
 one handle follows the same counts; a handle from `sb_track_audio_open_next` or
 `sb_range_audio_open_next` counts afresh, and needs one of its own. On failure `*out`
 is set to NULL.

 # Safety

 `audio` must be NULL or a live handle; `out` NULL or valid for a write.
 */
SbStatus sb_track_audio_progress(const struct SbTrackAudio *audio, struct SbProgress **out);

/*
 As `sb_track_audio_progress`, for a raw frames handle (of a range, or of an area's
 stored frame list); a handle from `sb_raw_frames_open_next` counts afresh.

 # Safety

 `raw` must be NULL or a live handle; `out` NULL or valid for a write.
 */
SbStatus sb_raw_frames_progress(const struct SbRawFrames *raw, struct SbProgress **out);

/*
 How far the handle has read, from any thread: `*sectors_read`, the sectors it has read
 through its disc so far (exact), and `*sectors_expected`, the sectors it expects to
 have read once done (an estimate placing the range's end in proportion to the area's
 play time, revised as it reads; at least `*sectors_read`, and equal to it once the
 handle has read its range to the end). They count every read the handle makes, at most
 32 sectors at a time (except the reads sized to the range after a provisional start or a
 resume from a seek index, of at most 512 each): the scan before a range's first frame, a provisional search, a
 seek index's replay and the range itself. Both outputs are required.

 # Safety

 `progress` must be NULL or a live handle; `sectors_read` and `sectors_expected` NULL or
 valid for writes.
 */
SbStatus sb_progress_get(const struct SbProgress *progress,
                         uint64_t *sectors_read,
                         uint64_t *sectors_expected);

/*
 Frees a progress handle. NULL is ignored. It may outlive the handle it follows.

 # Safety

 `progress` must be NULL or a live handle, freed only once, and not in use by another
 call.
 */
void sb_progress_free(struct SbProgress *progress);

/*
 The whole TOC of a disc in one buffer, in a fixed, versioned binary layout: what the
 disc, area, track, string, genre, text channel, timecode and warning queries return,
 for every area and track, without a call per field. The layout is described by
 `SbTocHeader` (at offset 0), `SbTocDisc`, `SbTocArea`, `SbTocTrack`, `SbTocWarning` and
 `SbTocStr`: every integer is little-endian whatever the host, every field is at a fixed
 offset that is a multiple of its size, and a buffer aligned to 8 bytes can be read
 through these structs on a little-endian host. The repository's docs/python.md
 describes it, with a ctypes example ("The whole TOC in one call").

 `flags` must be 0. `*len` (required) receives the layout's size, the same on every call
 for a disc and its clones. If `buf` is NULL or `cap < *len`, nothing is written and the
 call returns `SB_STATUS_BUFFER_TOO_SMALL`; otherwise the layout is written to
 `buf[0..*len]` and the call returns `SB_STATUS_OK`. Recommended: pass a 64 KiB buffer
 (enough for typical discs) and call again with `*len` bytes on
 `SB_STATUS_BUFFER_TOO_SMALL`.

 No I/O and no log output: the data is the TOC parsed when the disc was opened.

 The strings in the layout are those of `sb_disc_string`, `sb_area_string` and
 `sb_track_string`, and **may contain control characters** as described there (C0, DEL
 and C1 in ISRCs and catalogue numbers; DEL and C1 in text). Escape or filter them for
 their use, and take each string's length from its `SbTocStr.length`, not from strlen.
 The text channels' language codes are two bytes as stored, which may be control
 characters, 0x00 included.

 # Safety

 `disc` must be NULL or a live handle; `buf` NULL or valid for `cap` bytes of writes;
 `len` NULL or valid for a write.
 */
SbStatus sb_disc_toc(const struct SbDisc *disc,
                     uint32_t flags,
                     uint8_t *buf,
                     size_t cap,
                     size_t *len);

/*
 Makes output options with their defaults (specification 8, 8.6, as documented per
 option). On failure `*out` is set to NULL.

 # Safety

 `out` must be NULL or valid for a write.
 */
SbStatus sb_output_options_new(struct SbOutputOptions **out);

/*
 Frees output options. NULL is ignored.

 # Safety

 `options` must be NULL or a live handle, freed only once.
 */
void sb_output_options_free(struct SbOutputOptions *options);

/*
 Sets the integer option `option` (`SbOutputOption`) to `value`, as documented per
 option. `SB_STATUS_INVALID_ARGUMENT` for an unknown option or value.

 # Safety

 `options` must be NULL or a live handle.
 */
SbStatus sb_output_options_set(const struct SbOutputOptions *options,
                               uint32_t option,
                               int64_t value);

/*
 Sets the string option `which` (`SbOutputString`) to the NUL-terminated UTF-8 string
 `value`; NULL sets the options that allow it to none, and the others to their
 defaults.

 # Safety

 `options` must be NULL or a live handle; `value` NULL or a NUL-terminated string.
 */
SbStatus sb_output_options_set_string(const struct SbOutputOptions *options,
                                      uint32_t which,
                                      const char *value);

/*
 Sets the chunk order `which` (`SbOutputOrder`) to the `count` chunk numbers of
 `items`, as documented per order.

 # Safety

 `options` must be NULL or a live handle; `items` NULL or valid for `count` reads.
 */
SbStatus sb_output_options_set_order(const struct SbOutputOptions *options,
                                     uint32_t which,
                                     const uint32_t *items,
                                     size_t count);

/*
 Sets the ID3 frame order (W6) to the `count` frame IDs of `ids`, 4 bytes each with no
 separator (for example `"TIT2TPE1"`); frames with other IDs follow in the order they
 are made.

 # Safety

 `options` must be NULL or a live handle; `ids` NULL or valid for `4 x count` reads.
 */
SbStatus sb_output_options_set_id3_frame_order(const struct SbOutputOptions *options,
                                               const char *ids,
                                               size_t count);

/*
 Sets the DSDIFF channel numbers (0 to 999, written `C000` to `C999`) of an area whose
 layout is unspecified (W15); NULL and 0 restore the default `C000`, `C001`, ...

 # Safety

 `options` must be NULL or a live handle; `numbers` NULL or valid for `count` reads.
 */
SbStatus sb_output_options_set_channel_numbers(const struct SbOutputOptions *options,
                                               const uint16_t *numbers,
                                               size_t count);

/*
 Adds a DSDIFF comment (W25). Its fields are checked when a layout is made.

 # Safety

 `options` must be NULL or a live handle; `comment` NULL or valid for a read, with
 `text` NULL or NUL-terminated.
 */
SbStatus sb_output_options_add_comment(const struct SbOutputOptions *options,
                                       const struct SbComment *comment);

/*
 Removes every DSDIFF comment.

 # Safety

 `options` must be NULL or a live handle.
 */
SbStatus sb_output_options_clear_comments(const struct SbOutputOptions *options);

/*
 Adds a marker of the caller's own: the file's markers are then the ones added, in
 order, instead of the TOC's (specification 8, 8.4.10). They are checked when a layout
 is made.

 # Safety

 `options` must be NULL or a live handle; `marker` NULL or valid for a read, with `text`
 NULL or NUL-terminated.
 */
SbStatus sb_output_options_add_marker(const struct SbOutputOptions *options,
                                      const struct SbMarker *marker);

/*
 Removes the caller's markers: the file's markers are the TOC's again.

 # Safety

 `options` must be NULL or a live handle.
 */
SbStatus sb_output_options_clear_markers(const struct SbOutputOptions *options);

/*
 Sets the tag items of the file to a copy of `tags` (W3): a DSF file's ID3 tag and
 the DSDIFF artist and title. NULL tags from the TOC again.

 # Safety

 `options` must be NULL or a live handle; `tags` NULL or a live handle.
 */
SbStatus sb_output_options_set_tags(const struct SbOutputOptions *options,
                                    const struct SbTags *tags);

/*
 Sets a DSF file's tag to a copy of the `len` bytes of `tag`, written as it is (W3,
 specification 8, 8.6 row 3). It is either an ID3v2.4 tag, checked for its header and
 size, or a caller-supplied ID3v2.3 tag (8.2.6 item 4), checked only for its header:
 `len >= 10`, "ID3", version 03 00, the low five flag bits 0, and four size bytes each
 below 0x80 whose 28-bit size is `len - 10`; its frames are not checked. The check runs
 when a layout is made, which fails with `SB_STATUS_INVALID_ARGUMENT` for any other
 tag. A `len` above 1 MiB (1 048 576 bytes) is refused here.

 # Safety

 `options` must be NULL or a live handle; `tag` NULL or valid for `len` reads.
 */
SbStatus sb_output_options_set_raw_tag(const struct SbOutputOptions *options,
                                       const uint8_t *tag,
                                       size_t len);

/*
 Makes an empty set of tag items. On failure `*out` is set to NULL.

 # Safety

 `out` must be NULL or valid for a write.
 */
SbStatus sb_tags_new(struct SbTags **out);

/*
 The tag items the TOC gives a file of the area from `slot` with source track
 `source_track` (0 for none), with the album-text and genre choices of `options` (NULL
 for the defaults). On failure `*out` is set to NULL.

 # Safety

 `disc` must be NULL or a live handle; `options` NULL or a live handle; `out` NULL or
 valid for a write.
 */
SbStatus sb_tags_from_toc(const struct SbDisc *disc,
                          uint32_t slot,
                          uint32_t source_track,
                          const struct SbOutputOptions *options,
                          struct SbTags **out);

/*
 Sets `item` (`SbTagItem`) to the NUL-terminated UTF-8 `value` alone.

 # Safety

 `tags` must be NULL or a live handle; `value` NULL or NUL-terminated.
 */
SbStatus sb_tags_set(const struct SbTags *tags, uint32_t item, const char *value);

/*
 Adds the NUL-terminated UTF-8 `value` as a further value of `item` (`SbTagItem`).

 # Safety

 `tags` must be NULL or a live handle; `value` NULL or NUL-terminated.
 */
SbStatus sb_tags_push(const struct SbTags *tags, uint32_t item, const char *value);

/*
 Removes `item` (`SbTagItem`).

 # Safety

 `tags` must be NULL or a live handle.
 */
SbStatus sb_tags_remove(const struct SbTags *tags, uint32_t item);

/*
 Sets the user-defined item `description` (an ID3 `TXXX` frame) to `value`; both are
 NUL-terminated UTF-8.

 # Safety

 `tags` must be NULL or a live handle; `description` and `value` NULL or NUL-terminated.
 */
SbStatus sb_tags_set_custom(const struct SbTags *tags, const char *description, const char *value);

/*
 The number of values of `item` (`SbTagItem`), 0 if it is absent.

 # Safety

 `tags` must be NULL or a live handle; `count` NULL or valid for a write.
 */
SbStatus sb_tags_count(const struct SbTags *tags, uint32_t item, uint32_t *count);

/*
 Copies value `index` of `item` (`SbTagItem`) out as a string (see the conventions):
 `SB_STATUS_ABSENT` if there is no such value.

 # Safety

 `tags` must be NULL or a live handle; `buf` NULL or valid for `cap` bytes of writes;
 `len` NULL or valid for a write.
 */
SbStatus sb_tags_get(const struct SbTags *tags,
                     uint32_t item,
                     uint32_t index,
                     char *buf,
                     size_t cap,
                     size_t *len);

/*
 Frees tag items. NULL is ignored.

 # Safety

 `tags` must be NULL or a live handle, freed only once.
 */
void sb_tags_free(struct SbTags *tags);

/*
 Reads the lengths of the DST equivalents of the frame range `[first, end)` of the area
 from `slot` (specification 8, 8.4.6 "Sizes"): without decoding, unless
 `replace_invalid` is 1, which decodes every DST frame and gives invalid ones the length
 of the 0x55-fill equivalent (W18). The disc's read and log callbacks run during this
 call. Fails as `sb_range_check` does; on failure `*out` is set to NULL.

 # Safety

 `disc` must be NULL or a live handle; `out` NULL or valid for a write.
 */
SbStatus sb_dst_lengths_scan(const struct SbDisc *disc,
                             uint32_t slot,
                             uint32_t first,
                             uint32_t end,
                             uint32_t replace_invalid,
                             struct SbDstLengths **out);

/*
 Lengths saved from `sb_dst_lengths_get` of the frame range `[first, end)` of the area
 from `slot`, `count` of them, scanned with `replace_invalid` as given: checked for
 their count and bounds (1 to 65 536), not against the image. On failure `*out` is set
 to NULL.

 # Safety

 `disc` must be NULL or a live handle; `lengths` NULL or valid for `count` reads; `out`
 NULL or valid for a write.
 */
SbStatus sb_dst_lengths_load(const struct SbDisc *disc,
                             uint32_t slot,
                             uint32_t first,
                             uint32_t end,
                             uint32_t replace_invalid,
                             const uint32_t *lengths,
                             size_t count,
                             struct SbDstLengths **out);

/*
 Copies the lengths out: `*count` receives their number; with `cap` at least that,
 they are written to `out`, else `SB_STATUS_BUFFER_TOO_SMALL`.

 # Safety

 `lengths` must be NULL or a live handle; `out` NULL or valid for `cap` writes; `count`
 NULL or valid for a write.
 */
SbStatus sb_dst_lengths_get(const struct SbDstLengths *lengths,
                            uint32_t *out,
                            size_t cap,
                            size_t *count);

/*
 Frees DST lengths. NULL is ignored, and so are lengths in use by a running call (the
 call is then a no-op).

 # Safety

 `lengths` must be NULL or a live handle, freed only once.
 */
void sb_dst_lengths_free(struct SbDstLengths *lengths);

/*
 The layout of the frame range `[first, end)` of the area from `slot` as a `format`
 file (`SbOutputFormat`, DSF or DSDIFF with plain DSD), with `options` (NULL for the
 defaults): its exact size and every byte that isn't audio, from the TOC alone. Fails as
 `sb_range_check` does, with `SB_STATUS_OUTPUT_LAYOUT_UNSPECIFIED` or
 `SB_STATUS_NOT_EDITED_MASTER`, or `SB_STATUS_INVALID_ARGUMENT` for an option the area
 can't take; on failure `*out` is set to NULL.

 # Safety

 `disc` must be NULL or a live handle; `options` NULL or a live handle; `out` NULL or
 valid for a write.
 */
SbStatus sb_output_layout_new(const struct SbDisc *disc,
                              uint32_t slot,
                              uint32_t first,
                              uint32_t end,
                              uint32_t format,
                              const struct SbOutputOptions *options,
                              struct SbOutputLayout **out);

/*
 The layout of a DSDIFF file with DST sound data holding the range of `lengths`
 (specification 8, 8.4.6), with `options` (NULL for the defaults). Fails as
 `sb_output_layout_new`; on failure `*out` is set to NULL.

 # Safety

 `disc` must be NULL or a live handle; `lengths` NULL or a live handle; `options` NULL
 or a live handle; `out` NULL or valid for a write.
 */
SbStatus sb_output_layout_new_dst(const struct SbDisc *disc,
                                  const struct SbDstLengths *lengths,
                                  const struct SbOutputOptions *options,
                                  struct SbOutputLayout **out);

/*
 Describes a layout.

 # Safety

 `layout` must be NULL or a live handle; `info` NULL or valid for a write.
 */
SbStatus sb_output_layout_info(const struct SbOutputLayout *layout,
                               struct SbOutputLayoutInfo *info);

/*
 Region `index` of a layout, in file order: `SB_STATUS_INVALID_ARGUMENT` past the last.

 # Safety

 `layout` must be NULL or a live handle; `region` NULL or valid for a write.
 */
SbStatus sb_output_layout_region(const struct SbOutputLayout *layout,
                                 uint32_t index,
                                 struct SbOutputRegion *region);

/*
 The timeline positions `[*first, *end)` that producing the file's bytes
 `[offset, offset + len)` may read; empty (`*first == *end`) when they need none.

 # Safety

 `layout` must be NULL or a live handle; `first` and `end` NULL or valid for writes.
 */
SbStatus sb_output_layout_positions(const struct SbOutputLayout *layout,
                                    uint64_t offset,
                                    uint64_t len,
                                    uint32_t *first,
                                    uint32_t *end);

/*
 Reads the file's bytes from `offset` into `buf` (`len` bytes), taking the positions
 from `disc`, which must be of the image the layout was made from
 (`SB_STATUS_INVALID_ARGUMENT` otherwise); `*written` receives the bytes written, fewer
 than `len` at the end of the file. The disc's read and log callbacks run during this
 call.

 # Safety

 `layout` and `disc` must be NULL or live handles; `buf` NULL or valid for `len` bytes
 of writes; `written` NULL or valid for a write.
 */
SbStatus sb_output_layout_read(const struct SbOutputLayout *layout,
                               const struct SbDisc *disc,
                               uint64_t offset,
                               uint8_t *buf,
                               size_t len,
                               size_t *written);

/*
 Fills `buf` (`len` bytes) with the file's bytes from `offset`, from the `count`
 positions the caller gives: those of `sb_output_layout_positions` for the same bytes,
 with what `SbOutputLayoutInfo.input` says they need. `*written` receives the bytes
 written, fewer than `len` at the end of the file. `SB_STATUS_INVALID_ARGUMENT` if a
 needed position, or its content or DST equivalent, is missing or of the wrong size, or
 if `buf` overlaps the `positions` array or any position's content or DST equivalent.

 # Safety

 `layout` must be NULL or a live handle; `buf` NULL or valid for `len` bytes of writes;
 `positions` NULL or valid for `count` reads, each with its non-NULL pointers valid for
 their lengths; `written` NULL or valid for a write. `buf` must not overlap `positions`
 or the bytes they point to (checked).
 */
SbStatus sb_output_layout_fill(const struct SbOutputLayout *layout,
                               uint64_t offset,
                               uint8_t *buf,
                               size_t len,
                               const struct SbPositionData *positions,
                               size_t count,
                               size_t *written);

/*
 Frees a layout. NULL is ignored, and so is a layout in use by a running call, such as a
 read whose callback frees it (the call is then a no-op).

 # Safety

 `layout` must be NULL or a live handle, freed only once.
 */
void sb_output_layout_free(struct SbOutputLayout *layout);

/*
 Adds a DSDIFF caller chunk (specification 8, 8.4.2 item 5, at sacd-spec `e069569`; 8.6 row
 33): the 4 bytes of `id`, and a copy of the `len` bytes of `data` as its data. Caller
 chunks are written in the order added, after the last local chunk, with a pad byte 0x00
 when `len` is odd (not counted in the chunk's size); they count in the `FRM8` size and
 in the layout's last region (`SB_OUTPUT_REGION_KIND_TRAILER`). The same ID may be added more
 than once, and an edited master may have them. A DSF file ignores them. Their data is the
 caller's: neither the DSDIFF document nor specification 8 defines it.

 `SB_STATUS_INVALID_ARGUMENT` if `id` is not 4 bytes 0x20 to 0x7E with no space before a
 non-space (8.4.1 item 3), or is one of `FRM8`, `FVER`, `PROP`, `DSD `, `DST `, `DSTI`,
 `COMT`, `DIIN` and `MANF`; the options are then unchanged.

 # Safety

 `options` must be NULL or a live handle; `id` NULL or valid for 4 reads; `data` NULL or
 valid for `len` reads.
 */
SbStatus sb_output_options_add_chunk(const struct SbOutputOptions *options,
                                     const uint8_t *id,
                                     const uint8_t *data,
                                     size_t len);

/*
 Removes every DSDIFF caller chunk.

 # Safety

 `options` must be NULL or a live handle.
 */
SbStatus sb_output_options_clear_chunks(const struct SbOutputOptions *options);

/*
 Plans the DSF files of a chain of ranges of the area from `slot` (specification 8,
 8.2.7 and 8.6 row 32, sacd-spec 67b8563), from the TOC alone: `bounds` are the `count`
 frames `a_1, a_2, ..., a_K, b_K`, so range `i` is `[bounds[i - 1], bounds[i])`, for
 example the tracks with pause (`sb_track_range_with_pause`) of consecutive tracks
 that meet end to end. `files` receives one `SbDsfChainFile` per range, `count - 1` of
 them, and `*written` their number; with `cap` below that, nothing is written to
 `files` and the call gives `SB_STATUS_BUFFER_TOO_SMALL`.

 Every range is checked by 8.1 item 2 before any entry is written (8.2.7 item 3 at
 sacd-spec fa558a8). A range that the checks skip or refuse has that status in its entry
 and splits the chain, an empty range (`SB_STATUS_TRACK_EMPTY`) included even though its
 neighbours meet: the ranges before it and after it form separate chains, each with its
 own `chain_first` and `chain_end`. Each other range's file is
 `sb_output_layout_new(disc, slot, first, end, SB_OUTPUT_FORMAT_DSF, options, ...)`
 with the options `SB_OUTPUT_OPTION_DSF_CHAIN_FIRST` and `SB_OUTPUT_OPTION_DSF_CHAIN_END` set to its `chain_first` and
 `chain_end`. Which files are written is the caller's choice (8.2.7 item 7): one not
 written does not split the chain. Another chain is another plan.

 `SB_STATUS_NO_SUCH_AREA`; `SB_STATUS_INVALID_ARGUMENT` for fewer than two bounds.

 # Safety

 `disc` must be NULL or a live handle; `bounds` NULL or valid for `count` reads; `files`
 NULL or valid for `cap` writes; `written` NULL or valid for a write.
 */
SbStatus sb_output_dsf_chain_plan(const struct SbDisc *disc,
                                  uint32_t slot,
                                  const uint32_t *bounds,
                                  size_t count,
                                  struct SbDsfChainFile *files,
                                  size_t cap,
                                  size_t *written);

#ifdef __cplusplus
}  // extern "C"
#endif  // __cplusplus

#endif  /* SCARLETBOOK_H */
