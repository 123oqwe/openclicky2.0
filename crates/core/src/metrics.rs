//! Per-turn latency, recorded so "how slow is it" has a number instead of an opinion.
//!
//! `Timings` has been computed since the first ask path and never written anywhere:
//! `bump_metric` existed with no caller, so the only latency figure in the product was
//! the target written in a design document. Four summed samples make a mean readable
//! from the store without a new migration and without a second place to keep the day.
use crate::error::Result;
use crate::store::Store;

pub(crate) const TURN_COUNT: &str = "turn.count";
pub(crate) const CAPTURE_MS: &str = "turn.capture_ms";
pub(crate) const FIRST_DELTA_MS: &str = "turn.first_delta_ms";
pub(crate) const TOTAL_MS: &str = "turn.total_ms";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TurnSample {
    pub capture_ms: u64,
    pub first_delta_ms: u64,
    pub total_ms: u64,
}

pub(crate) fn record_turn(store: &Store, day: &str, sample: TurnSample) -> Result<()> {
    store.bump_metric(day, TURN_COUNT, 1.0)?;
    store.bump_metric(day, CAPTURE_MS, sample.capture_ms as f64)?;
    store.bump_metric(day, FIRST_DELTA_MS, sample.first_delta_ms as f64)?;
    store.bump_metric(day, TOTAL_MS, sample.total_ms as f64)?;
    Ok(())
}

/// Mean milliseconds for one of the sums, over the turns recorded that day.
#[cfg(test)]
pub(crate) fn mean(store: &Store, day: &str, name: &str) -> Result<Option<f64>> {
    let turns = store.metric(day, TURN_COUNT)?;
    if turns <= 0.0 {
        return Ok(None);
    }
    Ok(Some(store.metric(day, name)? / turns))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> TurnSample {
        TurnSample {
            capture_ms: 400,
            first_delta_ms: 900,
            total_ms: 2000,
        }
    }

    #[test]
    fn a_turn_leaves_four_samples_and_a_mean() {
        let store = Store::open_memory().unwrap();
        record_turn(&store, "2026-11-30", sample()).unwrap();
        record_turn(
            &store,
            "2026-11-30",
            TurnSample {
                capture_ms: 600,
                first_delta_ms: 1100,
                total_ms: 4000,
            },
        )
        .unwrap();

        assert_eq!(store.metric("2026-11-30", TURN_COUNT).unwrap(), 2.0);
        assert_eq!(
            mean(&store, "2026-11-30", FIRST_DELTA_MS).unwrap(),
            Some(1000.0)
        );
        assert_eq!(mean(&store, "2026-11-30", CAPTURE_MS).unwrap(), Some(500.0));
        assert_eq!(mean(&store, "2026-11-30", TOTAL_MS).unwrap(), Some(3000.0));
    }

    #[test]
    fn a_day_with_no_turns_has_no_mean_rather_than_zero() {
        let store = Store::open_memory().unwrap();
        assert_eq!(mean(&store, "2026-11-30", FIRST_DELTA_MS).unwrap(), None);
    }
}
