use super::*;

fn request(pool: &mut Pool<u32>, ripe: Ripe, now: u64) -> Option<(Piece, u32, bool)> {
    let mut dropped = Vec::new();
    pool.take_piece(12_288, 4096, now, ripe, false, &mut dropped, || {
        panic!("an existing-pool request must not grow the pool")
    })
}

#[test]
fn reuses_the_exact_window_after_its_fence_not_before() {
    let mut pool = Pool::new(0);
    let block = pool.add(17, 0);
    let (old, _, _) = pool.take(12_288, 4096, 0, || None).unwrap();
    // Occupy all remaining space. Its absence must not manufacture room or
    // cause the block to be released during the retry.
    pool.blocks[block].as_mut().unwrap().free = Ranges::new(0);
    pool.give_when(old, 4, Some(400));
    let mut ripe = Ripe { reuse_finished: Some(399), ..Ripe::ALL };
    assert!(request(&mut pool, ripe, 5).is_none());
    assert_eq!(pool.resting_bytes, 12_288);
    ripe.reuse_finished = Some(400);
    assert_eq!(request(&mut pool, ripe, 6), Some((old, 17, true)));
    assert_eq!((pool.resting_bytes, pool.blocks()), (0, 1));
}

#[test]
fn completed_reuse_can_skip_an_unfinished_or_timed_entry() {
    let mut pool = Pool::new(SPARE);
    let index = pool.add(1, 0);
    let old = [0; 3].map(|_| pool.take(12_288, 4096, 0, || None).unwrap().0);
    pool.blocks[index].as_mut().unwrap().free = Ranges::new(0);
    pool.give_when(old[0], 1, Some(300));
    pool.give(old[1], 2);
    pool.give_when(old[2], 3, Some(290));
    let ripe = Ripe { reuse_finished: Some(290), ..Ripe::ALL };
    assert_eq!(request(&mut pool, ripe, 5).unwrap().0, old[2]);
    assert_eq!(pool.resting_bytes, 2 * 12_288);
    let ripe = Ripe { reuse_finished: None, ..ripe };
    assert!(request(&mut pool, ripe, REST).is_none());
    assert_eq!(request(&mut pool, ripe, REST + 1).unwrap().0, old[0]);
    assert_eq!(request(&mut pool, ripe, REST + 2).unwrap().0, old[1]);
    assert!(request(&mut pool, ripe, REST + 3).is_none());
}

#[test]
fn earlier_piece_return_does_not_make_a_young_block_ready() {
    let mut pool = Pool::new(SPARE);
    let index = pool.add(1, 301);
    let (old, _, _) = pool.take(12_288, 4096, 0, || None).unwrap();
    pool.blocks[index].as_mut().unwrap().free = Ranges::new(0);
    pool.give_when(old, 1, Some(300));
    let mut ripe = Ripe { finished: 300, reuse_finished: Some(300), ..Ripe::ALL };
    assert!(request(&mut pool, ripe, 2).is_none());
    assert_eq!(pool.resting_bytes, 0);
    ripe.finished = 301;
    assert_eq!(request(&mut pool, ripe, 3).unwrap().0, old);
}

#[test]
fn an_already_available_request_does_not_touch_the_cooldown() {
    let mut pool = Pool::new(SPARE);
    let (old, _, _) = pool.take(12_288, 4096, 0, || Some(1)).unwrap();
    pool.give_when(old, 1, Some(200));
    let ripe = Ripe { reuse_finished: Some(200), ..Ripe::ALL };
    assert_ne!(request(&mut pool, ripe, 2).unwrap().0, old);
    assert_eq!(pool.resting_bytes, 12_288);
}
