//! What a wait for a pipeline met (diagnostics builds): why a draw or
//! dispatch stood for one, said in a debug line for each wait in play
//! ([`WaitDetail`]) and added up in a line of the diagnostics report
//! ([`report`]). The release build's info line for the first waits
//! ([`super::wait_for`]) is as it was; the facts here only read what the wait
//! and the making already did.
//!
//! Everything a line says is collected into a [`WaitDetail`] before it is
//! rendered, so the tests read the fields and not the text.

use std::sync::Mutex;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use super::{BUSY, HERE_NOW, MAKING, NOT_QUEUED, Pending, QUEUED, REQUESTED, WORKERS, waiting};
use crate::pipeline::blobs::{Meeting, Tried};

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
    /// Waits in play so far, this one included.
    pub(super) nth: u64,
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
        nth: u64,
    ) -> WaitDetail {
        let created = *p.seen.created.lock().unwrap_or_else(|e| e.into_inner());
        WaitDetail {
            ms: waited.as_millis() as u64,
            nth,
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
            nth = self.nth,
            made_by_this_thread = self.made_by_this_thread,
            compute = self.compute,
            lasting = self.lasting,
            standing_at_ask = ?self.asked.map(|a| a.standing),
            warmed = self.asked.map(|a| a.warmed),
            ms_since_created = ?self.ms_since_created,
            made_ms = ?self.making.map(|m| m.whole.as_millis() as u64),
            blob = ?self.making.and_then(|m| m.tried).map(|b| b.found),
            blob_load_ms = format_args!("{:.1}", self.making.and_then(|m| m.tried).map_or(0.0, |b| ms(b.load))),
            driver_compile_ms = format_args!("{:.1}", self.making.and_then(|m| m.tried).map_or(0.0, |b| ms(b.compile))),
            workers = self.load.workers,
            workers_busy = self.load.workers_busy,
            title_threads_making = self.load.title_threads_making,
            queued = self.load.queued,
            shaders = %self.shaders,
            "pipeline: a draw or dispatch waited for its pipeline in play (each wait; the info line has the first 16 and then powers of two)"
        );
    }
}

/// The waits in play since the last report, added up.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Totals {
    pub(super) waits: u64,
    pub(super) ms: u64,
    pub(super) longest_ms: u64,
    /// Those made on the title's own thread.
    pub(super) made_here: u64,
    /// By what the making met in the blob store.
    pub(super) blobs: ByBlob,
}

/// A count for each thing a making can meet in the blob store ([`Meeting`]),
/// and for a making that says nothing of it (`unknown`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct ByBlob {
    pub(super) loaded: u64,
    pub(super) absent: u64,
    pub(super) damaged: u64,
    pub(super) refused: u64,
    pub(super) no_store: u64,
    pub(super) unknown: u64,
}

impl ByBlob {
    fn add(&mut self, met: Option<Meeting>) {
        let slot = match met {
            Some(Meeting::Loaded) => &mut self.loaded,
            Some(Meeting::Absent) => &mut self.absent,
            Some(Meeting::Damaged) => &mut self.damaged,
            Some(Meeting::Refused) => &mut self.refused,
            Some(Meeting::NoStore) => &mut self.no_store,
            None => &mut self.unknown,
        };
        *slot += 1;
    }
}

/// Waits in play over the run, and the sum since the last report.
#[derive(Default)]
pub(super) struct Tally {
    ever: u64,
    since: Totals,
}

impl Tally {
    pub(super) const fn new() -> Tally {
        Tally {
            ever: 0,
            since: Totals {
                waits: 0,
                ms: 0,
                longest_ms: 0,
                made_here: 0,
                blobs: ByBlob {
                    loaded: 0,
                    absent: 0,
                    damaged: 0,
                    refused: 0,
                    no_store: 0,
                    unknown: 0,
                },
            },
        }
    }

    /// Adds `detail`; its place among the run's waits.
    pub(super) fn add(&mut self, detail: &WaitDetail) -> u64 {
        self.ever += 1;
        let t = &mut self.since;
        t.waits += 1;
        t.ms += detail.ms;
        t.longest_ms = t.longest_ms.max(detail.ms);
        t.made_here += u64::from(detail.made_by_this_thread);
        t.blobs
            .add(detail.making.and_then(|m| m.tried).map(|b| b.found));
        self.ever
    }

    /// The sum since the last call, and starts the next.
    pub(super) fn take(&mut self) -> Totals {
        std::mem::take(&mut self.since)
    }
}

static TALLY: Mutex<Tally> = Mutex::new(Tally::new());

/// Counts a wait and says its line ([`WaitDetail`]); `p` made by this
/// thread or not (`here`), after `waited` from `began`.
pub(super) fn waited(p: &Pending, load: Load, began: Instant, waited: Duration, here: bool) {
    let mut tally = TALLY.lock().unwrap_or_else(|e| e.into_inner());
    let detail = WaitDetail::collect(p, load, began, waited, here, tally.ever + 1);
    tally.add(&detail);
    drop(tally);
    detail.say();
}

/// The diagnostics report's line: the waits in play since the last report.
pub(crate) fn report() {
    let t = TALLY.lock().unwrap_or_else(|e| e.into_inner()).take();
    if t.waits == 0 {
        return;
    }
    tracing::debug!(
        waits = t.waits,
        total_ms = t.ms,
        longest_ms = t.longest_ms,
        made_by_title_threads = t.made_here,
        blob_loaded = t.blobs.loaded,
        blob_absent = t.blobs.absent,
        blob_damaged = t.blobs.damaged,
        blob_refused = t.blobs.refused,
        blob_no_store = t.blobs.no_store,
        blob_unknown = t.blobs.unknown,
        "pipelines: draws and dispatches waited for pipelines in play since the last report (every wait of 250 ms or more)"
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pipeline::Shader;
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
        WaitDetail::collect(p, load(), Instant::now(), ms(waited_ms), here, 1)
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
            load: ms(4),
            compile: ms(900),
        };
        p.seen.begin_making();
        p.seen.note_made(Some(tried), ms(1500));
        let d = WaitDetail::collect(&p, load(), began, ms(910), true, 7);
        assert_eq!(d.ms, 910);
        assert_eq!(d.nth, 7);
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
        let d = WaitDetail::collect(&p, load(), first + ms(500), ms(260), false, 1);
        assert_eq!(d.ms_since_created, Some(500));
    }

    #[test]
    fn a_making_says_nothing_of_the_one_before() {
        let p = pending("pixel", "px");
        let first = Tried {
            found: Meeting::Absent,
            load: Duration::ZERO,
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
        let mut tally = Tally::new();
        tally.add(&d);
        assert_eq!(
            tally.take().blobs,
            ByBlob {
                unknown: 1,
                ..ByBlob::default()
            }
        );
    }

    #[test]
    fn the_report_adds_up_waits_and_starts_over() {
        let p = pending("pixel", "px");
        let loaded = Tried {
            found: Meeting::Loaded,
            load: ms(5),
            compile: Duration::ZERO,
        };
        p.seen.note_made(Some(loaded), ms(6));
        let mut tally = Tally::new();
        assert_eq!(tally.add(&detail(&p, 300, true)), 1);
        assert_eq!(tally.add(&detail(&p, 900, false)), 2);
        assert_eq!(tally.add(&detail(&p, 500, true)), 3);
        let t = tally.take();
        assert_eq!(
            (t.waits, t.ms, t.longest_ms, t.made_here),
            (3, 1700, 900, 2)
        );
        assert_eq!(
            t.blobs,
            ByBlob {
                loaded: 3,
                ..ByBlob::default()
            }
        );
        assert_eq!(tally.take(), Totals::default());
        // The run's count goes on across reports.
        assert_eq!(tally.add(&detail(&p, 260, false)), 4);
        let t = tally.take();
        assert_eq!((t.waits, t.ms, t.longest_ms, t.made_here), (1, 260, 260, 0));
    }

    #[test]
    fn a_wait_is_counted_by_what_its_making_met() {
        let mut tally = Tally::new();
        for found in [
            Meeting::Absent,
            Meeting::Absent,
            Meeting::Damaged,
            Meeting::Refused,
            Meeting::NoStore,
        ] {
            let p = pending("pixel", "px");
            let tried = Tried {
                found,
                load: Duration::ZERO,
                compile: ms(1),
            };
            p.seen.note_made(Some(tried), ms(2));
            tally.add(&detail(&p, 300, true));
        }
        tally.add(&detail(&pending("pixel", "other"), 300, true));
        assert_eq!(
            tally.take().blobs,
            ByBlob {
                absent: 2,
                damaged: 1,
                refused: 1,
                no_store: 1,
                unknown: 1,
                loaded: 0
            }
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
