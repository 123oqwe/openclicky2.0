//! Usage metering and the local budget guard (ADR-0010).
//!
//! Rules live in `rules()` and are asserted by a table-driven test. Metering is
//! written through a single entry point so a task can never be charged twice
//! (INV-D2).

use chrono::{DateTime, Datelike, Local, TimeZone, Utc};
use std::sync::Arc;

use crate::clock::SystemClock;
use crate::config::Weights;
use crate::error::Result;
use crate::ports::Clock;
use crate::store::{Store, UsageRow};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UsageKind {
    Voice,
    Dictation,
    AgentStep,
    AgentTask,
}

impl UsageOutcome {
    /// The word the ledger uses. Stored on the row's `meta_json` so a cancelled turn is
    /// distinguishable from a completed one that happened to cost nothing.
    pub fn as_str(self) -> &'static str {
        match self {
            UsageOutcome::Completed => "completed",
            UsageOutcome::Cancelled => "cancelled",
            UsageOutcome::Denied => "denied",
            UsageOutcome::Onboarding => "onboarding",
        }
    }
}

impl UsageKind {
    pub fn as_str(self) -> &'static str {
        match self {
            UsageKind::Voice => "voice",
            UsageKind::Dictation => "dictation",
            UsageKind::AgentStep => "agent_step",
            UsageKind::AgentTask => "agent_task",
        }
    }
}

/// Why the action ended. The §4.8 waiver table keys on this and on elapsed time
/// together; without it the cancel, deny and onboarding rows cannot be decided
/// at all, which is why they had no carrier.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum UsageOutcome {
    #[default]
    Completed,
    Cancelled,
    Denied,
    Onboarding,
}

#[derive(Debug, Clone)]
pub struct MeterInput {
    pub kind: UsageKind,
    /// What the provider said the call cost, when it said anything. Recorded on the row
    /// so a cheap answer and an expensive one stop looking identical.
    pub tokens: Option<(u32, u32)>,
    pub task_id: Option<String>,
    pub session_id: Option<String>,
    /// Which step of the task this charge is for, when it is one.
    ///
    /// The charge lands before the step record, so a crash in between used to buy the
    /// same turn again on the retry (#37). Charges that are not per-step, a voice ask
    /// or a dictation, leave it `None` and the unique index ignores those rows.
    pub step: Option<u32>,
    pub started_at: DateTime<Utc>,
    pub now: DateTime<Utc>,
    pub outcome: UsageOutcome,
    /// True when the task already consumed its one task-level charge (long task rule).
    pub task_already_charged: bool,
}

impl MeterInput {
    pub fn simple(kind: UsageKind, now: DateTime<Utc>) -> Self {
        Self {
            kind,
            task_id: None,
            session_id: None,
            step: None,
            started_at: now,
            now,
            outcome: UsageOutcome::Completed,
            task_already_charged: false,
            tokens: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct BudgetState {
    pub daily_used: f64,
    pub daily_limit: f64,
    pub monthly_used: f64,
    pub monthly_limit: f64,
    pub percent: f64,
    pub blocked: bool,
    pub warned: bool,
}

pub struct UsageMeter {
    store: Arc<Store>,
    clock: Arc<dyn Clock>,
    weights: Weights,
    daily_limit: f64,
    monthly_limit: f64,
}

impl UsageMeter {
    pub fn new(
        store: Arc<Store>,
        clock: Arc<dyn Clock>,
        weights: Weights,
        daily: f64,
        monthly: f64,
    ) -> Self {
        Self {
            store,
            clock,
            weights,
            daily_limit: daily,
            monthly_limit: monthly,
        }
    }

    pub fn with_system_clock(
        store: Arc<Store>,
        weights: Weights,
        daily: f64,
        monthly: f64,
    ) -> Self {
        Self::new(store, Arc::new(SystemClock), weights, daily, monthly)
    }

    /// Units for one action, before waiver rules.
    pub fn units_for(&self, kind: UsageKind) -> f64 {
        match kind {
            UsageKind::Voice => self.weights.voice,
            UsageKind::Dictation => self.weights.dictation,
            UsageKind::AgentStep => self.weights.agent_step,
            UsageKind::AgentTask => self.weights.agent_step.max(1.0),
        }
    }

    /// Waiver rules: 10 second cancel, long task continuation, approvals.
    pub fn is_waived(&self, input: &MeterInput) -> bool {
        let elapsed_ms = input
            .now
            .signed_duration_since(input.started_at)
            .num_milliseconds();
        if matches!(
            input.outcome,
            UsageOutcome::Denied | UsageOutcome::Onboarding
        ) {
            return true;
        }
        match input.kind {
            // H3: stopped within 10s costs nothing; a long task keeps one charge.
            UsageKind::AgentTask => (0..10_000).contains(&elapsed_ms) || input.task_already_charged,
            // A spoken question abandoned inside 3s produced no answer to pay for.
            UsageKind::Voice => {
                input.outcome == UsageOutcome::Cancelled && (0..3_000).contains(&elapsed_ms)
            }
            // Every step is metered. A long task still charges once for the
            // task itself; waivering every step past 20 minutes removed the
            // only ceiling on a runaway task.
            UsageKind::AgentStep | UsageKind::Dictation => false,
        }
    }

    /// Pure computation: how many units this action costs, and whether it is
    /// waived. Callers that write inside a transaction use this directly.
    pub fn quote(&self, input: &MeterInput) -> (f64, bool) {
        let waived = self.is_waived(input);
        let units = if waived {
            0.0
        } else {
            self.units_for(input.kind)
        };
        (units, waived)
    }

    /// Compute and persist in one step (standalone actions such as agent steps).
    pub fn meter(&self, input: &MeterInput) -> Result<f64> {
        let (units, row) = self.charge_row(input);
        self.store.insert_usage(&row)?;
        Ok(units)
    }

    /// The charge, without writing it. A caller with its own transaction takes the row
    /// instead — a task step, whose record belongs beside the charge (#38).
    pub fn charge_row(&self, input: &MeterInput) -> (f64, UsageRow) {
        let (units, waived) = self.quote(input);
        let row = UsageRow {
            kind: input.kind.as_str().to_string(),
            units: if waived {
                self.units_for(input.kind)
            } else {
                units
            },
            task_id: input.task_id.clone(),
            session_id: input.session_id.clone(),
            waived,
            created_at: input.now,
            meta_json: token_meta(input.tokens),
            step: input.step.map(|s| s as i64),
        };
        (units, row)
    }

    /// Record a turn the user stopped. The waiver rules decide the units — an abandoned
    /// spoken question is free inside three seconds and charged after that — because that
    /// decision already lives here. What this adds is the row: "I press again to save
    /// money" used to mean the provider billed part of a stream and the ledger said
    /// nothing at all.
    pub fn record_cancelled(
        &self,
        store: &Store,
        kind: UsageKind,
        session_id: &str,
        started_at: DateTime<Utc>,
        now: DateTime<Utc>,
    ) -> Result<f64> {
        self.record_cancelled_with(store, kind, session_id, started_at, now, None)
    }

    /// A cancelled turn that still cost something: the answer was generated (and paid
    /// for) before the user stopped it, so its token count belongs on the row.
    pub fn record_cancelled_with(
        &self,
        store: &Store,
        kind: UsageKind,
        session_id: &str,
        started_at: DateTime<Utc>,
        now: DateTime<Utc>,
        tokens: Option<(u32, u32)>,
    ) -> Result<f64> {
        let input = MeterInput {
            kind,
            task_id: None,
            session_id: Some(session_id.to_string()),
            step: None,
            started_at,
            now,
            outcome: UsageOutcome::Cancelled,
            task_already_charged: false,
            tokens: None,
        };
        let (units, waived) = self.quote(&input);
        store.insert_usage(&UsageRow {
            kind: kind.as_str().to_string(),
            // A waived row keeps its nominal units and says it was waived, which is what
            // `meter` does: a zero here would read as "this kind costs nothing".
            units: if waived { self.units_for(kind) } else { units },
            task_id: None,
            session_id: Some(session_id.to_string()),
            waived,
            created_at: now,
            meta_json: Some(cancelled_meta(tokens)),
            step: None,
        })?;
        Ok(units)
    }

    pub fn state(&self, now: DateTime<Utc>) -> Result<BudgetState> {
        let (day_from, day_to) = day_bounds(now);
        let (month_from, month_to) = month_bounds(now);
        let daily_used = unpaid_units(&self.store.usage_between(day_from, day_to)?);
        let monthly_used = unpaid_units(&self.store.usage_between(month_from, month_to)?);
        let daily_limit = self.current_daily_limit(now);
        let percent = if daily_limit > 0.0 {
            (daily_used / daily_limit * 100.0).clamp(0.0, 999.0)
        } else {
            100.0
        };
        Ok(BudgetState {
            daily_used,
            daily_limit,
            monthly_used,
            monthly_limit: self.monthly_limit,
            percent,
            blocked: daily_used >= daily_limit || monthly_used >= self.monthly_limit,
            warned: percent >= 80.0,
        })
    }

    pub fn can_start(&self, now: DateTime<Utc>) -> Result<bool> {
        Ok(!self.state(now)?.blocked)
    }

    /// One-off +50% for today (budget guard equivalent of "reset for $10").
    ///
    /// Written to the ledger as a waived `grant` row rather than held in memory: the
    /// whole point of the button is "I still have work today", and a restart used to
    /// throw that away while the window kept saying the day could go on.
    pub fn grant_temporary(&self, now: DateTime<Utc>, pct: f64) -> Result<f64> {
        let extra = self.daily_limit * (pct / 100.0).max(0.0);
        let today = now.with_timezone(&Local).date_naive().to_string();
        self.store.insert_usage(&UsageRow {
            kind: GRANT_KIND.to_string(),
            units: extra,
            task_id: None,
            session_id: None,
            // A grant is not usage: `unpaid_units` must not count it against the budget
            // it just raised.
            waived: true,
            created_at: now,
            meta_json: Some(serde_json::json!({ "date": today, "pct": pct }).to_string()),
            step: None,
        })?;
        Ok(extra)
    }

    fn current_daily_limit(&self, now: DateTime<Utc>) -> f64 {
        // A window either side of the day, matched against the date the grant recorded.
        // `day_bounds` alone is not enough: on the autumn DST transition it ends at 23:00
        // local, so a grant taken in the last hour of the day vanished for that hour.
        let from = now - chrono::Duration::hours(30);
        let to = now + chrono::Duration::hours(30);
        let today = now.with_timezone(&Local).date_naive().to_string();
        let extra = self
            .store
            .usage_between(from, to)
            .map(|rows| {
                // The newest grant for the day wins, so pressing the button twice does
                // not stack the raise.
                rows.iter()
                    .filter(|r| r.kind == GRANT_KIND && grant_is_today(r, &today))
                    .max_by_key(|r| r.created_at)
                    .map(|r| r.units)
                    .unwrap_or(0.0)
            })
            // A ledger that cannot be read falls back to the base limit: an unreadable
            // raise is not a reason to unlock spending.
            .unwrap_or(0.0);
        self.daily_limit + extra
    }

    pub fn store(&self) -> &Arc<Store> {
        &self.store
    }

    pub fn clock(&self) -> &Arc<dyn Clock> {
        &self.clock
    }
}

/// A grant belongs to the local day it was written for, which the row records itself.
fn grant_is_today(row: &UsageRow, today: &str) -> bool {
    row.meta_json
        .as_deref()
        .and_then(|meta| serde_json::from_str::<serde_json::Value>(meta).ok())
        .and_then(|value| {
            value
                .get("date")
                .and_then(|d| d.as_str())
                .map(str::to_string)
        })
        .is_some_and(|date| date == today)
}

/// The cancelled row's meta: always says what happened, and carries the token count when
/// there is one.
fn cancelled_meta(tokens: Option<(u32, u32)>) -> String {
    let mut meta = serde_json::Map::new();
    meta.insert("outcome".into(), UsageOutcome::Cancelled.as_str().into());
    if let Some((input, output)) = tokens {
        if input > 0 || output > 0 {
            meta.insert("input_tokens".into(), input.into());
            meta.insert("output_tokens".into(), output.into());
        }
    }
    serde_json::Value::Object(meta).to_string()
}

/// `{"input_tokens": n, "output_tokens": m}`, or nothing when the provider reported none:
/// a zero object would claim the call was free.
fn token_meta(tokens: Option<(u32, u32)>) -> Option<String> {
    let (input, output) = tokens?;
    let mut meta = serde_json::Map::new();
    meta.insert("input_tokens".into(), input.into());
    meta.insert("output_tokens".into(), output.into());
    Some(serde_json::Value::Object(meta).to_string())
}

/// The ledger kind a temporary raise is written under.
pub const GRANT_KIND: &str = "grant";

/// Tokens the provider reported over these rows, as (input, output).
///
/// Only rows that recorded a count contribute: a provider that said nothing is not a
/// zero, and adding it as one would make "no answer" and "a free answer" look the same.
/// `None` means no row carried a count at all, so a silent provider is not a zero report.
pub fn token_report(rows: &[UsageRow]) -> Option<(u32, u32)> {
    let mut input = 0u64;
    let mut output = 0u64;
    let mut reported = false;
    for row in rows {
        let Some(meta) = row.meta_json.as_deref() else {
            continue;
        };
        let Ok(value) = serde_json::from_str::<serde_json::Value>(meta) else {
            continue;
        };
        if let Some(v) = value.get("input_tokens").and_then(|v| v.as_u64()) {
            input += v;
            reported = true;
        }
        if let Some(v) = value.get("output_tokens").and_then(|v| v.as_u64()) {
            output += v;
            reported = true;
        }
    }
    reported.then(|| {
        (
            input.min(u32::MAX as u64) as u32,
            output.min(u32::MAX as u64) as u32,
        )
    })
}

pub fn token_totals(rows: &[UsageRow]) -> (u32, u32) {
    token_report(rows).unwrap_or((0, 0))
}

pub fn unpaid_units(rows: &[UsageRow]) -> f64 {
    let total: f64 = rows.iter().filter(|r| !r.waived).map(|r| r.units).sum();
    if total == 0.0 {
        0.0
    } else {
        total
    }
}

pub fn day_bounds(now: DateTime<Utc>) -> (DateTime<Utc>, DateTime<Utc>) {
    let local = now.with_timezone(&Local);
    let start_local = Local
        .with_ymd_and_hms(local.year(), local.month(), local.day(), 0, 0, 0)
        .single()
        .unwrap_or(local);
    let start = start_local.with_timezone(&Utc);
    // Next local midnight, not start plus a day: on the autumn transition the local day is
    // 25 hours long, and a fixed interval drops its last hour from the budget and the count.
    let next = local.date_naive() + chrono::Days::new(1);
    let end_local = Local
        .with_ymd_and_hms(next.year(), next.month(), next.day(), 0, 0, 0)
        .single()
        .unwrap_or(start_local + chrono::Duration::days(1));
    (
        start,
        end_local.with_timezone(&Utc) - chrono::Duration::milliseconds(1),
    )
}

pub fn month_bounds(now: DateTime<Utc>) -> (DateTime<Utc>, DateTime<Utc>) {
    let local = now.with_timezone(&Local);
    let start_local = Local
        .with_ymd_and_hms(local.year(), local.month(), 1, 0, 0, 0)
        .single()
        .unwrap_or(local);
    let start = start_local.with_timezone(&Utc);
    let (ny, nm) = if local.month() == 12 {
        (local.year() + 1, 1)
    } else {
        (local.year(), local.month() + 1)
    };
    let next_local = Local
        .with_ymd_and_hms(ny, nm, 1, 0, 0, 0)
        .single()
        .unwrap_or(local);
    let next = next_local.with_timezone(&Utc);
    (start, next - chrono::Duration::milliseconds(1))
}

#[cfg(test)]
mod tests {

    #[test]
    fn a_cancelled_turn_writes_a_row_that_says_so() {
        // "Press again to save money" used to leave no trace: the provider billed part of
        // the stream and the ledger had nothing. The row is what makes that visible, and
        // the waiver rule that was already here decides the units.
        let (store, clock, m) = meter();
        let started = clock.now();
        let units = m
            .record_cancelled(
                &store,
                UsageKind::Voice,
                "s1",
                started,
                started + chrono::Duration::milliseconds(800),
            )
            .unwrap();
        assert_eq!(
            units, 0.0,
            "inside three seconds is free, but it is still a row"
        );

        let rows = store
            .usage_between(
                started - chrono::Duration::hours(1),
                started + chrono::Duration::hours(1),
            )
            .unwrap();
        assert_eq!(rows.len(), 1, "one row per cancelled turn");
        assert!(rows[0].waived);
        assert!(
            rows[0].units > 0.0,
            "waived keeps the nominal units, which is what `meter` writes: {}",
            rows[0].units
        );
        assert_eq!(rows[0].session_id.as_deref(), Some("s1"));
        assert!(
            rows[0]
                .meta_json
                .as_deref()
                .unwrap_or("")
                .contains("cancelled"),
            "the row has to say what happened: {:?}",
            rows[0].meta_json
        );

        let long = m
            .record_cancelled(
                &store,
                UsageKind::Voice,
                "s1",
                started,
                started + chrono::Duration::milliseconds(5_000),
            )
            .unwrap();
        assert!(
            long > 0.0,
            "five seconds in is not the free case, got {long}"
        );
    }
    use super::*;
    use crate::clock::TestClock;

    fn meter() -> (Arc<Store>, Arc<TestClock>, UsageMeter) {
        let store = Arc::new(Store::open_memory().unwrap());
        let clock = Arc::new(TestClock::new());
        let m = UsageMeter::new(
            store.clone(),
            clock.clone(),
            Weights::default(),
            10.0,
            100.0,
        );
        (store, clock, m)
    }

    fn voice_ended(outcome: UsageOutcome, elapsed_ms: i64) -> (f64, bool) {
        let (_s, clock, m) = meter();
        let now = clock.now();
        m.quote(&MeterInput {
            kind: UsageKind::Voice,
            task_id: None,
            session_id: None,
            step: None,
            started_at: now - chrono::Duration::milliseconds(elapsed_ms),
            now,
            outcome,
            task_already_charged: false,
            tokens: None,
        })
    }

    #[test]
    fn a_voice_ask_abandoned_inside_three_seconds_is_free() {
        assert_eq!(voice_ended(UsageOutcome::Cancelled, 1_200), (0.0, true));
    }

    #[test]
    fn a_voice_ask_abandoned_late_still_costs_its_unit() {
        assert_eq!(voice_ended(UsageOutcome::Cancelled, 9_000), (1.0, false));
    }

    #[test]
    fn a_denied_interaction_and_an_onboarding_demo_are_free() {
        assert_eq!(voice_ended(UsageOutcome::Denied, 30_000), (0.0, true));
        assert_eq!(voice_ended(UsageOutcome::Onboarding, 30_000), (0.0, true));
    }

    #[test]
    fn a_completed_voice_ask_is_never_free() {
        assert_eq!(voice_ended(UsageOutcome::Completed, 0), (1.0, false));
    }

    #[test]
    fn voice_costs_one_unit() {
        let (_s, clock, m) = meter();
        let u = m
            .meter(&MeterInput::simple(UsageKind::Voice, clock.now()))
            .unwrap();
        assert_eq!(u, 1.0);
    }

    #[test]
    fn task_stopped_within_ten_seconds_is_free() {
        let (store, clock, m) = meter();
        let started = clock.now();
        clock.advance_ms(8_000);
        let input = MeterInput {
            kind: UsageKind::AgentTask,
            task_id: Some("t1".into()),
            session_id: None,
            step: None,
            started_at: started,
            now: clock.now(),
            outcome: UsageOutcome::Completed,
            task_already_charged: false,
            tokens: None,
        };
        assert_eq!(m.meter(&input).unwrap(), 0.0);
        let rows = store
            .usage_between(
                started - chrono::Duration::hours(1),
                clock.now() + chrono::Duration::hours(1),
            )
            .unwrap();
        assert_eq!(rows.len(), 1);
        assert!(rows[0].waived);
        assert_eq!(unpaid_units(&rows), 0.0);
    }

    #[test]
    fn agent_steps_are_always_metered_even_after_twenty_minutes() {
        let (_s, clock, m) = meter();
        let started = clock.now();
        clock.advance_minutes(21);
        let input = MeterInput {
            kind: UsageKind::AgentStep,
            task_id: Some("t3".into()),
            session_id: None,
            step: None,
            started_at: started,
            now: clock.now(),
            outcome: UsageOutcome::Completed,
            task_already_charged: true,
            tokens: None,
        };
        assert!(m.meter(&input).unwrap() > 0.0);
    }

    #[test]
    fn long_running_task_is_charged_once() {
        let (_s, clock, m) = meter();
        let started = clock.now();
        clock.advance_minutes(30);
        let input = MeterInput {
            kind: UsageKind::AgentTask,
            task_id: Some("t2".into()),
            session_id: None,
            step: None,
            started_at: started,
            now: clock.now(),
            outcome: UsageOutcome::Completed,
            task_already_charged: true,
            tokens: None,
        };
        assert_eq!(m.meter(&input).unwrap(), 0.0);
    }

    #[test]
    fn budget_blocks_at_limit_and_warns_at_80_percent() {
        let (_s, clock, m) = meter();
        for _ in 0..8 {
            m.meter(&MeterInput::simple(UsageKind::Voice, clock.now()))
                .unwrap();
        }
        let s = m.state(clock.now()).unwrap();
        assert!(s.warned);
        assert!(!s.blocked);
        for _ in 0..2 {
            m.meter(&MeterInput::simple(UsageKind::Voice, clock.now()))
                .unwrap();
        }
        assert!(m.state(clock.now()).unwrap().blocked);
    }

    #[test]
    fn daily_reset_clears_usage() {
        let (_s, clock, m) = meter();
        m.meter(&MeterInput::simple(UsageKind::Voice, clock.now()))
            .unwrap();
        assert_eq!(m.state(clock.now()).unwrap().daily_used, 1.0);
        clock.advance_minutes(60 * 24);
        assert_eq!(m.state(clock.now()).unwrap().daily_used, 0.0);
    }

    #[test]
    fn temporary_grant_unblocks_today() {
        let (_s, clock, m) = meter();
        for _ in 0..10 {
            m.meter(&MeterInput::simple(UsageKind::Voice, clock.now()))
                .unwrap();
        }
        assert!(m.state(clock.now()).unwrap().blocked);
        m.grant_temporary(clock.now(), 50.0).unwrap();
        assert!(!m.state(clock.now()).unwrap().blocked);
    }

    #[test]
    fn a_reported_zero_is_a_row_and_not_a_silence() {
        let store = std::sync::Arc::new(Store::open_memory().unwrap());
        let clock = std::sync::Arc::new(TestClock::new());
        let m = UsageMeter::new(
            store.clone(),
            clock.clone(),
            Weights::default(),
            10.0,
            100.0,
        );
        let now = clock.now();
        let counted = MeterInput {
            kind: UsageKind::Voice,
            task_id: None,
            session_id: Some("s1".into()),
            step: None,
            started_at: now,
            now,
            outcome: UsageOutcome::Completed,
            task_already_charged: false,
            tokens: Some((0, 0)),
        };
        m.meter(&counted).unwrap();
        let rows = store
            .usage_between(
                now - chrono::Duration::hours(1),
                now + chrono::Duration::hours(1),
            )
            .unwrap();
        assert!(
            rows[0]
                .meta_json
                .as_deref()
                .unwrap_or("")
                .contains("input_tokens"),
            "a provider that reported zero said something: {:?}",
            rows[0].meta_json
        );
        assert_eq!(token_totals(&rows), (0, 0), "and it adds nothing");
    }

    #[test]
    fn the_token_total_only_adds_what_was_reported() {
        let store = std::sync::Arc::new(Store::open_memory().unwrap());
        let clock = std::sync::Arc::new(TestClock::new());
        let m = UsageMeter::new(
            store.clone(),
            clock.clone(),
            Weights::default(),
            10.0,
            100.0,
        );
        let now = clock.now();

        let priced = MeterInput {
            kind: UsageKind::Voice,
            task_id: None,
            session_id: Some("s1".into()),
            step: None,
            started_at: now,
            now,
            outcome: UsageOutcome::Completed,
            task_already_charged: false,
            tokens: Some((1_000, 250)),
        };
        m.meter(&priced).unwrap();
        // A provider that reported nothing contributes nothing, rather than a zero
        // that would make "no answer" and "a free answer" look the same.
        let silent = MeterInput {
            tokens: None,
            ..priced.clone()
        };
        m.meter(&silent).unwrap();

        let rows = store
            .usage_between(
                now - chrono::Duration::hours(1),
                now + chrono::Duration::hours(1),
            )
            .unwrap();
        assert_eq!(token_totals(&rows), (1_000, 250));
    }

    #[test]
    fn a_silent_provider_is_not_a_zero_token_report() {
        let store = std::sync::Arc::new(Store::open_memory().unwrap());
        let clock = std::sync::Arc::new(TestClock::new());
        let m = UsageMeter::new(
            store.clone(),
            clock.clone(),
            Weights::default(),
            10.0,
            100.0,
        );
        let now = clock.now();
        let priced = MeterInput {
            kind: UsageKind::Voice,
            task_id: None,
            session_id: Some("s1".into()),
            step: None,
            started_at: now,
            now,
            outcome: UsageOutcome::Completed,
            task_already_charged: false,
            tokens: Some((1_000, 250)),
        };
        let silent = MeterInput {
            tokens: None,
            ..priced.clone()
        };
        m.meter(&silent).unwrap();
        let rows = store
            .usage_between(
                now - chrono::Duration::hours(1),
                now + chrono::Duration::hours(1),
            )
            .unwrap();
        assert_eq!(token_report(&rows), None, "nothing reported is not a zero");

        m.meter(&priced).unwrap();
        let rows = store
            .usage_between(
                now - chrono::Duration::hours(1),
                now + chrono::Duration::hours(1),
            )
            .unwrap();
        assert_eq!(token_report(&rows), Some((1_000, 250)));
    }

    #[test]
    fn a_grant_survives_a_restart() {
        // The button exists for "I still have work today". Held in a Mutex it lasted as
        // long as the process, so a restart took the raise back without saying so.
        let (store, clock, m) = meter();
        for _ in 0..10 {
            m.meter(&MeterInput::simple(UsageKind::Voice, clock.now()))
                .unwrap();
        }
        assert!(m.state(clock.now()).unwrap().blocked);
        m.grant_temporary(clock.now(), 50.0).unwrap();

        // A new meter over the same ledger is what the next start looks like.
        let restarted = UsageMeter::new(
            store.clone(),
            clock.clone(),
            Weights::default(),
            10.0,
            100.0,
        );
        let state = restarted.state(clock.now()).unwrap();
        assert!(!state.blocked, "the raise is still there after a restart");
        assert_eq!(state.daily_limit, 15.0);
    }

    #[test]
    fn a_grant_does_not_stack_and_does_not_count_as_usage() {
        let (_s, clock, m) = meter();
        let before = m.state(clock.now()).unwrap().daily_used;
        m.grant_temporary(clock.now(), 50.0).unwrap();
        m.grant_temporary(clock.now(), 50.0).unwrap();
        let state = m.state(clock.now()).unwrap();
        assert_eq!(state.daily_limit, 15.0, "pressing twice does not stack");
        assert_eq!(
            state.daily_used, before,
            "a raise must not be counted against the budget it raised"
        );
    }

    #[test]
    fn a_grant_expires_with_the_day() {
        let (_s, clock, m) = meter();
        m.grant_temporary(clock.now(), 50.0).unwrap();
        assert_eq!(m.state(clock.now()).unwrap().daily_limit, 15.0);
        clock.advance_minutes(60 * 24);
        assert_eq!(
            m.state(clock.now()).unwrap().daily_limit,
            10.0,
            "yesterday's raise is not today's"
        );
    }
}
