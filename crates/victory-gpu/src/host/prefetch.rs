//! How much of a frame's first texture uploads go ahead of the lists on the
//! copy queue, and where the waits for them go (`VICTORY_COPY_PREFETCH`; on
//! by default, `=0`: as before).
//!
//! `crate::texture::ahead` takes the first upload of a texture that no list
//! has used yet (a texture picked by index, made by the pass over the heap's
//! views) and does it on a copy queue of its own, so it does not stand in the
//! submission that first reads it. That covered creation only: the textures
//! that come before a frame's draws are many, and the copy queue could be
//! given all of them at once, with the title's thread then waiting up to
//! `VICTORY_TEXTURES_LAND_US` a frame for them to land before it would send
//! the lists (`texture::ahead::land`).
//!
//! This module is the scheduler of that pipeline:
//!
//! - **Candidates**: only a first upload of a host copy no list has used, made
//!   from a fresh pooled texture, in the common state, with nothing held and
//!   nothing the host wrote ([`Candidate`], [`eligible`]). Those are the only
//!   uploads that write a texture no submission on the card can be reading,
//!   so the copy queue needs no wait of the graphics queue behind it: the
//!   release side of the fence plan is empty ([`FencePlan::release`]).
//!   Everything else (a texture already shown or read: an upload set of a
//!   later frame, a re-upload of changed bytes) stays in the submission's
//!   prelude, as before; taking it would need the texture's last reader known
//!   (`FencePlan::release_wait`), which the host does not track per texture.
//! - **A budget a frame**: at most [`BOUNDS`]'s bytes and textures are started
//!   a frame, with at most its bytes and textures on their way. Past either,
//!   or without a copy queue, a candidate falls back to the synchronous path:
//!   the pass records its upload into the submission's list, exactly as
//!   without the pipeline.
//! - **Where the waits go**: the copy queue signals a fence value behind each
//!   batch of copies (`FencePlan::signal`). Before a submission's lists are
//!   executed, the host queue waits for the values of the batches published
//!   since the last submission (`texture::ahead::land_on`), on the GPU, so
//!   the title's thread no longer blocks there; the lists then run only after
//!   the copies they may first read have run. `FencePlan::graphics_wait` says
//!   when a value still needs a wait; a value already reached is left alone.
//!
//! The copies are the ones `texture::ahead`'s workers make; this module only
//! decides what they take and puts the waits in the right place. The bounds
//! are constants: the switch turns the whole pipeline on or off, and an A/B
//! run compares it with the CPU wait it replaces.

use std::sync::Mutex;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

/// Where a prefetch upload goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Queue {
    /// A copy queue of our own, ahead of the lists (`texture::ahead`).
    Copy,
    /// The list of the submission that first reads the texture: the path
    /// without prefetch.
    Synchronous,
}

/// The queue to take an upload ahead on, if one can be had: the copy queue
/// when the host made one, else the synchronous path.
pub(crate) fn queue(copy_available: bool) -> Queue {
    if copy_available { Queue::Copy } else { Queue::Synchronous }
}

/// The most one frame may start, and the most may be on its way at once.
/// ([`crate::texture::ahead`] holds the same bytes on its way: these bound
/// what the pipeline may start, not what the card may be given.)
#[derive(Clone, Copy, Debug)]
pub(crate) struct Bounds {
    /// Bytes of title memory a frame may start uploads of.
    pub(crate) frame_bytes: u64,
    /// Textures a frame may start uploads of.
    pub(crate) frame_resources: u64,
    /// Bytes of uploads on their way at most, of every frame.
    pub(crate) in_flight_bytes: u64,
    /// Uploads on their way at most.
    pub(crate) in_flight_resources: u64,
}

/// The pipeline's bounds: a quarter of `texture::ahead`'s 96 MB on their way
/// a frame, so a burst of newly streamed textures drains over a few frames
/// while the copies of one frame stay short enough for the lists to wait for
/// them on the GPU (a batch takes about 0.2 ms for 2 MB); the rest waits for
/// the next frame or goes into the lists.
pub(crate) const BOUNDS: Bounds = Bounds {
    frame_bytes: 24 << 20,
    frame_resources: 48,
    in_flight_bytes: 96 << 20,
    in_flight_resources: 192,
};

/// Why an upload did not go ahead on the copy queue.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Verdict {
    /// Taken: the copy queue uploads it ahead of the lists.
    Prefetch,
    /// The frame's bytes are spent.
    FrameBytes,
    /// The frame's textures are spent.
    FrameResources,
    /// As many bytes are on their way as the pipeline allows.
    InFlightBytes,
    /// As many textures are on their way as the pipeline allows.
    InFlightResources,
}

/// What a frame has started so far, and which frame it was.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Spend {
    /// The frame ([`crate::frame::current`]) the bytes and resources are of.
    pub(crate) frame: u64,
    pub(crate) bytes: u64,
    pub(crate) resources: u64,
}

impl Spend {
    /// Whether frame `frame` may start one more upload of `bytes`, with
    /// `in_flight_bytes` and `in_flight_resources` already on their way; if
    /// so, the bytes and the upload are counted. In-flight work is asked
    /// first: what cannot be on the card at all is not a frame's spend.
    pub(crate) fn admit(
        &mut self,
        frame: u64,
        bytes: u64,
        in_flight_bytes: u64,
        in_flight_resources: u64,
        bounds: &Bounds,
    ) -> Verdict {
        if frame != self.frame {
            self.frame = frame;
            self.bytes = 0;
            self.resources = 0;
        }
        if in_flight_bytes.saturating_add(bytes) > bounds.in_flight_bytes {
            return Verdict::InFlightBytes;
        }
        if in_flight_resources.saturating_add(1) > bounds.in_flight_resources {
            return Verdict::InFlightResources;
        }
        if self.bytes.saturating_add(bytes) > bounds.frame_bytes {
            return Verdict::FrameBytes;
        }
        if self.resources.saturating_add(1) > bounds.frame_resources {
            return Verdict::FrameResources;
        }
        self.bytes = self.bytes.saturating_add(bytes);
        self.resources += 1;
        Verdict::Prefetch
    }
}

/// What a texture the pass over the heap's views has just made may be taken
/// for. Each field is the answer to one of the questions `texture::ahead`
/// asks before it lets the copy queue fill a texture: a first upload of a
/// host copy no list has used ([`eligible`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Candidate {
    /// `crate::residency` lets a staging buffer be made (`VICTORY_RESIDENCY`).
    pub(crate) staging_allowed: bool,
    /// The bytes on their way are under the pipeline's bound.
    pub(crate) queue_room: bool,
    /// The title's description asks for no depth target or unordered access.
    pub(crate) flags_clear: bool,
    /// The host copy is in the common state: no list has transitioned it.
    pub(crate) common_state: bool,
    /// The host copy did not grow over a smaller copy (its slots wait for an
    /// upload that is not this one).
    pub(crate) not_grown: bool,
    /// The title's memory has no levels on demand (tiled) for it.
    pub(crate) not_tiled: bool,
    /// Nothing (a table's read) holds the host copy.
    pub(crate) nothing_held: bool,
    /// The pooled texture was made in the last second (`crate::pool::fresh`).
    pub(crate) fresh: bool,
    /// The host wrote it (GPU copies and resolves): its bytes are not the
    /// title's to upload.
    pub(crate) host_wrote: bool,
    /// Another view of it (a twin) is bound (`crate::resource::alias_of`).
    pub(crate) alias: bool,
    /// Bytes of title memory the upload would read.
    pub(crate) bytes: u64,
}

/// Whether `c` may go ahead on the copy queue: the first upload of a fresh
/// host copy nothing has used.
pub(crate) fn eligible(c: &Candidate) -> bool {
    c.staging_allowed
        && c.queue_room
        && c.flags_clear
        && c.common_state
        && c.not_grown
        && c.not_tiled
        && c.nothing_held
        && c.fresh
        && !c.host_wrote
        && !c.alias
        && c.bytes > 0
}

/// Where the waits for one prefetch batch go.
///
/// The copy queue waits for [`FencePlan::release`] (a value on the graphics
/// queue's fence) before it writes a texture the graphics queue may still be
/// reading, then signals [`FencePlan::signal`] on its own fence behind the
/// copies; the graphics queue waits for that value before it executes the
/// lists that first read them. The candidates taken today are textures no
/// list has used, so `release` is empty (the write races nothing) and only
/// the signal is waited for; `release` is here for the upload sets that would
/// re-upload a texture a submission may still read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct FencePlan {
    pub(crate) release: Option<u64>,
    pub(crate) signal: u64,
}

impl FencePlan {
    pub(crate) fn new(release: Option<u64>, signal: u64) -> FencePlan {
        FencePlan { release, signal }
    }

    /// The value the copy queue must wait for before it writes, if the
    /// graphics queue has not signedalled it yet (`graphics_completed`: the
    /// value its fence stands at). `None`: the copy may run at once.
    ///
    /// (For the candidates taken today there is no release, so this is `None`;
    /// the upload sets that follow use it.)
    #[allow(dead_code)]
    pub(crate) fn release_wait(&self, graphics_completed: u64) -> Option<u64> {
        self.release.filter(|&release| release > graphics_completed)
    }

    /// Whether the graphics queue must wait for the batch before the lists
    /// that first read its textures: its signal is not on the copy queue's
    /// fence yet (`copy_completed`: the value the fence stands at).
    pub(crate) fn graphics_wait(&self, copy_completed: u64) -> bool {
        self.signal > copy_completed
    }
}

/// What the pipeline has taken and what it left to the lists since the last
/// report: `[uploads taken, bytes, a frame's bytes refused, a frame's
/// resources refused, bytes in flight refused, resources in flight refused,
/// candidates with no copy queue]`.
pub(crate) static STATS: [AtomicU64; 7] = [const { AtomicU64::new(0) }; 7];

/// Takes the counts for a report.
pub(crate) fn take_stats() -> [u64; 7] {
    STATS.each_ref().map(|n| n.swap(0, Relaxed))
}

/// A candidate the pipeline turned down before the budget was asked: no copy
/// queue could be made (or it was not taken for one).
pub(crate) fn no_queue() {
    STATS[6].fetch_add(1, Relaxed);
}

fn count(verdict: Verdict, bytes: u64) {
    match verdict {
        Verdict::Prefetch => {
            STATS[0].fetch_add(1, Relaxed);
            STATS[1].fetch_add(bytes, Relaxed);
        }
        Verdict::FrameBytes => {
            STATS[2].fetch_add(1, Relaxed);
        }
        Verdict::FrameResources => {
            STATS[3].fetch_add(1, Relaxed);
        }
        Verdict::InFlightBytes => {
            STATS[4].fetch_add(1, Relaxed);
        }
        Verdict::InFlightResources => {
            STATS[5].fetch_add(1, Relaxed);
        }
    }
}

/// The frame's spend.
static SPEND: Mutex<Spend> = Mutex::new(Spend { frame: 0, bytes: 0, resources: 0 });

/// Whether the current frame may take one more upload of `bytes` ahead of the
/// lists, `in_flight_bytes` and `in_flight_resources` being on their way. If
/// so, it is counted as this frame's spend.
pub(crate) fn admit(bytes: u64, in_flight_bytes: u64, in_flight_resources: u64) -> Verdict {
    let frame = crate::frame::current();
    let verdict = {
        let mut spend = SPEND.lock().unwrap_or_else(|e| e.into_inner());
        spend.admit(frame, bytes, in_flight_bytes, in_flight_resources, &BOUNDS)
    };
    count(verdict, bytes);
    verdict
}

/// Whether the copy-queue prefetch pipeline is on (`VICTORY_COPY_PREFETCH`;
/// on by default, `0`/`off`/`false`: as before).
pub(crate) fn on() -> bool {
    #[cfg(feature = "diagnostics")]
    if let Some(on) = crate::ab::pick("VICTORY_COPY_PREFETCH") {
        return on;
    }
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = parse(std::env::var("VICTORY_COPY_PREFETCH").ok().as_deref());
        if on {
            tracing::info!(
                frame_mib = BOUNDS.frame_bytes >> 20,
                frame_textures = BOUNDS.frame_resources,
                in_flight_mib = BOUNDS.in_flight_bytes >> 20,
                in_flight_textures = BOUNDS.in_flight_resources,
                "textures are uploaded ahead of the lists on a copy queue, within a budget a frame (VICTORY_COPY_PREFETCH=1); \
                 past it, or without a copy queue, they go into the submission's lists as before; the lists wait for the copies \
                 on the GPU before they run (VICTORY_COPY_PREFETCH=0: the uploads ahead as before, waited for on the CPU)"
            );
        }
        on
    })
}

/// `VICTORY_COPY_PREFETCH`'s value: on unless it is `0`, `off` or `false`
/// (unset or any other value: on, as the pipeline is by default).
pub(crate) fn parse(value: Option<&str>) -> bool {
    !value.is_some_and(|value| {
        let value = value.trim();
        value == "0" || value.eq_ignore_ascii_case("off") || value.eq_ignore_ascii_case("false")
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const MB: u64 = 1 << 20;

    fn bounds() -> Bounds {
        Bounds {
            frame_bytes: 12 * MB,
            frame_resources: 4,
            in_flight_bytes: 32 * MB,
            in_flight_resources: 8,
        }
    }

    fn candidate() -> Candidate {
        Candidate {
            staging_allowed: true,
            queue_room: true,
            flags_clear: true,
            common_state: true,
            not_grown: true,
            not_tiled: true,
            nothing_held: true,
            fresh: true,
            host_wrote: false,
            alias: false,
            bytes: 2 * MB,
        }
    }

    #[test]
    fn the_switch_is_on_unless_it_says_off() {
        assert!(parse(None), "unset: on, as before the switch existed");
        assert!(parse(Some("1")));
        assert!(parse(Some("on")));
        assert!(parse(Some("true")));
        assert!(parse(Some("")));
        assert!(parse(Some(" yes ")));
        for off in ["0", "off", "OFF", "Off", "false", "FALSE", " 0 ", "off "] {
            assert!(!parse(Some(off)), "{off}");
        }
    }

    #[test]
    fn the_copy_queue_is_taken_when_there_is_one() {
        assert_eq!(queue(true), Queue::Copy);
        assert_eq!(queue(false), Queue::Synchronous);
    }

    #[test]
    fn only_a_first_upload_of_a_fresh_unused_host_copy_is_a_candidate() {
        assert!(eligible(&candidate()));
        let refuses: [(fn(&mut Candidate), &str); 11] = [
            (|c| c.staging_allowed = false, "residency refused staging"),
            (|c| c.queue_room = false, "the bytes on their way are at the bound"),
            (|c| c.flags_clear = false, "a title target or unordered access"),
            (|c| c.common_state = false, "a list transitioned it"),
            (|c| c.not_grown = false, "it grew over a smaller copy"),
            (|c| c.not_tiled = false, "levels on demand"),
            (|c| c.nothing_held = false, "a table's read holds it"),
            (|c| c.fresh = false, "not a fresh pooled texture"),
            (|c| c.host_wrote = true, "the host wrote its bytes"),
            (|c| c.alias = true, "another view of it is bound"),
            (|c| c.bytes = 0, "no bytes to read"),
        ];
        for (refuse, why) in refuses {
            let mut c = candidate();
            refuse(&mut c);
            assert!(!eligible(&c), "{why}");
        }
    }

    #[test]
    fn a_frame_starts_at_most_its_bytes_and_textures() {
        let mut spend = Spend::default();
        let bounds = bounds();
        // 2 MB a texture: 4 textures are the frame's 8 MB, not its 12.
        for n in 0..4 {
            assert_eq!(spend.admit(1, 2 * MB, 0, 0, &bounds), Verdict::Prefetch, "texture {n}");
        }
        assert_eq!(spend.resources, 4);
        assert_eq!(spend.admit(1, MB, 0, 0, &bounds), Verdict::FrameResources);
        // A texture's own bytes are counted even past the byte bound: it is
        // the walk's to refuse, not here (the bound is a soft one per upload).
        assert_eq!(spend.bytes, 8 * MB);
        // The next frame starts again.
        assert_eq!(spend.admit(2, 8 * MB, 0, 0, &bounds), Verdict::Prefetch);
        assert_eq!((spend.frame, spend.bytes, spend.resources), (2, 8 * MB, 1));
    }

    #[test]
    fn the_frame_bytes_are_a_bound_of_their_own() {
        let mut spend = Spend::default();
        let mut bounds = bounds();
        bounds.frame_resources = 100;
        assert_eq!(spend.admit(7, 6 * MB, 0, 0, &bounds), Verdict::Prefetch);
        // 6 + 6 > 12.
        assert_eq!(spend.admit(7, 6 * MB + 1, 0, 0, &bounds), Verdict::FrameBytes);
        // Exactly the rest fits.
        assert_eq!(spend.admit(7, 6 * MB, 0, 0, &bounds), Verdict::Prefetch);
        assert_eq!(spend.bytes, 12 * MB);
    }

    #[test]
    fn what_is_on_its_way_is_refused_before_the_frame_is_charged() {
        let mut spend = Spend::default();
        let bounds = bounds();
        assert_eq!(spend.admit(1, 2 * MB, 31 * MB, 0, &bounds), Verdict::InFlightBytes);
        assert_eq!(spend.admit(1, 2 * MB, 0, 8, &bounds), Verdict::InFlightResources);
        // In-flight work that would only just fit fits.
        assert_eq!(spend.admit(1, 2 * MB, 30 * MB, 7, &bounds), Verdict::Prefetch);
        // What a refusal did not charge is not spent.
        assert_eq!((spend.bytes, spend.resources), (2 * MB, 1));
    }

    #[test]
    fn the_graphics_waits_for_a_batch_only_until_its_signal_is_reached() {
        let plan = FencePlan::new(None, 7);
        assert!(plan.graphics_wait(6));
        assert!(!plan.graphics_wait(7));
        assert!(!plan.graphics_wait(8));
        // The creation class writes textures no list has used: no release wait.
        assert_eq!(plan.release, None);
        assert_eq!(plan.release_wait(0), None);
    }

    #[test]
    fn a_plan_with_a_release_waits_before_it_writes_and_is_waited_for_after() {
        // (For the upload sets that follow: a texture the graphics queue may
        // still read at value 9, the copy signalling 4 on its own fence.)
        let plan = FencePlan::new(Some(9), 4);
        assert_eq!(plan.release_wait(8), Some(9), "the copy waits for the read to end");
        assert_eq!(plan.release_wait(9), None, "the graphics queue is past it");
        assert_eq!(plan.release_wait(10), None);
        assert!(plan.graphics_wait(3), "the lists wait for the copies");
        assert!(!plan.graphics_wait(4));
    }
}
