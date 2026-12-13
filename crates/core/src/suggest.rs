//! Interruption budget for suggestions and next-step chips (SRC-PRD M6, M9).
//!
//! The chips come from the task history: `chips` picks the completed requests worth
//! offering again, and the desktop shell asks for them under the task box. The budget
//! is what decides whether offering them at all is welcome.

use chrono::{DateTime, Datelike, Duration, NaiveDate, Timelike, Utc};

#[derive(Debug, Clone, Default, PartialEq)]
pub struct SuggestBudget {
    pub ignored_mornings: u32,
    pub paused_until: Option<NaiveDate>,
    pub pause_days: u32,
    pub ignored_chips: u32,
    pub chips_paused_until: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Decision {
    Show,
    Suppress(String),
}

pub fn decide_morning(
    budget: &SuggestBudget,
    now_local: DateTime<chrono::Local>,
    in_call: bool,
    focus_mode: bool,
) -> Decision {
    if now_local.hour() < 6 {
        return Decision::Suppress("6 点前不打扰".into());
    }
    if in_call || focus_mode {
        return Decision::Suppress("通话或专注模式".into());
    }
    if let Some(until) = budget.paused_until {
        if now_local.date_naive() < until {
            return Decision::Suppress("之前连续忽略，休息中".into());
        }
    }
    Decision::Show
}

/// Returns the new pause length in days (0 = no pause yet).
pub fn on_morning_ignored(budget: &mut SuggestBudget, today: NaiveDate) -> u32 {
    budget.ignored_mornings += 1;
    if budget.ignored_mornings >= 3 {
        let days = if budget.pause_days == 0 {
            1
        } else {
            (budget.pause_days * 2).min(7)
        };
        budget.pause_days = days;
        budget.paused_until = Some(today + Duration::days(days as i64));
        budget.ignored_mornings = 0;
        days
    } else {
        0
    }
}

pub fn on_morning_shown(budget: &mut SuggestBudget) {
    budget.ignored_mornings = 0;
}

pub fn decide_chips(budget: &SuggestBudget, now: DateTime<Utc>) -> Decision {
    match budget.chips_paused_until {
        Some(until) if now < until => Decision::Suppress("连续没人点，暂停一小时".into()),
        _ => Decision::Show,
    }
}

pub fn on_chip_ignored(budget: &mut SuggestBudget, now: DateTime<Utc>) {
    budget.ignored_chips += 1;
    if budget.ignored_chips >= 8 {
        budget.chips_paused_until = Some(now + Duration::hours(1));
        budget.ignored_chips = 0;
    }
}

pub fn on_chip_clicked(budget: &mut SuggestBudget) {
    budget.ignored_chips = 0;
    budget.chips_paused_until = None;
}

pub fn reset_daily(budget: &mut SuggestBudget, today: NaiveDate) {
    if let Some(until) = budget.paused_until {
        if today >= until {
            budget.paused_until = None;
            budget.ignored_mornings = 0;
        }
    }
    if let Some(until) = budget.chips_paused_until {
        if Utc::now() >= until {
            budget.chips_paused_until = None;
        }
    }
    let _ = today.year();
}

/// A task worth offering again: what it was called, and the goal to run.
#[derive(Debug, Clone, PartialEq)]
pub struct Candidate {
    pub name: String,
    pub goal: String,
}

/// The chips under the task box.
///
/// The module has carried a budget since the import and nothing to spend it on, which
/// is why it read as unwired (#46). "Offer the last few things you asked for" is the
/// smallest use that the budget's own verbs already describe: a click resets the
/// counter, ignoring enough of them pauses for an hour.
///
/// Newest first, one chip per distinct goal, and a task with no goal is not offered:
/// a chip that cannot be turned back into a request is a dead button.
pub fn chips(
    budget: &SuggestBudget,
    now: DateTime<Utc>,
    recent: &[Candidate],
    limit: usize,
) -> Vec<Candidate> {
    // Before the loop: with `limit == 0` the equality check at the bottom would never
    // fire, because the first candidate is already pushed.
    if limit == 0 || matches!(decide_chips(budget, now), Decision::Suppress(_)) {
        return Vec::new();
    }
    let mut seen: Vec<&str> = Vec::new();
    let mut out: Vec<Candidate> = Vec::new();
    for candidate in recent {
        let goal = candidate.goal.trim();
        if goal.is_empty() || seen.contains(&goal) {
            continue;
        }
        seen.push(goal);
        let name = if candidate.name.trim().is_empty() {
            goal.chars().take(28).collect()
        } else {
            candidate.name.trim().to_string()
        };
        out.push(Candidate {
            name,
            goal: goal.to_string(),
        });
        if out.len() == limit {
            break;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn at(h: u32) -> DateTime<chrono::Local> {
        chrono::Local
            .with_ymd_and_hms(2026, 11, 23, h, 0, 0)
            .single()
            .unwrap()
    }

    fn at_utc(h: u32) -> DateTime<Utc> {
        chrono::Utc
            .with_ymd_and_hms(2026, 11, 23, h, 0, 0)
            .single()
            .unwrap()
    }

    fn three() -> Vec<Candidate> {
        vec![
            Candidate {
                name: "整理截图".into(),
                goal: "把桌面上的截图整理成清单".into(),
            },
            Candidate {
                name: "回邮件".into(),
                goal: "把这周的邮件按客户分组".into(),
            },
            Candidate {
                name: "再整理".into(),
                goal: "把桌面上的截图整理成清单".into(),
            },
            Candidate {
                name: "空的".into(),
                goal: "   ".into(),
            },
        ]
    }

    #[test]
    fn the_chips_are_newest_first_and_one_per_goal() {
        let chips = chips(&SuggestBudget::default(), at_utc(9), &three(), 3);
        let names: Vec<&str> = chips.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(
            names,
            vec!["整理截图", "回邮件"],
            "the repeat and the empty goal are skipped"
        );
    }

    #[test]
    fn a_zero_limit_asks_for_nothing() {
        assert!(chips(&SuggestBudget::default(), at_utc(9), &three(), 0).is_empty());
    }

    #[test]
    fn a_paused_budget_offers_nothing() {
        let budget = SuggestBudget {
            chips_paused_until: Some(at_utc(10)),
            ..Default::default()
        };
        assert!(chips(&budget, at_utc(9), &three(), 3).is_empty());
        assert!(!chips(&budget, at_utc(11), &three(), 3).is_empty());
    }

    #[test]
    fn the_limit_is_respected_and_a_nameless_task_still_gets_a_chip() {
        let budget = SuggestBudget::default();
        let long = Candidate {
            name: String::new(),
            goal: "把这两周的邮件按客户打标签并整理成一个表格文件".into(),
        };
        let chips = chips(&budget, at_utc(9), &[long.clone(), long.clone()], 1);
        assert_eq!(chips.len(), 1);
        assert!(chips[0].name.chars().count() <= 28, "{}", chips[0].name);
    }

    #[test]
    fn no_suggestions_before_six() {
        let b = SuggestBudget::default();
        assert!(matches!(
            decide_morning(&b, at(5), false, false),
            Decision::Suppress(_)
        ));
        assert_eq!(decide_morning(&b, at(7), false, false), Decision::Show);
    }

    #[test]
    fn call_or_focus_suppresses() {
        let b = SuggestBudget::default();
        assert!(matches!(
            decide_morning(&b, at(9), true, false),
            Decision::Suppress(_)
        ));
        assert!(matches!(
            decide_morning(&b, at(9), false, true),
            Decision::Suppress(_)
        ));
    }

    #[test]
    fn three_ignored_mornings_pause_one_day_then_double() {
        let mut b = SuggestBudget::default();
        let today = NaiveDate::from_ymd_opt(2026, 11, 23).unwrap();
        assert_eq!(on_morning_ignored(&mut b, today), 0);
        assert_eq!(on_morning_ignored(&mut b, today), 0);
        assert_eq!(on_morning_ignored(&mut b, today), 1);
        assert_eq!(b.paused_until, Some(today + Duration::days(1)));
        for _ in 0..3 {
            on_morning_ignored(&mut b, today);
        }
        assert_eq!(b.pause_days, 2);
    }

    #[test]
    fn pause_is_capped_at_a_week() {
        let mut b = SuggestBudget::default();
        let today = NaiveDate::from_ymd_opt(2026, 11, 23).unwrap();
        for _ in 0..100 {
            for _ in 0..3 {
                on_morning_ignored(&mut b, today);
            }
        }
        assert!(b.pause_days <= 7);
    }

    #[test]
    fn eight_ignored_chips_pause_one_hour() {
        let mut b = SuggestBudget::default();
        let now = Utc::now();
        for _ in 0..8 {
            on_chip_ignored(&mut b, now);
        }
        assert!(matches!(decide_chips(&b, now), Decision::Suppress(_)));
        assert_eq!(
            decide_chips(&b, now + Duration::minutes(61)),
            Decision::Show
        );
    }
}
