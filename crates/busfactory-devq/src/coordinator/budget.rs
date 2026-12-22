#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) enum Phase {
    Follow,
    Dispatch,
    Expire,
    Gc,
    Removals,
    Prepull,
    Membership,
    Sweep,
    Cleanup,
    Watch,
}

impl Phase {
    pub(super) const DEFERRABLE: [Phase; 8] = [
        Phase::Expire,
        Phase::Gc,
        Phase::Removals,
        Phase::Prepull,
        Phase::Membership,
        Phase::Sweep,
        Phase::Cleanup,
        Phase::Watch,
    ];
}

pub(super) fn oldest_deferred_first(last_ran: &[(Phase, u64)]) -> Vec<Phase> {
    let mut order = Phase::DEFERRABLE.to_vec();
    order.sort_by_key(|phase| {
        last_ran
            .iter()
            .find(|(ran, _)| ran == phase)
            .map(|(_, at)| *at + 1)
            .unwrap_or(0)
    });
    order
}

pub(super) fn slowest(timings: &[(Phase, u64)]) -> Option<(Phase, u64)> {
    timings.iter().copied().max_by_key(|(_, ms)| *ms)
}

pub(super) fn elapsed_ms(since: std::time::Instant) -> u64 {
    u64::try_from(since.elapsed().as_millis()).unwrap_or(u64::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deferred_phases_run_oldest_first_670() {
        let last_ran = [
            (Phase::Gc, 900),
            (Phase::Prepull, 100),
            (Phase::Removals, 500),
        ];
        let order = oldest_deferred_first(&last_ran);
        let never: Vec<Phase> = Phase::DEFERRABLE
            .into_iter()
            .filter(|p| !last_ran.iter().any(|(q, _)| q == p))
            .collect();
        assert_eq!(order[..never.len()], never[..]);
        assert_eq!(
            order[never.len()..],
            [Phase::Prepull, Phase::Removals, Phase::Gc]
        );
    }

    #[test]
    fn the_slowest_phase_is_named_670() {
        let timings = [(Phase::Gc, 40), (Phase::Prepull, 1_900), (Phase::Watch, 3)];
        assert_eq!(slowest(&timings), Some((Phase::Prepull, 1_900)));
        assert_eq!(slowest(&[]), None);
    }
}
