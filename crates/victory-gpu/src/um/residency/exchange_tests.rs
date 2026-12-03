use super::*;
use std::collections::BTreeSet;

// Hold the access pattern fixed so that room is the only changing input.
// These are logical planner passes. The mock driver may accept or reject a
// demotion; only an accepted move changes the available space for the next pass.
#[derive(Default, Debug, PartialEq, Eq)]
struct Outcome {
    promoted: usize,
    evicted: usize,
    waiting: usize,
}

fn replay(
    enabled: bool,
    passes: usize,
    resident_age: u8,
    idle_pages: usize,
    accept: bool,
) -> Outcome {
    const CAP: usize = 8192; // 512 MiB
    const DEMAND: usize = 5000;
    let mut resident: BTreeSet<_> = (0..CAP).collect();
    let mut queue: BTreeSet<_> = (CAP..CAP + DEMAND).collect();
    let mut outcome = Outcome::default();
    let room = (CAP * K64) as u64;
    let free = RESERVE + (8 << 20);
    for _ in 0..passes {
        let live = (resident.len() * K64) as u64;
        let stalled = enabled && title_cap_stalled(live, room, free);
        let mut exchange = Vec::new();
        let mut cold = Vec::new();
        for &index in resident.range(..idle_pages) {
            let m = Move {
                id: 0,
                index,
                weight: resident_age,
            };
            if resident_age == COLD {
                cold.push(m);
            } else if stalled && exchange_candidate(resident_age) && exchange.len() < RUN {
                exchange.push(m);
            } else if exchange.len() == RUN {
                break;
            }
        }
        let space = room.saturating_sub(live).min(free.saturating_sub(RESERVE));
        let limit = exchange_limit(stalled, queue.len(), cold.len(), 0);
        let slots = plan_hot_slots(space, MOST, queue.len(), limit, cold, exchange);
        let mut budget = MOST;
        for (_, first, n) in slots.evictions {
            budget -= n;
            if accept {
                for page in first..first + n {
                    assert!(resident.remove(&page));
                    outcome.evicted += 1;
                }
            }
        }
        let count = budget.min(slots.available);
        if count > 0 {
            let candidates = queue
                .iter()
                .map(|&index| Move {
                    id: 1,
                    index,
                    weight: WARM,
                })
                .collect();
            for (_, first, n) in runs(candidates, count) {
                for page in first..first + n {
                    assert!(queue.remove(&page));
                    assert!(resident.insert(page));
                    outcome.promoted += 1;
                }
            }
        }
        assert!(resident.len() <= CAP);
    }
    outcome.waiting = queue.len();
    outcome
}

#[test]
fn replay_five_thousand_waiters() {
    for (case, on, passes, age, idle, accept, promoted) in [
        ("off-180s", false, 450, 16, 5000, true, 0),
        ("on-180s", true, 450, 16, 5000, true, 3600),
        ("on-drain", true, 626, 16, 5000, true, 5000),
        ("only-64-idle", true, 450, 16, 64, true, 64),
        ("recent", true, 450, 0, 64, true, 0),
        ("driver-rejects", true, 450, 16, 64, false, 0),
        ("ordinary-cold-off", false, 2, COLD, 16, true, 16),
        ("ordinary-cold-on", true, 2, COLD, 16, true, 16),
    ] {
        let result = replay(on, passes, age, idle, accept);
        println!("{case}: {result:?}");
        assert_eq!(
            result,
            Outcome {
                promoted,
                evicted: promoted,
                waiting: 5000 - promoted
            },
            "{case}"
        );
    }
}
