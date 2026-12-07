//! What a wait for a pipeline met (diagnostics builds): why a draw or
//! dispatch stood for one, said in a debug line for each wait in play
//! ([`WaitDetail`]). The totals (in-play creations by blob and compile,
//! blocked time) are the release build's ([`super::wait_for`]'s info line and
//! `blobs::in_play_counts`); this adds only what one wait met, and reads what
//! the wait and the making already did.
//!
//! Everything a line says is collected into a [`WaitDetail`] before it is
//! rendered, so the tests read the fields and not the text.

use std::sync::Mutex;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use super::{BUSY, HERE_NOW, MAKING, NOT_QUEUED, Pending, QUEUED, REQUESTED, WORKERS, waiting};
use crate::pipeline::blobs::Tried;

/// What a pipeline's life has shown so far, read by its waits.
#[derive(Default)]
pub(super) struct Seen {
    /// When the title first created it ([`super::created`]); never for one
    /// only the lists of earlier runs named.
    created: Mutex<Option<Instant>>,
    /// How it stood when a draw or dispatch last asked for it.
    asked: Mutex<Option<Asked>>,
    /// What its latest making met ([`Making`]); `None` while one is under
    /// way or when none has ended with a blob try.
    making: Mutex<Option<Making>>,
}

/// One making of a pipeline: the whole of it, and what it met in the blob store.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Making {
    /// What the blob store did in it, also when its compile then failed;
    /// `None` if it never got as far as a try (passed over for a blob on
    /// disk, or failed before the store, as in a translation).
    pub(super) tried: Option<Tried>,
    /// All of it: translation, root signature, the blob read and the host's
    /// create.
    pub(super) whole: Duration,
}

impl Seen {
    /// The title created the pipeline at `now`: the first time counts.
    pub(super) fn note_created(&self, now: Instant) {
        self.created
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get_or_insert(now);
    }

    /// A draw or dispatch is about to ask for the pipeline.
    pub(super) fn note_asked(&self, asked: Asked) {
        *self.asked.lock().unwrap_or_else(|e| e.into_inner()) = Some(asked);
    }

    /// A making of the pipeline begins: what the last one met says nothing
    /// of this one.
    pub(super) fn begin_making(&self) {
        *self.making.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }

    /// The making ended after `whole`; `tried` is what it met in the blob store.
    pub(super) fn note_made(&self, tried: Option<Tried>, whole: Duration) {
        *self.making.lock().unwrap_or_else(|e| e.into_inner()) = Some(Making { tried, whole });
    }
}

/// Where a pipeline stood with the makers ([`super::QUEUED`] and the others).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Standing {
    NotQueued,
    Queued,
    Requested,
    Making,
}

impl Standing {
    pub(super) fn of(state: u8) -> Standing {
        match state {
            NOT_QUEUED => Standing::NotQueued,
            QUEUED => Standing::Queued,
            REQUESTED => Standing::Requested,
            MAKING => Standing::Making,
            _ => Standing::NotQueued,
        }
    }
}

/// How a pipeline stood just before a draw or dispatch asked for it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Asked {
    pub(super) standing: Standing,
    /// It was made before only for its blob and released ([`Pending::warmed`]).
    pub(super) warmed: bool,
}

impl Asked {
    pub(super) fn of(p: &Pending) -> Asked {
        Asked {
            standing: Standing::of(p.queue_state.load(Ordering::Relaxed)),
            warmed: p.warmed.load(Ordering::Relaxed),
        }
    }
}

/// The makers at one moment.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Load {
    /// Workers started, and those making a pipeline.
    pub(super) workers: u64,
    pub(super) workers_busy: u64,
    /// Title threads making one ([`super::make_here`]).
    pub(super) title_threads_making: u64,
    /// Pipelines queued and not made yet.
    pub(super) queued: u64,
}

impl Load {
    pub(super) fn now() -> Load {
        Load {
            workers: WORKERS.load(Ordering::Relaxed),
            workers_busy: BUSY.load(Ordering::Relaxed),
            title_threads_making: HERE_NOW.load(Ordering::Relaxed),
            queued: waiting(),
        }
    }
}

/// One wait for a pipeline, with what settles why it was long.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct WaitDetail {
    pub(super) ms: u64,
    pub(super) made_by_this_thread: bool,
    pub(super) compute: bool,
    pub(super) lasting: bool,
    /// How the pipeline stood when the draw asked, and whether it had been
    /// made before and released.
    pub(super) asked: Option<Asked>,
    /// Milliseconds from the title's creation of it to the start of the wait;
    /// `None` if the title never created it (only the lists did).
    pub(super) ms_since_created: Option<u64>,
    /// Its latest making: `None` if none has ended since the last began (the
    /// wait was for one still under way, or it was left out).
    pub(super) making: Option<Making>,
    /// The makers when the wait began.
    pub(super) load: Load,
    pub(super) shaders: String,
}

impl WaitDetail {
    /// The facts of a wait of `waited` for `p`, begun at `began` with the
    /// makers as `load`; `here` is whether this thread made it.
    pub(super) fn collect(
        p: &Pending,
        load: Load,
        began: Instant,
        waited: Duration,
        here: bool,
    ) -> WaitDetail {
        let created = *p.seen.created.lock().unwrap_or_else(|e| e.into_inner());
        WaitDetail {
            ms: waited.as_millis() as u64,
            made_by_this_thread: here,
            compute: p.computes(),
            lasting: p.lasting(),
            asked: *p.seen.asked.lock().unwrap_or_else(|e| e.into_inner()),
            ms_since_created: created
                .map(|at| began.saturating_duration_since(at).as_millis() as u64),
            making: *p.seen.making.lock().unwrap_or_else(|e| e.into_inner()),
            load,
            shaders: p.named(),
        }
    }

    /// The debug line.
    pub(super) fn say(&self) {
        let ms = |d: Duration| d.as_secs_f64() * 1e3;
        tracing::debug!(
            ms = self.ms,
            made_by_this_thread = self.made_by_this_thread,
            compute = self.compute,
            lasting = self.lasting,
            standing_at_ask = ?self.asked.map(|a| a.standing),
            warmed = self.asked.map(|a| a.warmed),
            ms_since_created = ?self.ms_since_created,
            made_ms = ?self.making.map(|m| m.whole.as_millis() as u64),
            blob = ?self.making.and_then(|m| m.tried).map(|b| b.found),
            blob_read_ms = format_args!("{:.1}", self.making.and_then(|m| m.tried).map_or(0.0, |b| ms(b.read))),
            driver_from_blob_ms = format_args!("{:.1}", self.making.and_then(|m| m.tried).map_or(0.0, |b| ms(b.from_blob))),
            driver_compile_ms = format_args!("{:.1}", self.making.and_then(|m| m.tried).map_or(0.0, |b| ms(b.compile))),
            workers = self.load.workers,
            workers_busy = self.load.workers_busy,
            title_threads_making = self.load.title_threads_making,
            queued = self.load.queued,
            shaders = %self.shaders,
            "pipeline: a draw or dispatch waited for its pipeline in play (each wait; the info line has the first 16 and then powers of two, with the totals)"
        );
    }
}

/// Says the line of a wait ([`WaitDetail`]); `p` made by this thread or not
/// (`here`), after `waited` from `began`.
pub(super) fn waited(p: &Pending, load: Load, began: Instant, waited: Duration, here: bool) {
    WaitDetail::collect(p, load, began, waited, here).say();
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pipeline::Shader;
    use crate::pipeline::blobs::Meeting;
    use std::sync::{Arc, OnceLock};

    fn pending(stage: &'static str, name: &str) -> Pending {
        let shader = Arc::new(Shader {
            stage,
            hash: name.to_owned(),
            container: Default::default(),
            translated: OnceLock::new(),
            quad: OnceLock::new(),
        });
        Pending::new(vec![shader], None)
    }

    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    fn load() -> Load {
        Load {
            workers: 16,
            workers_busy: 3,
            title_threads_making: 1,
            queued: 40,
        }
    }

    fn detail(p: &Pending, waited_ms: u64, here: bool) -> WaitDetail {
        WaitDetail::collect(p, load(), Instant::now(), ms(waited_ms), here)
    }

    #[test]
    fn a_wait_reports_how_its_pipeline_was_made_and_asked() {
        let p = pending("pixel", "px");
        let created = Instant::now();
        let began = created + ms(70);
        p.seen.note_created(created);
        p.seen.note_asked(Asked {
            standing: Standing::Queued,
            warmed: true,
        });
        let tried = Tried {
            found: Meeting::Refused,
            read: ms(2),
            from_blob: ms(4),
            compile: ms(900),
        };
        p.seen.begin_making();
        p.seen.note_made(Some(tried), ms(1500));
        let d = WaitDetail::collect(&p, load(), began, ms(910), true);
        assert_eq!(d.ms, 910);
        assert!(d.made_by_this_thread);
        assert_eq!(d.ms_since_created, Some(70));
        assert_eq!(
            d.asked,
            Some(Asked {
                standing: Standing::Queued,
                warmed: true
            })
        );
        assert_eq!(
            d.making,
            Some(Making {
                tried: Some(tried),
                whole: ms(1500)
            })
        );
        assert_eq!(d.load, load());
        assert!(!d.compute);
    }

    #[test]
    fn a_pipeline_the_title_never_created_has_no_age() {
        let p = pending("compute", "cs");
        let d = detail(&p, 300, false);
        assert_eq!(d.ms_since_created, None);
        assert_eq!(d.asked, None);
        assert_eq!(d.making, None);
        assert!(d.compute);
        assert!(!d.made_by_this_thread);
    }

    #[test]
    fn the_first_creation_counts() {
        let p = pending("pixel", "px");
        let first = Instant::now();
        p.seen.note_created(first);
        p.seen.note_created(first + ms(490));
        let d = WaitDetail::collect(&p, load(), first + ms(500), ms(260), false);
        assert_eq!(d.ms_since_created, Some(500));
    }

    #[test]
    fn a_making_says_nothing_of_the_one_before() {
        let p = pending("pixel", "px");
        let first = Tried {
            found: Meeting::Absent,
            read: ms(1),
            from_blob: Duration::ZERO,
            compile: ms(800),
        };
        p.seen.note_made(Some(first), ms(2000));
        // The next making is under way, and one that ends with no blob try
        // (passed over, or left out) is unknown, not the first's.
        p.seen.begin_making();
        assert_eq!(detail(&p, 300, false).making, None);
        p.seen.note_made(None, ms(3));
        let d = detail(&p, 300, false);
        assert_eq!(
            d.making,
            Some(Making {
                tried: None,
                whole: ms(3)
            })
        );
    }

    #[test]
    fn standing_follows_the_queue_states() {
        for (state, standing) in [
            (NOT_QUEUED, Standing::NotQueued),
            (QUEUED, Standing::Queued),
            (REQUESTED, Standing::Requested),
            (MAKING, Standing::Making),
        ] {
            let p = pending("pixel", "px");
            p.queue_state.store(state, Ordering::Relaxed);
            assert_eq!(Asked::of(&p).standing, standing);
        }
        let p = pending("pixel", "px");
        p.warmed.store(true, Ordering::Relaxed);
        assert!(Asked::of(&p).warmed);
    }
}
