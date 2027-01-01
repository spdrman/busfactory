use busfactory_depot_core::pin::{
    boarding, choose_bus, guaranteed_start, hard_end, Boarding, Holder, Start,
};

const MARGIN: i64 = 180;

fn limits(cpu: u64, heavy: u64) -> Vec<u64> {
    vec![cpu, heavy]
}

fn holder(cpu: u64, heavy: u64, end: Option<i64>) -> Holder {
    Holder {
        want: vec![cpu, heavy],
        hard_end: end,
        expected_end: None,
    }
}

#[test]
fn the_guaranteed_start_is_the_first_hard_end_at_which_every_limit_fits_979() {
    let holders = [
        holder(8, 1, Some(500)),
        holder(4, 0, Some(900)),
        holder(4, 2, Some(700)),
    ];
    let s = guaranteed_start(&limits(16, 3), &holders, &[12, 2], 0).unwrap();
    assert_eq!(s.at, 700);
    assert_eq!(s.waits_for, vec![0, 2]);
}

#[test]
fn a_want_that_fits_now_starts_now_979() {
    let s = guaranteed_start(&limits(16, 3), &[holder(4, 0, Some(900))], &[8, 1], 40).unwrap();
    assert_eq!(s.at, 40);
    assert_eq!(s.spare, vec![4, 2]);
}

#[test]
fn room_that_never_comes_back_makes_the_start_unbounded_979() {
    let held_for_good = [holder(8, 0, None)];
    assert_eq!(
        guaranteed_start(&limits(16, 3), &held_for_good, &[12, 0], 0),
        None
    );
    assert_eq!(guaranteed_start(&limits(14, 3), &[], &[15, 0], 0), None);
}

#[test]
fn a_holder_that_has_not_started_counts_from_its_placement_plus_the_start_timeout_979() {
    let end = hard_end(None, 100, 600, 1800, MARGIN);
    assert_eq!(end, 100 + 600 + 1800 + MARGIN);
    assert_eq!(
        hard_end(Some(50), 100, 600, 1800, MARGIN),
        50 + 1800 + MARGIN
    );
    let pulling = [holder(8, 0, Some(end))];
    let a = guaranteed_start(&limits(16, 3), &pulling, &[12, 0], 100).unwrap();
    let b = guaranteed_start(&limits(16, 3), &pulling, &[12, 0], 400).unwrap();
    assert_eq!(a.at, end);
    assert_eq!(b.at, end);
}

#[test]
fn the_spare_is_taken_by_a_spare_boarding_and_not_by_one_that_ends_before_the_start_979() {
    let holders = [holder(10, 0, Some(1000))];
    let s = guaranteed_start(&limits(16, 3), &holders, &[12, 0], 0).unwrap();
    assert_eq!(s.spare, vec![4, 3]);
    let mut spare = s.spare.clone();
    assert_eq!(
        boarding(s.at, &mut spare, &[3, 0], 5000, None, MARGIN),
        Some(Boarding::Spare)
    );
    assert_eq!(spare, vec![1, 3]);
    assert_eq!(
        boarding(s.at, &mut spare, &[8, 0], 900, None, MARGIN),
        Some(Boarding::Ends)
    );
    assert_eq!(spare, vec![1, 3]);
    assert_eq!(
        boarding(s.at, &mut spare, &[2, 0], 5000, None, MARGIN),
        None
    );
}

#[test]
fn a_heavy_slot_left_over_at_the_start_is_spare_and_boards_under_the_spare_rule_979() {
    let holders = [holder(4, 1, Some(1000)), holder(4, 1, Some(1000))];
    let s = guaranteed_start(&limits(32, 3), &holders, &[4, 2], 0).unwrap();
    assert_eq!(s.spare, vec![28, 1]);
    let mut spare = s.spare.clone();
    assert_eq!(
        boarding(s.at, &mut spare, &[2, 1], 9000, None, MARGIN),
        Some(Boarding::Spare)
    );
    assert_eq!(
        boarding(s.at, &mut spare, &[2, 1], 9000, None, MARGIN),
        None
    );
}

#[test]
fn an_estimate_that_ends_before_the_start_boards_with_a_deadline_979() {
    let mut spare = vec![0, 0];
    let got = boarding(2000, &mut spare, &[4, 0], 9000, Some(1700), MARGIN);
    assert_eq!(
        got,
        Some(Boarding::Estimate {
            deadline: 2000 - MARGIN
        })
    );
    assert_eq!(
        boarding(2000, &mut spare, &[4, 0], 9000, Some(1900), MARGIN),
        None
    );
}

fn start(at: i64, expected: i64) -> Start {
    Start {
        at,
        expected,
        spare: vec![],
        waits_for: vec![],
    }
}

#[test]
fn a_pin_moves_only_when_another_bus_is_earlier_by_at_least_the_gain_979() {
    let options = [(0, start(1000, 1000)), (1, start(700, 700))];
    assert_eq!(choose_bus(&options, Some(0), 300), Some(1));
    assert_eq!(choose_bus(&options, Some(0), 301), Some(0));
    assert_eq!(choose_bus(&options, None, 300), Some(1));
    assert_eq!(choose_bus(&[], None, 0), None);
}

#[test]
fn the_earliest_expected_start_wins_then_the_earliest_guarantee_979() {
    let options = [
        (0, start(900, 500)),
        (1, start(800, 500)),
        (2, start(100, 600)),
    ];
    assert_eq!(choose_bus(&options, None, 0), Some(1));
}

struct Rng(u64);

impl Rng {
    fn below(&mut self, n: u64) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0 % n
    }
}

#[test]
fn accepted_boardings_never_move_the_start_later_and_the_head_fits_at_it_979() {
    let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
    for _ in 0..10_000 {
        let limits = limits(8 + rng.below(40), 1 + rng.below(4));
        let mut holders: Vec<Holder> = (0..rng.below(7))
            .map(|_| {
                holder(
                    rng.below(9),
                    rng.below(2),
                    Some(100 + rng.below(5000) as i64),
                )
            })
            .collect();
        let want = [1 + rng.below(limits[0]), rng.below(limits[1] + 1)];
        let Some(first) = guaranteed_start(&limits, &holders, &want, 0) else {
            continue;
        };
        let mut spare = first.spare.clone();
        for _ in 0..rng.below(8) {
            let w = [1 + rng.below(6), rng.below(2)];
            let end = MARGIN + 1 + rng.below(9000) as i64;
            let estimate = Some(rng.below(9000) as i64);
            let used: Vec<u64> = (0..2)
                .map(|d| holders.iter().map(|h| h.want[d]).sum())
                .collect();
            if (0..2).any(|d| used[d] + w[d] > limits[d]) {
                continue;
            }
            let Some(how) = boarding(first.at, &mut spare, &w, end, estimate, MARGIN) else {
                continue;
            };
            let hard = match how {
                Boarding::Estimate { deadline } => end.min(deadline),
                _ => end,
            };
            holders.push(holder(w[0], w[1], Some(hard)));
            let now = guaranteed_start(&limits, &holders, &want, 0).unwrap();
            assert!(
                now.at <= first.at,
                "boarding moved the start from {} to {}",
                first.at,
                now.at
            );
        }
        let at_start: Vec<Holder> = holders
            .iter()
            .filter(|h| h.hard_end.map_or(true, |e| e > first.at))
            .cloned()
            .collect();
        for d in 0..2 {
            let used: u64 = at_start.iter().map(|h| h.want[d]).sum();
            assert!(used + want[d] <= limits[d]);
        }
    }
}
