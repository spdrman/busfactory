#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limit {
    pub capacity: u64,
    pub spareable: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Holder {
    pub want: Vec<u64>,
    pub hard_end: Option<i64>,
    pub expected_end: Option<i64>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Start {
    pub at: i64,
    pub expected: i64,
    pub spare: Vec<u64>,
    pub waits_for: Vec<usize>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Boarding {
    Ends,
    Spare,
    Estimate { deadline: i64 },
}

pub fn hard_end(
    started_at: Option<i64>,
    placed_at: i64,
    start_timeout: i64,
    timeout: i64,
    margin: i64,
) -> i64 {
    started_at.unwrap_or(placed_at + start_timeout) + timeout + margin
}

fn fits(limits: &[Limit], used: &[u64], want: &[u64]) -> bool {
    limits
        .iter()
        .zip(used.iter().zip(want))
        .all(|(l, (u, w))| u.saturating_add(*w) <= l.capacity)
}

fn earliest_fit(
    limits: &[Limit],
    holders: &[Holder],
    want: &[u64],
    now: i64,
    end: impl Fn(&Holder) -> Option<i64>,
) -> Option<(i64, Vec<u64>, Vec<usize>)> {
    let mut used = vec![0u64; limits.len()];
    for h in holders {
        for (u, w) in used.iter_mut().zip(&h.want) {
            *u += w;
        }
    }
    let short: Vec<bool> = limits
        .iter()
        .zip(used.iter().zip(want))
        .map(|(l, (u, w))| u.saturating_add(*w) > l.capacity)
        .collect();
    if !short.iter().any(|s| *s) {
        return Some((now, used, Vec::new()));
    }
    let mut order: Vec<(i64, usize)> = holders
        .iter()
        .enumerate()
        .filter_map(|(i, h)| end(h).map(|e| (e.max(now), i)))
        .collect();
    order.sort();
    let mut left = Vec::new();
    let mut k = 0;
    while k < order.len() {
        let t = order[k].0;
        while k < order.len() && order[k].0 == t {
            let h = &holders[order[k].1];
            for (u, w) in used.iter_mut().zip(&h.want) {
                *u -= w;
            }
            if h.want.iter().zip(&short).any(|(w, s)| *s && *w > 0) {
                left.push(order[k].1);
            }
            k += 1;
        }
        if fits(limits, &used, want) {
            return Some((t, used, left));
        }
    }
    None
}

pub fn guaranteed_start(
    limits: &[Limit],
    holders: &[Holder],
    want: &[u64],
    now: i64,
) -> Option<Start> {
    let (at, used, waits_for) = earliest_fit(limits, holders, want, now, |h| h.hard_end)?;
    let expected = earliest_fit(limits, holders, want, now, |h| {
        match (h.expected_end, h.hard_end) {
            (Some(e), Some(d)) => Some(e.min(d)),
            (e, d) => e.or(d),
        }
    })
    .map_or(at, |f| f.0.min(at));
    let spare = limits
        .iter()
        .zip(used.iter().zip(want))
        .map(|(l, (u, w))| {
            if *w > 0 && !l.spareable {
                0
            } else {
                l.capacity.saturating_sub(u + w)
            }
        })
        .collect();
    Some(Start {
        at,
        expected,
        spare,
        waits_for,
    })
}

pub fn boarding(
    start: i64,
    spare: &mut [u64],
    want: &[u64],
    hard_end: i64,
    estimate_end: Option<i64>,
    margin: i64,
) -> Option<Boarding> {
    if hard_end <= start {
        return Some(Boarding::Ends);
    }
    if want.iter().zip(spare.iter()).all(|(w, s)| w <= s) {
        for (s, w) in spare.iter_mut().zip(want) {
            *s -= w;
        }
        return Some(Boarding::Spare);
    }
    match estimate_end {
        Some(e) if e + margin <= start => Some(Boarding::Estimate {
            deadline: start - margin,
        }),
        _ => None,
    }
}

pub fn choose_bus(options: &[(usize, Start)], current: Option<usize>, gain: i64) -> Option<usize> {
    let best = options.iter().min_by_key(|(b, s)| (s.expected, s.at, *b))?;
    let held = current.and_then(|c| options.iter().find(|(b, _)| *b == c));
    match held {
        Some((b, s)) if best.1.at + gain > s.at => Some(*b),
        _ => Some(best.0),
    }
}
