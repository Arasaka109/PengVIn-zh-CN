//! The try-on state machine by itself: inputs and completions are fed by hand, commands are read back.

use std::sync::Arc;

use cac_core::{
    Appearance, Catalog, Interrupt, Outfit, Piece, SaveWait, ShowOutcome, TryOn, TryOnCommand as C, TryOnInput as I,
    TryOnStatus as S,
};
use cac_core::tryon::{DEBOUNCE_MS, GRACE_MS, QUIET_MS, RESTORE_TRIES};

// hats 1,2,3; shoes 4,5; rings 6 (female only is not needed here)
fn catalog() -> Arc<Catalog> {
    Arc::new(Catalog::from_tsv("1\tU\thats\tA\n2\tU\thats\tB\n3\tU\thats\tC\n4\tU\tshoes\tD\n5\tU\tshoes\tE\n6\tU\trings\tF\n").unwrap())
}

fn look(items: &[u32]) -> Appearance {
    let mut a = Appearance::new();
    a.outfit = Outfit::from_pieces(items.iter().map(|&i| Piece::new(i)));
    a
}

fn session() -> TryOn {
    TryOn::new(catalog(), look(&[1, 4])) // hat A and shoes D are worn
}

fn p(i: u32) -> Piece {
    Piece::new(i)
}

fn wears(a: &Appearance, item: u32) -> bool {
    a.outfit.pieces().iter().any(|p| p.item == item)
}

/// The `Show`s of a command list as (gen, item set).
fn shows(cmds: &[C]) -> Vec<(u64, Vec<u32>)> {
    cmds.iter()
        .filter_map(|c| match c {
            C::Show { generation, look } => {
                let mut v: Vec<u32> = look.outfit.pieces().iter().map(|p| p.item).collect();
                v.sort();
                Some((*generation, v))
            }
            _ => None,
        })
        .collect()
}

fn cancels(cmds: &[C]) -> Vec<u64> {
    cmds.iter().filter_map(|c| if let C::Cancel { generation } = c { Some(*generation) } else { None }).collect()
}

/// Hover `piece` at `t` and let the debounce run out; returns the commands of the firing tick.
fn try_on(s: &mut TryOn, piece: u32, t: u64) -> Vec<C> {
    assert!(s.input(I::Hover(p(piece)), t).is_empty());
    s.tick(t + DEBOUNCE_MS)
}

#[test]
fn hover_end_puts_the_committed_look_back() {
    let mut s = session();
    let g = shows(&try_on(&mut s, 2, 0))[0].0;
    s.completed(g, ShowOutcome::Applied, 200);
    assert_eq!(s.status(), S::Previewing(p(2)));
    s.input(I::HoverEnd, 300);
    let c = s.tick(300 + DEBOUNCE_MS);
    assert_eq!(shows(&c), vec![(g + 1, vec![1, 4])]);
}

#[test]
fn commit_keeps_the_previewed_piece_without_another_game_request() {
    let mut s = session();
    let g = shows(&try_on(&mut s, 2, 0))[0].0;
    s.completed(g, ShowOutcome::Applied, 100);
    let c = s.input(I::Commit, 200);
    assert!(c.is_empty(), "{c:?}");
    assert!(wears(s.committed(), 2) && !wears(s.committed(), 1));
    assert_eq!(s.status(), S::Idle);
    assert!(s.safe_to_save());
}

#[test]
fn commit_while_the_piece_is_still_loading_waits_for_it() {
    let mut s = session();
    let g = shows(&try_on(&mut s, 2, 0))[0].0;
    assert!(s.input(I::Commit, 130).is_empty()); // the same request keeps going
    assert!(!wears(s.committed(), 2)); // not committed yet
    assert_eq!(s.status(), S::Loading(p(2)));
    // A hover during the wait is held back until the commit resolves.
    s.input(I::Hover(p(5)), 140);
    assert!(s.tick(1000).is_empty());
    let c = s.completed(g, ShowOutcome::Applied, 1100);
    assert!(c.is_empty());
    assert!(wears(s.committed(), 2));
    assert_eq!(shows(&s.tick(1100)).len(), 1); // now the held hover (shoes E) fires, its debounce long over
}

#[test]
fn a_commit_that_fails_is_not_kept() {
    let mut s = session();
    let g = shows(&try_on(&mut s, 2, 0))[0].0;
    s.input(I::Commit, 130);
    let c = s.completed(g, ShowOutcome::Failed, 500);
    assert!(!wears(s.committed(), 2));
    assert_eq!(shows(&c), vec![(2, vec![1, 4])]); // the committed look is put back (a diff against what is worn)
    assert_eq!(s.status(), S::Failed(p(2))); // the card says it failed while the restore runs
    s.completed(2, ShowOutcome::Applied, 600);
    assert!(s.safe_to_save() == false && s.preview_piece() == Some(p(2))); // the failed card stays marked until the hover leaves
}

fn uncertain_session() -> (TryOn, u64) {
    let mut s = session();
    let g = shows(&try_on(&mut s, 2, 0))[0].0;
    let c = s.completed(g, ShowOutcome::Uncertain, 200);
    assert!(shows(&c).is_empty(), "no immediate show: the first audit waits for the quiet time");
    assert_eq!(cancels(&c), vec![g], "the timed-out request is cancelled if it still can be");
    (s, 200)
}

#[test]
fn a_timeout_makes_the_actual_appearance_uncertain_and_blocks_everything_until_verified() {
    let (mut s, t) = uncertain_session();
    assert_eq!(s.status(), S::Verifying);
    assert!(!s.safe_to_save());
    assert_eq!(s.preview_piece(), None, "the preview is dropped");
    // New previews, commits and peeks are refused.
    for i in [I::Hover(p(3)), I::Commit, I::PeekDown, I::PeekUp, I::HoverEnd] {
        assert!(s.input(i, t + 10).is_empty());
    }
    assert!(s.tick(t + 10 + DEBOUNCE_MS).is_empty());
    // The first audit waits GRACE_MS (a late equip may still land), then asks for the committed look.
    assert!(s.tick(t + GRACE_MS - 1).is_empty());
    let c = s.tick(t + GRACE_MS);
    let (g1, items) = shows(&c)[0].clone();
    assert_eq!(items, vec![1, 4]);
    // The audit changed something (a late piece was taken off): that is not yet verification.
    let t1 = t + GRACE_MS + 50;
    assert!(s.completed(g1, ShowOutcome::Applied, t1).is_empty());
    assert!(!s.safe_to_save());
    assert!(s.tick(t1 + QUIET_MS - 1).is_empty());
    let g2 = shows(&s.tick(t1 + QUIET_MS))[0].0;
    // Nothing to do: the first clean audit still is not enough ...
    let t2 = t1 + QUIET_MS + 50;
    assert!(s.completed(g2, ShowOutcome::Clean, t2).is_empty());
    assert!(!s.safe_to_save() && s.status() == S::Verifying);
    let g3 = shows(&s.tick(t2 + QUIET_MS))[0].0;
    // ... the second in a row verifies.
    let t3 = t2 + QUIET_MS + 50;
    s.completed(g3, ShowOutcome::Clean, t3);
    assert!(s.safe_to_save());
    assert_eq!(s.status(), S::Idle);
    assert!(s.input(I::Hover(p(3)), t3 + 10).is_empty());
    assert_eq!(shows(&s.tick(t3 + 10 + DEBOUNCE_MS)).len(), 1, "previews work again");
}

#[test]
fn a_dirty_audit_in_the_middle_restarts_the_clean_count() {
    let (mut s, t) = uncertain_session();
    let t = t + GRACE_MS;
    let g1 = shows(&s.tick(t))[0].0;
    s.completed(g1, ShowOutcome::Clean, t + 100);
    let g2 = shows(&s.tick(t + 100 + QUIET_MS))[0].0;
    s.completed(g2, ShowOutcome::Applied, t + 1600); // something had drifted
    assert!(!s.safe_to_save());
    let g3 = shows(&s.tick(t + 1600 + QUIET_MS))[0].0;
    s.completed(g3, ShowOutcome::Clean, t + 2400);
    assert!(!s.safe_to_save(), "one clean audit since the dirty one is not enough");
    let g4 = shows(&s.tick(t + 2400 + QUIET_MS))[0].0;
    s.completed(g4, ShowOutcome::Clean, t + 3200);
    assert!(s.safe_to_save());
}

#[test]
fn audits_that_never_get_clean_end_in_recovery_with_saving_disabled_and_b_retries() {
    let (mut s, mut t) = uncertain_session();
    let mut ran = 0;
    for _ in 0..50 {
        t += QUIET_MS;
        if let Some((g, _)) = shows(&s.tick(t)).first() {
            ran += 1;
            s.completed(*g, ShowOutcome::Failed, t + 10);
        }
    }
    assert_eq!(ran, cac_core::tryon::AUDIT_LIMIT as usize);
    assert_eq!(s.status(), S::Unverified);
    assert!(!s.safe_to_save());
    // An explicit B (or closing the menu) starts the audits over.
    let c = s.input(I::Discard, t + 100);
    assert_eq!(shows(&c).len(), 1);
}

#[test]
fn a_repeated_or_never_issued_completion_is_not_news() {
    let mut s = session();
    let g = shows(&try_on(&mut s, 2, 0))[0].0;
    s.completed(g, ShowOutcome::Applied, 100);
    assert!(s.completed(g, ShowOutcome::Applied, 110).is_empty());
    assert!(s.completed(g, ShowOutcome::Failed, 120).is_empty());
    assert!(s.completed(777, ShowOutcome::Applied, 130).is_empty());
    assert_eq!(s.status(), S::Previewing(p(2)));
}

#[test]
fn the_watchdog_treats_an_unanswered_request_as_uncertain_not_failed() {
    let mut s = session();
    shows(&try_on(&mut s, 2, 0));
    s.tick(DEBOUNCE_MS + cac_core::tryon::FLIGHT_TIMEOUT_MS + 1);
    assert_eq!(s.status(), S::Verifying);
    assert!(!s.safe_to_save());
}

#[test]
fn discard_restores_the_committed_look_and_stops_what_is_loading() {
    let mut s = session();
    let g = shows(&try_on(&mut s, 2, 0))[0].0;
    let c = s.input(I::Discard, 150);
    assert_eq!(cancels(&c), vec![g]);
    assert_eq!(shows(&c), vec![(g + 1, vec![1, 4])]);
    assert_eq!(s.preview_piece(), None);
    // The cancelled request ends: nothing changes; the restore ends.
    assert!(s.completed(g, ShowOutcome::Cancelled, 160).is_empty());
    s.completed(g + 1, ShowOutcome::Applied, 170);
    assert!(s.safe_to_save());
}

#[test]
fn peek_shows_the_look_from_before_and_releasing_brings_the_preview_back() {
    let mut s = session();
    let g = shows(&try_on(&mut s, 2, 0))[0].0;
    s.completed(g, ShowOutcome::Applied, 100);
    let c = s.input(I::PeekDown, 200);
    assert_eq!(shows(&c), vec![(2, vec![1, 4])]);
    assert_eq!(s.status(), S::Peeking);
    s.completed(2, ShowOutcome::Applied, 220);
    let c = s.input(I::PeekUp, 300);
    assert_eq!(shows(&c), vec![(3, vec![2, 4])]);
    s.completed(3, ShowOutcome::Applied, 320);
    assert_eq!(s.status(), S::Previewing(p(2)));
    // The committed look never changed during the peek.
    assert!(wears(s.committed(), 1));
}

#[test]
fn peek_without_a_preview_does_nothing_and_peek_then_discard_is_clean() {
    let mut s = session();
    assert!(s.input(I::PeekDown, 0).is_empty());
    assert!(s.input(I::PeekUp, 10).is_empty());
    let g = shows(&try_on(&mut s, 2, 100))[0].0;
    s.completed(g, ShowOutcome::Applied, 300);
    s.input(I::PeekDown, 400);
    let c = s.input(I::Discard, 410); // B while X is held
    s.completed(g + 1, ShowOutcome::Applied, 420);
    assert!(shows(&c).len() <= 1);
    assert!(s.input(I::PeekUp, 430).is_empty());
    assert!(s.safe_to_save());
}

#[test]
fn input_combinations_never_corrupt_the_committed_look() {
    let mut s = session();
    let g = shows(&try_on(&mut s, 2, 0))[0].0;
    s.completed(g, ShowOutcome::Applied, 100);
    s.input(I::Commit, 200);
    let after_commit = s.committed().clone();
    s.input(I::Discard, 200); // B on the same frame as A: nothing left to discard
    s.input(I::Commit, 200); // a second A: nothing to commit
    s.input(I::PeekDown, 200);
    s.input(I::PeekUp, 200);
    assert_eq!(s.committed(), &after_commit);
    assert!(wears(s.committed(), 2));
}

#[test]
fn menu_closed_restores_and_is_idempotent() {
    let mut s = session();
    let g = shows(&try_on(&mut s, 2, 0))[0].0;
    s.completed(g, ShowOutcome::Applied, 100);
    let c = s.input(I::Interrupt(Interrupt::MenuClosed), 200);
    assert_eq!(shows(&c), vec![(2, vec![1, 4])]);
    for _ in 0..3 {
        assert!(s.input(I::Interrupt(Interrupt::MenuClosed), 210).is_empty()); // the restore is already on its way
    }
    s.completed(2, ShowOutcome::Applied, 300);
    assert!(s.input(I::Interrupt(Interrupt::MenuClosed), 310).is_empty());
    assert!(s.safe_to_save());
}

#[test]
fn saving_waits_for_the_restore_and_blocks_new_previews() {
    let mut s = session().for_host(0);
    s.input(I::Hover(p(2)), 0);
    let applied = shows(&s.tick(0))[0].0;
    s.completed(applied, ShowOutcome::Applied, 1);
    s.input(I::Hover(p(3)), 2);
    let pending = shows(&s.tick(2))[0].0;
    let (gate, restore) = s.request_save(&[p(2), p(4)], 3);
    assert_eq!(gate, Err(SaveWait::NotReady));
    let [(reset, items)]: [_; 1] = shows(&restore).try_into().unwrap();
    assert_eq!(items, [1, 4]);
    s.completed(reset, ShowOutcome::Applied, 4);
    let original = [p(1), p(4)];
    assert_eq!(s.request_save(&original, 5).0, Err(SaveWait::NotReady));
    s.completed(pending, ShowOutcome::Cancelled, 6);
    s.input(I::Hover(p(5)), 7);
    assert_eq!(s.request_save(&original, 8).0, Ok(look(&[1, 4])));
    assert!(s.tick(9).is_empty());
    assert_eq!(s.committed(), &look(&[1, 4]));
}

#[test]
fn cancellation_while_loading_then_a_newer_hover_ignores_the_stale_completion() {
    let mut s = session();
    let g1 = shows(&try_on(&mut s, 2, 0))[0].0;
    s.input(I::Hover(p(3)), 50);
    let c = s.tick(50 + DEBOUNCE_MS);
    assert_eq!(cancels(&c), vec![g1]);
    let g2 = shows(&c)[0].0;
    assert_eq!(shows(&c)[0].1, vec![3, 4]);
    // The cancelled request ends as Cancelled, twice (duplicate), plus a completion nobody asked for.
    assert!(s.completed(g1, ShowOutcome::Cancelled, 300).is_empty());
    assert!(s.completed(g1, ShowOutcome::Cancelled, 300).is_empty());
    assert!(s.completed(999, ShowOutcome::Applied, 300).is_empty());
    assert_eq!(s.status(), S::Loading(p(3)));
    s.completed(g2, ShowOutcome::Applied, 400);
    assert_eq!(s.status(), S::Previewing(p(3)));
}

#[test]
fn an_old_request_that_finishes_after_a_newer_one_never_becomes_the_believed_look() {
    let mut s = session();
    let g1 = shows(&try_on(&mut s, 2, 0))[0].0;
    s.input(I::Hover(p(3)), 50);
    let g2 = shows(&s.tick(50 + DEBOUNCE_MS))[0].0;
    // Out of order: the newer finishes first, then the older one lands on top of it.
    assert!(s.completed(g2, ShowOutcome::Applied, 300).is_empty());
    assert_eq!(s.status(), S::Previewing(p(3)));
    let c = s.completed(g1, ShowOutcome::Applied, 310);
    // What is worn is no longer known, so the wanted look is shown again by a fresh request.
    assert_eq!(shows(&c), vec![(g2 + 1, vec![3, 4])]);
    assert_eq!(s.status(), S::Loading(p(3)));
    s.completed(g2 + 1, ShowOutcome::Applied, 400);
    assert_eq!(s.status(), S::Previewing(p(3)));
}

#[test]
fn previewing_is_not_claimed_while_a_newer_request_is_in_flight() {
    let mut s = session();
    s.input(I::Hover(p(2)), 0);
    let C::Show { generation, .. } = s.tick(DEBOUNCE_MS)[0].clone() else { panic!() };
    s.completed(generation, ShowOutcome::Applied, 130);
    assert_eq!(s.status(), S::Previewing(p(2)));
    s.input(I::Discard, 200);
    s.input(I::Hover(p(2)), 200);
    s.tick(200 + DEBOUNCE_MS);
    assert_ne!(s.status(), S::Previewing(p(2)), "claims Previewing with a request in flight");
}

#[test]
fn an_old_request_that_finishes_before_the_newer_one_is_harmless() {
    let mut s = session();
    let g1 = shows(&try_on(&mut s, 2, 0))[0].0;
    s.input(I::Hover(p(3)), 50);
    let g2 = shows(&s.tick(50 + DEBOUNCE_MS))[0].0;
    assert!(s.completed(g1, ShowOutcome::Applied, 300).is_empty()); // not believed: the newer one is still coming
    assert_eq!(s.status(), S::Loading(p(3)));
    assert!(s.completed(g2, ShowOutcome::Applied, 400).is_empty());
    assert_eq!(s.status(), S::Previewing(p(3)));
}

#[test]
fn a_failed_preview_puts_the_committed_look_back_and_is_not_retried_until_the_hover_leaves() {
    let mut s = session();
    let g = shows(&try_on(&mut s, 2, 0))[0].0;
    let c = s.completed(g, ShowOutcome::Failed, 500);
    assert_eq!(s.status(), S::Failed(p(2)));
    assert_eq!(shows(&c), vec![(g + 1, vec![1, 4])]);
    s.completed(g + 1, ShowOutcome::Applied, 600);
    // Still hovering the same card: no retry.
    assert!(s.input(I::Hover(p(2)), 700).is_empty() && s.tick(2000).is_empty());
    // After the hover has left, trying again is allowed.
    s.input(I::HoverEnd, 3000);
    s.tick(3000 + DEBOUNCE_MS);
    assert_eq!(s.preview_piece(), None);
    s.input(I::Hover(p(2)), 4000);
    assert_eq!(shows(&s.tick(4000 + DEBOUNCE_MS)).len(), 1);
}

#[test]
fn a_restore_that_keeps_failing_gives_up_after_the_limit() {
    let mut s = session();
    let g = shows(&try_on(&mut s, 2, 0))[0].0;
    s.completed(g, ShowOutcome::Applied, 100);
    let c = s.input(I::Discard, 200);
    let mut generation = shows(&c)[0].0;
    let mut tries = 1;
    loop {
        let c = s.completed(generation, ShowOutcome::Failed, 300);
        match shows(&c).first() {
            Some((g, _)) => {
                generation = *g;
                tries += 1;
            }
            None => break,
        }
        assert!(tries <= RESTORE_TRIES + 1, "must stop");
    }
    assert_eq!(tries, RESTORE_TRIES);
    assert_eq!(s.status(), S::RestoreFailed);
    assert!(!s.safe_to_save());
    // A new committed look (or a resume) starts fresh.
    let c = s.set_committed(look(&[1, 5]));
    assert_eq!(shows(&c).len(), 1);
}

#[test]
fn set_committed_drops_the_preview_and_follows_the_new_look() {
    let mut s = session();
    let g = shows(&try_on(&mut s, 2, 0))[0].0;
    s.completed(g, ShowOutcome::Applied, 100);
    let c = s.set_committed(look(&[1, 5]));
    assert_eq!(shows(&c), vec![(2, vec![1, 5])]);
    assert_eq!(s.preview_piece(), None);
}

#[test]
fn a_stuck_restore_is_retried_by_b_or_closing_the_menu() {
    for retry in [I::Discard, I::Interrupt(Interrupt::MenuClosed)] {
        let mut s = session();
        let g = shows(&try_on(&mut s, 2, 0))[0].0;
        s.completed(g, ShowOutcome::Applied, 100);
        let c = s.input(I::Discard, 200);
        let mut generation = shows(&c)[0].0;
        while let Some((g, _)) = shows(&s.completed(generation, ShowOutcome::Failed, 300)).first().cloned() {
            generation = g;
        }
        assert_eq!(s.status(), S::RestoreFailed);
        assert_eq!(shows(&s.input(retry.clone(), 400)).len(), 1, "{retry:?}");
    }
}

fn verify_fully(s: &mut TryOn, mut t: u64) -> u64 {
    // Two clean audits in a row, QUIET_MS apart; returns the time after.
    for i in 0..2 {
        t += if i == 0 { GRACE_MS } else { QUIET_MS };
        let g = shows(&s.tick(t))[0].0;
        t += 10;
        s.completed(g, ShowOutcome::Clean, t);
    }
    t
}

#[test]
fn a_request_given_up_on_that_lands_after_verification_makes_the_session_uncertain_again() {
    let mut s = session();
    let g1 = shows(&try_on(&mut s, 2, 0))[0].0;
    // The watchdog gives up on it (the host never answered).
    let t = DEBOUNCE_MS + cac_core::tryon::FLIGHT_TIMEOUT_MS + 1;
    let c = s.tick(t);
    assert_eq!(cancels(&c), vec![g1], "the abandoned request is cancelled if it still can be");
    let t = verify_fully(&mut s, t);
    assert!(s.safe_to_save());
    // Its real completion arrives now: the piece may be on the character. News, not a duplicate.
    s.completed(g1, ShowOutcome::Applied, t + 5);
    assert!(!s.safe_to_save());
    assert_eq!(s.status(), S::Verifying);
}

#[test]
fn pressing_b_fast_does_not_keep_resetting_the_verification() {
    let (mut s, mut t) = uncertain_session();
    let mut verified = false;
    for _ in 0..40 {
        t += 300;
        let mut cmds = s.input(I::Discard, t); // B every 300 ms, faster than the quiet time
        cmds.extend(s.tick(t));
        for c in cmds {
            if let C::Show { generation, .. } = c {
                s.completed(generation, ShowOutcome::Clean, t + 5);
            }
        }
        if s.safe_to_save() {
            verified = true;
            break;
        }
    }
    assert!(verified, "B spam livelocked verification");
}

#[test]
fn huge_times_do_not_overflow() {
    let (mut s, _) = uncertain_session();
    let big = u64::MAX - 10;
    s.completed(1, ShowOutcome::Failed, big);
    s.input(I::Hover(p(3)), big);
    s.tick(big);
    s.tick(u64::MAX);
    s.completed(99, ShowOutcome::Applied, u64::MAX);
}

#[test]
fn an_audit_issued_before_the_uncertainty_does_not_count() {
    let mut s = session();
    let g1 = shows(&try_on(&mut s, 2, 0))[0].0;
    s.input(I::Discard, 150); // restore request g2 (to the committed look) while g1 is still going
    let g2 = g1 + 1;
    // g1 comes back uncertain; g2 was issued before that and reports Clean: it must not count as an audit.
    s.completed(g1, ShowOutcome::Uncertain, 200);
    s.completed(g2, ShowOutcome::Clean, 210);
    assert!(!s.safe_to_save());
    let t = verify_fully(&mut s, 210);
    assert!(t > 210 && s.safe_to_save());
}

#[test]
fn the_save_barrier_catches_a_character_that_differs_from_the_committed_look() {
    let mut s = session();
    let (gate, c) = s.request_save(&[p(1), p(4), p(0x999)], 0);
    assert_eq!(gate, Ok(look(&[1, 4])));
    assert!(c.is_empty(), "body pieces the catalog does not know are not compared");
    let (gate, _) = s.request_save(&[p(1), p(2), p(4), p(0x999)], 10);
    assert_eq!(gate, Err(SaveWait::Mismatch), "a piece landed late");
    assert!(!s.safe_to_save());
    let mut s = session();
    assert_eq!(s.request_save(&[p(4)], 0).0, Err(SaveWait::Mismatch), "a missing piece is a difference too");
}

#[test]
fn a_late_result_blocks_the_next_snapshot_until_verified() {
    let mut s = session();
    let g = shows(&try_on(&mut s, 2, 0))[0].0;
    s.input(I::Interrupt(Interrupt::Loading), 200);
    for (generation, _) in shows(&s.input(I::Resume, 300)) {
        s.completed(generation, ShowOutcome::Applied, 400);
    }
    let (gate, _) = s.request_save(&[p(1), p(4)], 500);
    assert_eq!(gate, Ok(look(&[1, 4])));
    s.completed(g, ShowOutcome::Applied, 30_010);
    assert_eq!(s.request_save(&[p(1), p(4)], 30_011).0, Err(SaveWait::NotReady));
    assert!(!s.safe_to_save());
}
