use std::collections::{BTreeMap, VecDeque};

use super::QUICK_MS;
use super::super::residency_ranking::runs_contain_page;

type Page = (usize, usize);

/// One contested pass. The governor timestamps successful promotions on the
/// physical pool object. A new pool that reuses its id starts with no stamp.
struct Wave {
    at_ms: u64,
    pages: BTreeMap<Page, usize>,
    totals: [Counts; 2],
}

#[derive(Default, Debug, PartialEq, Eq)]
struct Counts {
    promoted: u64,
    quick: u64,
}

#[derive(Default)]
pub(super) struct Study {
    pending: VecDeque<Wave>,
    finished: [Counts; 2], // kept by both policies, deferred by the alternative
}

/// Only append events while the title's migration lock is held. Classification
/// and logging run after the kick. Each planned page can return at most once.
pub(super) struct Events {
    pub(super) warm_runs: Vec<(usize, usize, usize)>,
    pub(super) quick: Vec<(u64, Page)>,
}

impl Events {
    pub(super) fn new(warm_runs: usize, planned_pages: usize) -> Self {
        Self {
            warm_runs: Vec::with_capacity(warm_runs),
            quick: Vec::with_capacity(planned_pages),
        }
    }
}

impl Study {
    pub(super) fn observe(
        &mut self,
        at_ms: u64,
        ranked: Option<Vec<(usize, usize, usize)>>,
        events: Events,
    ) {
        if let Some(ranked) = ranked.filter(|_| !events.warm_runs.is_empty()) {
            let mut wave = Wave {
                at_ms,
                pages: BTreeMap::new(),
                totals: Default::default(),
            };
            for (id, first, n) in events.warm_runs {
                for index in first..first + n {
                    let page = (id, index);
                    let cohort = usize::from(!runs_contain_page(&ranked, page));
                    wave.pages.insert(page, cohort);
                    wave.totals[cohort].promoted += 1;
                }
            }
            self.pending.push_back(wave);
        }
        for (promoted_ms, page) in events.quick {
            if let Some(wave) = self.pending.iter_mut().find(|w| w.at_ms == promoted_ms)
                && let Some(cohort) = wave.pages.remove(&page)
            {
                wave.totals[cohort].quick += 1;
            }
        }
    }

    pub(super) fn finish_windows(&mut self, now_ms: u64) {
        while let Some(wave) = self
            .pending
            .pop_front_if(|w| now_ms.saturating_sub(w.at_ms) > QUICK_MS)
        {
            for (total, observed) in self.finished.iter_mut().zip(wave.totals) {
                total.promoted += observed.promoted;
                total.quick += observed.quick;
            }
        }
    }

    pub(super) fn report(&self) {
        let [kept, deferred] = &self.finished;
        tracing::info!(
            kept_promoted = kept.promoted,
            kept_quick = kept.quick,
            deferred_promoted = deferred.promoted,
            deferred_quick = deferred.quick,
            "page ranking outcomes"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_successful_moves_and_counts_immediate_and_delayed_returns_once() {
        let mut study = Study::default();
        let alternate = vec![(1, 0, 1), (1, 2, 2)];
        study.observe(
            100,
            Some(alternate),
            Events {
                warm_runs: vec![(1, 0, 3)], // page 3 was never placed
                quick: vec![(100, (1, 1)), (100, (1, 1)), (100, (1, 3))],
            },
        );
        study.finish_windows(2100);
        assert_eq!(study.finished, [Counts::default(), Counts::default()]);
        study.observe(
            2100,
            None,
            Events {
                warm_runs: vec![],
                quick: vec![(100, (1, 0))], // exactly two seconds after promotion
            },
        );
        study.finish_windows(2101);
        assert_eq!(
            study.finished,
            [
                Counts {
                    promoted: 2,
                    quick: 1
                },
                Counts {
                    promoted: 1,
                    quick: 1
                }
            ]
        );
        assert!(study.pending.is_empty());
    }

    #[test]
    fn separates_reused_page_numbers_across_passes_and_ignores_uncontested_moves() {
        let mut study = Study::default();
        for (ms, ranked) in [
            (100, Some(Vec::new())),
            (500, Some(vec![(3, 5, 1)])),
            (900, None),
        ] {
            study.observe(
                ms,
                ranked,
                Events {
                    warm_runs: vec![(3, 5, 1)],
                    quick: vec![],
                },
            );
        }
        study.observe(
            1200,
            None,
            Events {
                warm_runs: vec![],
                quick: vec![(500, (3, 5)), (900, (3, 5))],
            },
        );
        study.finish_windows(2300);
        assert_eq!(
            study.finished[1],
            Counts {
                promoted: 1,
                quick: 0
            }
        );
        assert_eq!(study.finished[0].promoted, 0);
        study.finish_windows(2501);
        assert_eq!(
            study.finished[0],
            Counts {
                promoted: 1,
                quick: 1
            }
        );
    }
}
