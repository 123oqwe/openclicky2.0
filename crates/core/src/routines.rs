//! The desktop scheduler and CLI daemon supply the clock and enqueue due tasks.

use chrono::{DateTime, Datelike, Duration, Local, TimeZone, Weekday};

use crate::error::{Error, Reason, Result};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Schedule {
    Interval {
        minutes: u32,
    },
    Weekly {
        days: Vec<Weekday>,
        hour: u8,
        minute: u8,
    },
    Daily {
        hour: u8,
        minute: u8,
    },
}

fn parse_day(s: &str) -> Option<Weekday> {
    Some(match s.trim().to_lowercase().as_str() {
        "mon" | "monday" | "周一" => Weekday::Mon,
        "tue" | "tuesday" | "周二" => Weekday::Tue,
        "wed" | "wednesday" | "周三" => Weekday::Wed,
        "thu" | "thursday" | "周四" => Weekday::Thu,
        "fri" | "friday" | "周五" => Weekday::Fri,
        "sat" | "saturday" | "周六" => Weekday::Sat,
        "sun" | "sunday" | "周日" | "周天" => Weekday::Sun,
        _ => return None,
    })
}

fn parse_hhmm(s: &str) -> Option<(u8, u8)> {
    let (h, m) = s.trim().split_once(':')?;
    let h: u8 = h.parse().ok()?;
    let m: u8 = m.parse().ok()?;
    if h > 23 || m > 59 {
        return None;
    }
    Some((h, m))
}

pub fn parse(spec: &str) -> Result<Schedule> {
    let s = spec.trim().to_lowercase();
    if let Some(rest) = s.strip_prefix("every ") {
        let parts: Vec<&str> = rest.split_whitespace().collect();
        if parts.len() == 2 {
            if let Ok(n) = parts[0].parse::<u32>() {
                let unit = parts[1].trim_end_matches('s');
                let minutes = match unit {
                    "minute" => n,
                    "hour" => n * 60,
                    _ => {
                        return Err(Error::BadRequest(Reason::new(
                            "只支持分钟或小时",
                            "only minutes or hours are supported",
                        )))
                    }
                };
                if minutes == 0 {
                    return Err(Error::BadRequest(Reason::new(
                        "间隔必须大于 0",
                        "the interval has to be greater than 0",
                    )));
                }
                return Ok(Schedule::Interval { minutes });
            }
        }
    }
    if let Some(rest) = s.strip_prefix("every ") {
        if let Some((days, time)) = rest.split_once(" at ") {
            let days: Vec<Weekday> = days
                .split(',')
                .map(|d| {
                    parse_day(d).ok_or_else(|| {
                        Error::BadRequest(Reason::arg("不认识的星期：{}", "unknown weekday: {}", d))
                    })
                })
                .collect::<Result<Vec<_>>>()?;
            let (h, m) = parse_hhmm(time).ok_or_else(|| {
                Error::BadRequest(Reason::new(
                    "时间要写成 HH:MM",
                    "the time has to be written as HH:MM",
                ))
            })?;
            return Ok(Schedule::Weekly {
                days,
                hour: h,
                minute: m,
            });
        }
    }
    if let Some(time) = s.strip_prefix("daily at ") {
        let (h, m) = parse_hhmm(time).ok_or_else(|| {
            Error::BadRequest(Reason::new(
                "时间要写成 HH:MM",
                "the time has to be written as HH:MM",
            ))
        })?;
        return Ok(Schedule::Daily { hour: h, minute: m });
    }
    Err(Error::BadRequest(Reason::arg(
        "看不懂的时间表：{}",
        "cannot read this schedule: {}",
        spec,
    )))
}

/// A fresh routine id. Here rather than in the caller so the format lives in one
/// place: the desktop shell and the CLI both create rows.
pub fn new_id() -> String {
    uuid::Uuid::new_v4().to_string()
}

pub fn next_run(schedule: &Schedule, after: DateTime<Local>) -> DateTime<Local> {
    match schedule {
        Schedule::Interval { minutes } => after + Duration::minutes(*minutes as i64),
        Schedule::Daily { hour, minute } => {
            let mut candidate = Local
                .with_ymd_and_hms(
                    after.year(),
                    after.month(),
                    after.day(),
                    *hour as u32,
                    *minute as u32,
                    0,
                )
                .single()
                .unwrap_or(after);
            if candidate <= after {
                candidate += Duration::days(1);
            }
            candidate
        }
        Schedule::Weekly { days, hour, minute } => {
            for d in 0..8 {
                let day = after + Duration::days(d);
                if !days.contains(&day.weekday()) {
                    continue;
                }
                let candidate = Local
                    .with_ymd_and_hms(
                        day.year(),
                        day.month(),
                        day.day(),
                        *hour as u32,
                        *minute as u32,
                        0,
                    )
                    .single()
                    .unwrap_or(after);
                if candidate > after {
                    return candidate;
                }
            }
            after + Duration::days(7)
        }
    }
}

/// List due routines without claiming their slots.
pub fn due_now(
    store: &crate::store::Store,
    now: DateTime<Local>,
    online: bool,
    awake: bool,
    budget_ok: bool,
) -> Result<Vec<crate::store::RoutineRow>> {
    let mut due = Vec::new();
    for routine in store.routines()? {
        let Ok(schedule) = parse(&routine.schedule) else {
            // An unreadable schedule is not a reason to stop the scheduler; the row
            // stays put and the next `routines` command reports it.
            continue;
        };
        let _ = &schedule;
        if decide(&routine, now, online, awake, budget_ok) == RoutineDecision::RunNow {
            due.push(routine);
        }
    }
    Ok(due)
}

/// Return the tasks queued in one scheduler pass.
/// For an external queue, claim before invoking the callback. The built-in
/// runner can insert its task in the same transaction as the claim.
pub fn tick(
    store: &crate::store::Store,
    now: DateTime<Local>,
    online: bool,
    awake: bool,
    budget_ok: bool,
    enqueue: &dyn Fn(&str) -> Result<String>,
) -> Result<Vec<(crate::store::RoutineRow, String)>> {
    let mut fired = Vec::new();
    let dispatch = |routine: &crate::store::RoutineRow| {
        let Some(written) = claim(store, routine, now)? else {
            return Ok(None);
        };
        match enqueue(&routine.task_template) {
            Ok(task_id) => Ok(Some(task_id)),
            // A full queue consumes the slot without adding a strike.
            Err(Error::QueueFull) => Ok(None),
            Err(e) => {
                let recorded = mark_failed(store, routine, &e.user_message());
                store.release_claim(
                    &routine.id,
                    written,
                    routine.next_run_at,
                    routine.run_count,
                )?;
                recorded?;
                Ok(None)
            }
        }
    };
    let collect = |row, id| fired.push((row, id));
    tick_into(store, now, online, awake, budget_ok, &dispatch, collect)?;
    Ok(fired)
}

/// Keep earlier enqueues available to the caller if a later dispatch fails.
pub(crate) fn tick_into(
    store: &crate::store::Store,
    now: DateTime<Local>,
    online: bool,
    awake: bool,
    budget_ok: bool,
    dispatch: &dyn Fn(&crate::store::RoutineRow) -> Result<Option<String>>,
    mut fired: impl FnMut(crate::store::RoutineRow, String),
) -> Result<()> {
    for routine in due_now(store, now, online, awake, budget_ok)? {
        if let Some(task_id) = dispatch(&routine)? {
            fired(routine, task_id);
        }
    }
    Ok(())
}

pub(crate) fn next_slot(
    routine: &crate::store::RoutineRow,
    now: DateTime<Local>,
) -> DateTime<chrono::Utc> {
    parse(&routine.schedule)
        .map(|s| next_run(&s, now))
        .unwrap_or_else(|_| now + Duration::days(1))
        .with_timezone(&chrono::Utc)
}

/// Return the next run time written by this claim, or `None` if the slot changed.
pub fn claim(
    store: &crate::store::Store,
    routine: &crate::store::RoutineRow,
    now: DateTime<Local>,
) -> Result<Option<chrono::DateTime<chrono::Utc>>> {
    let next = next_slot(routine, now);
    let won = store.claim_routine(
        &routine.id,
        routine.next_run_at,
        next,
        routine.run_count + 1,
    )?;
    Ok(if won { Some(next) } else { None })
}

/// Bring a paused routine back.
///
/// `decide` pauses after three consecutive failures, and nothing cleared that counter
/// except a successful run — which cannot happen while paused. A routine that failed
/// three times was therefore dead, with no way back from the CLI.
///
/// Resuming clears the streak, enables the row and makes it due now, so the next tick
/// picks it up. It does not change the schedule: the user asked for "try again", not
/// "run differently".
pub fn resume(store: &crate::store::Store, id: &str) -> Result<crate::store::RoutineRow> {
    let routine = store
        .routines()?
        .into_iter()
        .find(|r| r.id == id)
        .ok_or_else(|| Error::BadRequest(format!("no routine with id {id}").into()))?;
    store.resume_routine(id)?;
    Ok(routine)
}

/// Move a routine to its next slot and count the run.
pub fn mark_ran(
    store: &crate::store::Store,
    routine: &crate::store::RoutineRow,
    now: DateTime<Local>,
) -> Result<()> {
    let next = parse(&routine.schedule)
        .map(|s| next_run(&s, now))
        .unwrap_or_else(|_| now + Duration::days(1));
    store.advance_routine(
        &routine.id,
        next.with_timezone(&chrono::Utc),
        routine.run_count + 1,
    )
}

/// Clear the failure streak when a task completes.
pub fn mark_succeeded(
    store: &crate::store::Store,
    routine: &crate::store::RoutineRow,
) -> Result<()> {
    record_outcome(store, routine, crate::agent::TaskState::Completed, "")?;
    Ok(())
}

/// A run that failed counts towards the three-strike pause.
pub fn mark_failed(
    store: &crate::store::Store,
    routine: &crate::store::RoutineRow,
    why: &str,
) -> Result<()> {
    record_outcome(store, routine, crate::agent::TaskState::Failed, why)?;
    Ok(())
}

/// How a task state affects its routine's failure streak.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunOutcome {
    Succeeded,
    Failed,
    /// Keep the failure streak and last result unchanged.
    Neutral,
}

/// Classify a task state for both schedulers.
pub fn outcome_of(state: crate::agent::TaskState) -> RunOutcome {
    use crate::agent::TaskState as S;
    match state {
        S::Completed | S::CompletedUnverified => RunOutcome::Succeeded,
        S::Failed => RunOutcome::Failed,
        S::WaitingUser | S::WaitingApproval | S::Paused | S::Canceled | S::Queued | S::Running => {
            RunOutcome::Neutral
        }
    }
}

/// Apply the task's outcome. A canceled task is terminal but neutral.
fn record_outcome(
    store: &crate::store::Store,
    routine: &crate::store::RoutineRow,
    state: crate::agent::TaskState,
    why: &str,
) -> Result<RunOutcome> {
    let outcome = outcome_of(state);
    store.apply_routine_outcome(&routine.id, outcome, why)?;
    Ok(outcome)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RoutineDecision {
    RunNow,
    Skip,
    Wait(String),
    Pause(String),
}

/// Decide what to do with a routine at `now`.
pub fn decide(
    routine: &crate::store::RoutineRow,
    now: DateTime<Local>,
    online: bool,
    awake: bool,
    budget_ok: bool,
) -> RoutineDecision {
    if !routine.enabled {
        return RoutineDecision::Skip;
    }
    if routine.failures >= 3 {
        return RoutineDecision::Pause("连续三次失败，已暂停".into());
    }
    if !awake {
        return RoutineDecision::Wait("电脑还没醒".into());
    }
    if !online {
        return RoutineDecision::Wait("等网络恢复".into());
    }
    if !budget_ok {
        return RoutineDecision::Wait("额度用完".into());
    }
    match routine.next_run_at {
        Some(next) if next.with_timezone(&Local) <= now => RoutineDecision::RunNow,
        None => RoutineDecision::RunNow,
        _ => RoutineDecision::Skip,
    }
}

/// After a wake-up, at most one missed run is caught up (SRC-PRD L4).
pub fn catch_up_once(schedule: &Schedule, now: DateTime<Local>) -> DateTime<Local> {
    next_run(schedule, now)
}

/// The row a new routine becomes, from the two things a person types.
///
/// The CLI built this inline and the window needs the same row, so the guards live
/// here: three failures of a routine with an empty goal is what the scheduler does
/// with one, and finding out a day later is worse than being told now (#57).
pub fn draft(
    spec: &str,
    goal: &str,
    name: Option<&str>,
    now: DateTime<Local>,
) -> Result<crate::store::RoutineRow> {
    let goal = goal.trim();
    if goal.is_empty() {
        return Err(crate::error::Error::BadRequest(crate::error::Reason::new(
            "定时任务的目标不能为空",
            "a routine needs a goal",
        )));
    }
    let schedule = parse(spec)?;
    let name = match name.map(str::trim) {
        Some(name) if !name.is_empty() => name.to_string(),
        _ => goal.chars().take(24).collect::<String>().trim().to_string(),
    };
    Ok(crate::store::RoutineRow {
        id: new_id(),
        name,
        schedule: spec.trim().to_string(),
        enabled: true,
        next_run_at: Some(next_run(&schedule, now).with_timezone(&chrono::Utc)),
        run_count: 0,
        failures: 0,
        last_result: None,
        task_template: goal.to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mem() -> crate::store::Store {
        crate::store::Store::open_memory().unwrap()
    }

    /// A routine whose next run is already behind `now`, so a tick sees it as due.
    #[test]
    fn a_draft_names_itself_and_gets_a_next_run() {
        let now = chrono::Local::now();
        let row = draft("every 2 hours", "把下载目录按日期整理", None, now).unwrap();
        assert!(row.name.starts_with("把下载目录按日期整理"), "{}", row.name);
        assert!(row.next_run_at.is_some());
        assert!(row.enabled);
        assert_eq!(row.task_template, "把下载目录按日期整理");
    }

    #[test]
    fn a_named_draft_keeps_its_name() {
        let row = draft(
            "daily at 09:00",
            "看今天的邮件",
            Some("早间邮件"),
            chrono::Local::now(),
        )
        .unwrap();
        assert_eq!(row.name, "早间邮件");
    }

    #[test]
    fn an_empty_goal_or_a_bad_spec_is_refused() {
        let now = chrono::Local::now();
        assert!(draft("every 2 hours", "   ", None, now).is_err());
        assert!(draft("whenever it feels right", "看邮件", None, now).is_err());
    }

    fn due_row(id: &str, now: DateTime<Local>) -> crate::store::RoutineRow {
        crate::store::RoutineRow {
            id: id.to_string(),
            name: id.to_string(),
            schedule: "every 30 minutes".into(),
            enabled: true,
            next_run_at: Some((now - Duration::minutes(1)).with_timezone(&chrono::Utc)),
            run_count: 0,
            failures: 0,
            last_result: None,
            task_template: "summarise".into(),
        }
    }

    fn at(y: i32, mo: u32, d: u32, h: u32, mi: u32) -> DateTime<Local> {
        Local.with_ymd_and_hms(y, mo, d, h, mi, 0).single().unwrap()
    }

    #[test]
    fn parses_interval() {
        assert_eq!(
            parse("every 30 minutes").unwrap(),
            Schedule::Interval { minutes: 30 }
        );
        assert_eq!(
            parse("every 2 hours").unwrap(),
            Schedule::Interval { minutes: 120 }
        );
    }

    #[test]
    fn parses_weekly_and_daily() {
        assert_eq!(
            parse("every monday,thursday at 17:00").unwrap(),
            Schedule::Weekly {
                days: vec![Weekday::Mon, Weekday::Thu],
                hour: 17,
                minute: 0
            }
        );
        assert_eq!(
            parse("daily at 09:30").unwrap(),
            Schedule::Daily {
                hour: 9,
                minute: 30
            }
        );
    }

    #[test]
    fn rejects_garbage() {
        assert!(parse("whenever i feel like it").is_err());
        assert!(parse("daily at 25:00").is_err());
    }

    #[test]
    fn daily_next_run_rolls_to_tomorrow() {
        let s = Schedule::Daily { hour: 9, minute: 0 };
        let now = at(2026, 11, 23, 10, 0);
        assert_eq!(next_run(&s, now), at(2026, 11, 24, 9, 0));
    }

    #[test]
    fn weekly_picks_the_next_matching_day() {
        let s = Schedule::Weekly {
            days: vec![Weekday::Mon],
            hour: 9,
            minute: 0,
        };
        // 2026-11-23 is a Monday.
        let now = at(2026, 11, 23, 10, 0);
        assert_eq!(next_run(&s, now), at(2026, 11, 30, 9, 0));
    }

    fn store_with_due(
        schedule: &str,
        next: DateTime<Local>,
    ) -> (crate::store::Store, crate::store::RoutineRow) {
        let store = crate::store::Store::open_memory().unwrap();
        let row = crate::store::RoutineRow {
            id: "r1".into(),
            name: "inbox".into(),
            schedule: schedule.into(),
            enabled: true,
            next_run_at: Some(next.with_timezone(&chrono::Utc)),
            run_count: 0,
            failures: 0,
            last_result: None,
            task_template: "check inbox".into(),
        };
        store.upsert_routine(&row).unwrap();
        (store, row)
    }

    #[test]
    fn a_due_routine_fires_once_and_not_twice() {
        let now = at(2026, 11, 30, 10, 0);
        let (store, row) = store_with_due("daily at 09:00", at(2026, 11, 30, 9, 0));

        let first = due_now(&store, now, true, true, true).unwrap();
        assert_eq!(first.len(), 1, "a routine whose slot has passed is due");

        // Firing is two-phase: nothing moved yet, so a second read still sees it.
        let again = due_now(&store, now, true, true, true).unwrap();
        assert_eq!(again.len(), 1);

        mark_ran(&store, &row, now).unwrap();
        let after = due_now(&store, now, true, true, true).unwrap();
        assert!(
            after.is_empty(),
            "a routine that just ran must not run again in the same minute"
        );
        let stored = store.routines().unwrap();
        assert_eq!(stored[0].run_count, 1);
        assert_eq!(
            stored[0].next_run_at,
            Some(at(2026, 12, 1, 9, 0).with_timezone(&chrono::Utc)),
            "the next slot is tomorrow's, not the one that just passed"
        );
    }

    #[test]
    fn a_failure_keeps_the_reason_for_whoever_reads_it() {
        // `routine list` shows last_result, so the reason a routine stopped has to
        // survive the round trip through the store rather than living only in the
        // daemon's memory.
        let (store, row) = store_with_due("daily at 09:00", at(2026, 11, 30, 9, 0));
        mark_failed(&store, &row, "provider said 401").unwrap();
        let after = store.routines().unwrap();
        assert_eq!(
            after[0].last_result.as_deref(),
            Some("provider said 401"),
            "the reason is what makes a paused routine diagnosable"
        );
    }

    #[test]
    fn only_a_finished_run_clears_the_failures_before_it() {
        let now = at(2026, 11, 30, 10, 0);
        let (store, row) = store_with_due("daily at 09:00", at(2026, 11, 30, 9, 0));

        mark_failed(&store, &row, "第一次").unwrap();
        let after_one = store.routines().unwrap();
        mark_failed(&store, &after_one[0], "第二次").unwrap();
        let after_two = store.routines().unwrap();
        assert_eq!(after_two[0].failures, 2);

        // Queuing the next run must not clear the streak: a task waiting for approval
        // has not succeeded at anything.
        mark_ran(&store, &after_two[0], now).unwrap();
        let after_enqueue = store.routines().unwrap();
        assert_eq!(
            after_enqueue[0].failures, 2,
            "being scheduled again is not a success"
        );

        mark_succeeded(&store, &after_enqueue[0]).unwrap();
        let after_success = store.routines().unwrap();
        assert_eq!(
            after_success[0].failures, 0,
            "one finished run must clear the streak, or the pause counts failures that are not consecutive"
        );
        assert_eq!(
            decide(&after_success[0], now, true, true, true),
            RoutineDecision::Skip,
            "and the routine must not be one bad minute from being paused"
        );
    }

    #[test]
    fn every_stored_task_state_has_one_outcome() {
        use crate::agent::TaskState as S;
        assert_eq!(outcome_of(S::Completed), RunOutcome::Succeeded);
        assert_eq!(outcome_of(S::CompletedUnverified), RunOutcome::Succeeded);
        assert_eq!(outcome_of(S::Failed), RunOutcome::Failed);
        for state in [
            S::Queued,
            S::Running,
            S::WaitingUser,
            S::WaitingApproval,
            S::Paused,
            S::Canceled,
        ] {
            assert_eq!(
                outcome_of(state),
                RunOutcome::Neutral,
                "{state:?} is neither a success nor a failure"
            );
        }
        // The strings a persisted row carries are the ones to classify from: the
        // desktop watcher matched `done` and `cancelled`, and neither is one of them.
        for state in [
            S::Queued,
            S::Running,
            S::WaitingUser,
            S::WaitingApproval,
            S::Completed,
            S::CompletedUnverified,
            S::Failed,
            S::Paused,
            S::Canceled,
        ] {
            let parsed = S::parse(state.as_str()).unwrap();
            assert_eq!(outcome_of(parsed), outcome_of(state), "{state:?}");
        }
    }

    #[test]
    fn a_successful_completion_clears_the_streak_and_a_waiting_turn_adds_no_strike() {
        use crate::agent::TaskState as S;

        let (store, row) = store_with_due("daily at 09:00", at(2026, 11, 30, 9, 0));
        mark_failed(&store, &row, "第一次").unwrap();
        let after_one = store.routines().unwrap();
        assert_eq!(
            record_outcome(&store, &after_one[0], S::Failed, "第二次").unwrap(),
            RunOutcome::Failed
        );
        let after_two = store.routines().unwrap();
        assert_eq!(after_two[0].failures, 2);
        assert_eq!(after_two[0].last_result.as_deref(), Some("第二次"));

        for state in [
            S::Queued,
            S::Running,
            S::WaitingUser,
            S::WaitingApproval,
            S::Canceled,
            S::Paused,
        ] {
            assert_eq!(
                record_outcome(&store, &after_two[0], state, state.as_str()).unwrap(),
                RunOutcome::Neutral,
                "{state:?}"
            );
            let stored = store.routines().unwrap();
            assert_eq!(stored[0].failures, 2, "{state:?}");
            assert_eq!(
                stored[0].last_result.as_deref(),
                Some("第二次"),
                "{state:?}"
            );
        }

        assert_eq!(
            record_outcome(&store, &after_two[0], S::Completed, "ok").unwrap(),
            RunOutcome::Succeeded
        );
        assert_eq!(
            store.routines().unwrap()[0].failures,
            0,
            "a completed run clears the streak"
        );
    }

    #[test]
    fn the_third_failure_blocks_an_already_read_claim() {
        let now = at(2026, 11, 30, 9, 0);
        let (store, row) = store_with_due("daily at 09:00", now);
        for why in ["one", "two", "three"] {
            mark_failed(&store, &row, why).unwrap();
        }
        let stored = &store.routines().unwrap()[0];
        assert_eq!(stored.failures, 3);
        assert_eq!(stored.last_result.as_deref(), Some("three"));
        assert!(claim(&store, &row, now).unwrap().is_none());
        assert_eq!(store.routines().unwrap()[0], *stored);
    }

    #[test]
    fn each_completion_clears_the_current_streak_without_restoring_an_old_reason() {
        use crate::agent::TaskState as S;
        let (store, row) = store_with_due("daily at 09:00", at(2026, 11, 30, 9, 0));
        for state in [S::Completed, S::CompletedUnverified] {
            store
                .set_routine_failures(&row.id, 1, Some("last failure"))
                .unwrap();
            assert_eq!(store.routines().unwrap()[0].failures, 1);
            record_outcome(&store, &row, state, "finished").unwrap();
            let after = &store.routines().unwrap()[0];
            assert_eq!(after.failures, 0, "{state:?}");
            assert_eq!(after.last_result.as_deref(), Some("last failure"));
        }
    }

    #[test]
    fn a_tick_creates_one_task_per_due_routine_and_moves_the_clock() {
        let store = mem();
        let now = Local::now();
        store.upsert_routine(&due_row("r1", now)).unwrap();

        let created = std::cell::RefCell::new(Vec::new());
        let fired = tick(&store, now, true, true, true, &|goal: &str| {
            created.borrow_mut().push(goal.to_string());
            Ok("task-1".to_string())
        })
        .unwrap();

        assert_eq!(
            created.into_inner(),
            vec!["summarise".to_string()],
            "one task for one due routine"
        );
        assert_eq!(fired.len(), 1);
        assert_eq!(fired[0].1, "task-1", "the caller gets the id it must watch");
        assert_eq!(
            store.routines().unwrap()[0].run_count,
            1,
            "counted once the task exists"
        );

        let again = tick(&store, now, true, true, true, &|_| Ok("task-2".to_string())).unwrap();
        assert!(
            again.is_empty(),
            "a routine that already ran this slot is not due"
        );
    }

    #[test]
    fn a_later_claim_error_keeps_the_task_already_enqueued() {
        let store = mem();
        let now = at(2026, 11, 30, 10, 0);
        let first = due_row("r1", now);
        store.upsert_routine(&first).unwrap();
        store.upsert_routine(&due_row("r2", now)).unwrap();
        let enqueue = |routine: &crate::store::RoutineRow| {
            assert!(claim(&store, routine, now)?.is_some());
            store.drop_table_for_test("routines").unwrap();
            Ok(Some("task-1".to_string()))
        };

        let mut fired = Vec::new();
        let collect = |row, id| fired.push((row, id));
        let result = tick_into(&store, now, true, true, true, &enqueue, collect);

        assert!(matches!(result, Err(Error::Store(_))));
        assert_eq!(fired, vec![(first, "task-1".to_string())]);
    }

    #[test]
    fn a_full_queue_spends_the_slot_without_counting_a_failure() {
        let store = mem();
        let now = Local::now();
        store.upsert_routine(&due_row("r1", now)).unwrap();

        let fired = tick(&store, now, true, true, true, &|_| Err(Error::QueueFull)).unwrap();
        assert!(fired.is_empty(), "nothing was created, so nothing fired");

        let after = store.routines().unwrap();
        // The slot is spent: the claim has to happen before the enqueue, or two
        // schedulers both read the same due row and both create a task. Spending one
        // slot on a full queue is the cheaper of the two mistakes.
        assert_eq!(after[0].run_count, 1, "the claim moved the clock");
        assert_eq!(
            after[0].failures, 0,
            "a busy queue is not a failure, so it must not feed the three-strike pause"
        );
    }

    #[test]
    fn disabling_keeps_the_schedule_and_the_streak() {
        let store = mem();
        let now = Local::now();
        let mut row = due_row("r1", now);
        row.failures = 1;
        store.upsert_routine(&row).unwrap();
        let before = store.routines().unwrap().remove(0);

        assert!(store.set_routine_enabled("r1", false).unwrap());

        let after = store.routines().unwrap().remove(0);
        assert!(!after.enabled);
        assert_eq!(
            after.schedule, before.schedule,
            "pausing is not rescheduling"
        );
        assert_eq!(
            after.next_run_at, before.next_run_at,
            "the slot it owes is unchanged"
        );
        assert_eq!(
            after.failures, before.failures,
            "pausing is not a verdict on the run"
        );
        assert!(
            !store.set_routine_enabled("nope", false).unwrap(),
            "an unknown id says so"
        );
    }

    #[test]
    fn a_row_paused_between_the_read_and_the_claim_is_not_claimed() {
        let store = mem();
        let now = Local::now();
        store.upsert_routine(&due_row("r1", now)).unwrap();
        // The tick reads this snapshot, `routine pause` lands, and only then does the
        // claim run. The snapshot still says enabled, so the claim has to ask the row.
        let seen = store.routines().unwrap().remove(0);
        assert!(seen.enabled, "the snapshot the tick is holding");
        store.set_routine_enabled("r1", false).unwrap();

        assert!(
            claim(&store, &seen, now).unwrap().is_none(),
            "a routine paused after the read must not be claimed"
        );
        let after = store.routines().unwrap().remove(0);
        assert_eq!(after.run_count, 0, "and its slot is untouched");
    }

    #[test]
    fn a_failed_enqueue_gives_the_slot_back() {
        let store = mem();
        let now = Local::now();
        store.upsert_routine(&due_row("r1", now)).unwrap();
        let before = store.routines().unwrap().remove(0);

        // Not QueueFull: a transient refusal to create the task. The run did not happen,
        // so the slot must not be spent, or the routine silently skips it.
        let fired = tick(&store, now, true, true, true, &|_| {
            Err(Error::State("store is busy".into()))
        })
        .unwrap();
        assert!(fired.is_empty(), "nothing was created");

        let after = store.routines().unwrap().remove(0);
        assert_eq!(after.run_count, before.run_count, "the slot came back");
        assert_eq!(after.next_run_at, before.next_run_at);
        assert_eq!(after.failures, 1, "but the failure is still counted");

        // And the next tick tries again rather than waiting for the following slot.
        let again = tick(&store, now, true, true, true, &|_| Ok("t1".to_string())).unwrap();
        assert_eq!(again.len(), 1, "the retry enqueues");
    }

    #[test]
    fn a_paused_routine_can_be_brought_back() {
        let store = mem();
        let now = Local::now();
        let mut row = due_row("r1", now);
        row.failures = 3;
        store.upsert_routine(&row).unwrap();

        // Three strikes and `decide` pauses it forever: nothing but a successful run
        // cleared the counter, and a paused routine never runs.
        let seen = store.routines().unwrap().remove(0);
        assert!(matches!(
            decide(&seen, now, true, true, true),
            RoutineDecision::Pause(_)
        ));

        resume(&store, "r1").unwrap();

        let after = store.routines().unwrap().remove(0);
        assert_eq!(after.failures, 0, "the streak is cleared");
        assert!(after.enabled, "and the row is switched back on");
        // "Due on the next tick": the clock the tick uses is later than the one
        // resume wrote, which is exactly why it reads as due there.
        assert!(matches!(
            decide(&after, Local::now(), true, true, true),
            RoutineDecision::RunNow
        ));
        assert!(
            resume(&store, "nope").is_err(),
            "an unknown id has to say so rather than silently do nothing"
        );
    }

    #[test]
    fn two_dispatchers_reading_one_due_row_enqueue_it_once() {
        // Both schedulers claim before inserting. The desktop used to call
        // `due_now` + `create` + `mark_ran`, so a window and a daemon could each read
        // the same due row and enqueue the same slot twice.
        let now = at(2026, 11, 30, 10, 0);
        let (store, _row) = store_with_due("daily at 09:00", at(2026, 11, 30, 9, 0));
        let enqueued = std::cell::Cell::new(0u32);
        let enqueue = |_: &str| -> crate::Result<String> {
            enqueued.set(enqueued.get() + 1);
            Ok(format!("task-{}", enqueued.get()))
        };

        let first = tick(&store, now, true, true, true, &|goal| {
            let task_id = enqueue(goal)?;
            let second = tick(&store, now, true, true, true, &enqueue)?;
            assert!(second.is_empty(), "the slot is already claimed");
            Ok(task_id)
        })
        .unwrap();
        assert_eq!(first.len(), 1, "the due row fires for the first dispatcher");
        assert_eq!(first[0].1, "task-1");
        assert_eq!(enqueued.get(), 1, "one slot, one enqueue");
    }

    #[test]
    fn only_one_caller_can_claim_a_slot() {
        let store = mem();
        let now = Local::now();
        store.upsert_routine(&due_row("r1", now)).unwrap();
        let seen = store.routines().unwrap().remove(0);

        assert!(
            claim(&store, &seen, now).unwrap().is_some(),
            "the first caller wins"
        );
        // The second caller still holds the row it read a moment ago: same id, same
        // next_run_at. That is exactly the desktop-plus-daemon case.
        assert!(
            claim(&store, &seen, now).unwrap().is_none(),
            "the second caller must lose, or both create a task for one slot"
        );
        assert_eq!(
            store.routines().unwrap()[0].run_count,
            1,
            "one slot, one run counted"
        );
    }

    #[test]
    fn ids_are_unique_and_not_empty() {
        let a = new_id();
        let b = new_id();
        assert!(
            !a.is_empty(),
            "a routine with no id cannot be removed later"
        );
        assert_ne!(
            a, b,
            "two routines created in the same second must not collide"
        );
    }

    #[test]
    fn recording_an_outcome_does_not_rewind_the_schedule() {
        // The row handed to mark_succeeded is the snapshot read before the run, so any
        // whole-row write would restore the slot that run consumed and lose the count.
        let now = at(2026, 11, 30, 10, 0);
        let (store, row) = store_with_due("daily at 09:00", at(2026, 11, 30, 9, 0));

        mark_ran(&store, &row, now).unwrap();
        let after_run = store.routines().unwrap();
        mark_succeeded(&store, &row).unwrap();
        let after_outcome = store.routines().unwrap();

        assert_eq!(
            after_outcome[0].next_run_at, after_run[0].next_run_at,
            "reporting the outcome must not restore the slot the run consumed"
        );
        assert_eq!(after_outcome[0].run_count, 1, "the count survives too");
        assert!(
            due_now(&store, now, true, true, true).unwrap().is_empty(),
            "and the routine is not due again on the next tick"
        );
    }

    #[test]
    fn a_disabled_or_exhausted_routine_never_becomes_due() {
        let now = at(2026, 11, 30, 10, 0);
        let (store, mut row) = store_with_due("daily at 09:00", at(2026, 11, 30, 9, 0));
        row.enabled = false;
        store.upsert_routine(&row).unwrap();
        assert!(due_now(&store, now, true, true, true).unwrap().is_empty());

        row.enabled = true;
        row.failures = 3;
        store.upsert_routine(&row).unwrap();
        assert!(
            due_now(&store, now, true, true, true).unwrap().is_empty(),
            "three failures in a row pause a routine"
        );
    }

    #[test]
    fn wakes_up_only_when_conditions_are_met() {
        let mut r = crate::store::RoutineRow {
            id: "r1".into(),
            name: "inbox".into(),
            schedule: "daily at 09:00".into(),
            enabled: true,
            next_run_at: Some(at(2026, 11, 23, 9, 0).with_timezone(&chrono::Utc)),
            run_count: 0,
            failures: 0,
            last_result: None,
            task_template: "check inbox".into(),
        };
        let now = at(2026, 11, 23, 10, 0);
        assert_eq!(
            decide(&r, now, false, true, true),
            RoutineDecision::Wait("等网络恢复".into())
        );
        assert_eq!(
            decide(&r, now, true, false, true),
            RoutineDecision::Wait("电脑还没醒".into())
        );
        assert_eq!(
            decide(&r, now, true, true, false),
            RoutineDecision::Wait("额度用完".into())
        );
        assert_eq!(decide(&r, now, true, true, true), RoutineDecision::RunNow);
        r.failures = 3;
        assert!(matches!(
            decide(&r, now, true, true, true),
            RoutineDecision::Pause(_)
        ));
    }
}
