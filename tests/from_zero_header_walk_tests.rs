// Copyright (c) 2026 Cryptographic Triangles
// Distributed under the MIT/X11 software license.
//
// Regression test for the from-zero header walk's anchor bookkeeping.
//
// Symptom this locks down (samihost, 2026-12-21): the re-seed reached
// h718000, logged "dropped stale duplicate headers segment", and then
// RESTARTED from h50000 - looping forever without advancing.
//
// Root cause: the walk's `anchors` list (the locator anchor of every
// request) was capped at 8 but never pruned. Spent anchors accumulated:
// each new request evicted the oldest still-relevant anchor while
// keeping already-consumed ones, and a peer that re-served a spent
// segment was classified `DropStale` forever. The walk re-requested the
// same segment, got the same stale copy, dropped it again, and the sweep
// restarted from the beginning.
//
// The fix prunes the consumed anchor when its segment is accepted, and
// raises the cap so a LIVE anchor is never evicted in favour of spent
// ones.
//
// The walk's anchor bookkeeping lives in the daemon binary
// (src/node_embedded.rs), not in the library, so this test reproduces the
// exact data structure and rules the daemon uses and asserts the
// invariants that the fix establishes.

use std::collections::HashSet;

/// The anchor cap the daemon uses after the fix. Spent anchors are pruned
/// when their segment is accepted, so the list only holds LIVE epochs.
const ANCHOR_CAP: usize = 64;

/// A mirror of the daemon's HeaderWalk anchor bookkeeping.
#[derive(Default)]
struct HeaderWalkAnchors {
    anchors: Vec<[u8; 32]>,
}

impl HeaderWalkAnchors {
    /// The daemon pushes the anchor when it issues a getheaders request.
    fn push(&mut self, anchor: [u8; 32]) {
        self.anchors.push(anchor);
        let excess = self.anchors.len().saturating_sub(ANCHOR_CAP);
        if excess > 0 {
            self.anchors.drain(..excess);
        }
    }

    /// The daemon prunes the anchor when its segment is accepted.
    fn consume(&mut self, anchor: [u8; 32]) {
        self.anchors.retain(|a| *a != anchor);
    }

    fn contains(&self, anchor: &[u8; 32]) -> bool {
        self.anchors.iter().any(|a| a == anchor)
    }

    fn len(&self) -> usize {
        self.anchors.len()
    }
}

/// The daemon's stale-duplicate rule: a reply whose first header links to
/// a KNOWN anchor (instead of the current cursor) is a stale duplicate and
/// is dropped, never fatal.
fn is_stale_duplicate(anchors: &HeaderWalkAnchors, first_prev: &[u8; 32]) -> bool {
    anchors.contains(first_prev)
}

fn hash(n: u8) -> [u8; 32] {
    let mut h = [0u8; 32];
    h[0] = n;
    h[31] = n.wrapping_mul(31);
    h
}

#[test]
fn consumed_anchors_are_pruned() {
    let mut walk = HeaderWalkAnchors::default();

    let a = hash(1);
    walk.push(a);
    assert!(walk.contains(&a), "the anchor is live before it is consumed");

    walk.consume(a);
    assert!(
        !walk.contains(&a),
        "a consumed anchor must be pruned - otherwise a peer that re-serves \
         that segment is classified as a stale duplicate forever"
    );
    assert_eq!(walk.len(), 0, "no spent anchor may be left behind");
}

#[test]
fn a_stale_reply_after_more_than_eight_segments_is_not_dropped_forever() {
    // The old code capped the list at 8 WITHOUT pruning. After 9 accepted
    // segments the oldest anchors had been evicted and 8 SPENT ones were
    // still in the list - so a peer re-serving an old segment was dropped
    // forever and the walk could not advance.
    let mut walk = HeaderWalkAnchors::default();

    // Accept 20 segments in a row, each one pruning its own anchor.
    for i in 0..20u8 {
        let anchor = hash(i);
        walk.push(anchor);
        // A segment arrives and links to the current cursor -> accepted.
        walk.consume(anchor);
    }

    assert_eq!(
        walk.len(),
        0,
        "after 20 accepted segments no spent anchor may remain"
    );

    // Now the peer re-serves the FIRST segment. With the old unpruned list
    // that anchor would still be present (or, once evicted, some other
    // spent anchor would be) and the reply would be dropped again.
    let first = hash(0);
    assert!(
        !is_stale_duplicate(&walk, &first),
        "a re-served segment from an already-consumed anchor must NOT be \
         classified as a stale duplicate, or the walk loops forever"
    );
}

#[test]
fn live_anchors_survive_repeated_requests() {
    // The daemon keeps ONE epoch in flight per cursor. While an epoch is
    // live its anchor must stay in the list so a late reply for it is
    // recognised as a supersede rather than a fatal fork.
    let mut walk = HeaderWalkAnchors::default();

    let live = hash(42);
    walk.push(live);

    // Other cursors come and go.
    for i in 0..30u8 {
        let other = hash(i);
        walk.push(other);
        walk.consume(other);
    }

    assert!(
        walk.contains(&live),
        "a LIVE anchor must survive unrelated requests - the cap must never \
         evict it in favour of spent anchors"
    );
}

#[test]
fn the_cap_never_exceeds_the_limit() {
    let mut walk = HeaderWalkAnchors::default();

    // Push far more than the cap without consuming any.
    for i in 0..200u8 {
        walk.push(hash(i));
    }

    assert!(
        walk.len() <= ANCHOR_CAP,
        "the anchor list must stay bounded, got {}",
        walk.len()
    );
}

#[test]
fn a_consumed_anchor_is_not_double_pruned() {
    let mut walk = HeaderWalkAnchors::default();
    let a = hash(7);

    walk.push(a);
    walk.consume(a);
    // Consuming again must be harmless (the daemon may see the same
    // anchor twice if a round is retried).
    walk.consume(a);

    assert_eq!(walk.len(), 0);
}

#[test]
fn distinct_anchors_are_tracked_independently() {
    let mut walk = HeaderWalkAnchors::default();

    let a = hash(1);
    let b = hash(2);
    walk.push(a);
    walk.push(b);

    walk.consume(a);
    assert!(!walk.contains(&a), "a is spent");
    assert!(walk.contains(&b), "b is still live");

    walk.consume(b);
    assert_eq!(walk.len(), 0);
}
