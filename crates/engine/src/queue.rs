//! Queues: groups of downloads that start and stop at set times.
use chrono::{Datelike, Days, NaiveDate, NaiveDateTime, NaiveTime, TimeDelta};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum When {
    /// Only when the user presses Start.
    #[default]
    Manual,
    Once,
    Days,
}

/// What to do with the app or computer once something finishes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum After {
    #[default]
    Nothing,
    Quit,
    Shutdown,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Run {
    pub until: Option<NaiveDateTime>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Queue {
    pub id: i64,
    pub name: String,
    pub at_once: usize,
    pub when: When,
    pub date: Option<NaiveDate>,
    /// Weekdays it runs on, Monday being 0.
    pub days: Vec<u32>,
    /// "HH:MM".
    pub start: String,
    pub stop: Option<String>,
    /// Run again this often until the stop time.
    pub every_hours: Option<u32>,
    /// Also look for newer versions of its finished files.
    pub sync: bool,
    pub after: After,
    /// Set by the manager: the last scheduled time that was acted on.
    pub last: Option<NaiveDateTime>,
    /// Set by the manager while it runs, so it carries on after a restart.
    pub run: Option<Run>,
}

fn time(text: &str) -> Option<NaiveTime> {
    NaiveTime::parse_from_str(text, "%H:%M").ok()
}

impl Queue {
    /// The latest scheduled start whose time slot is still open, and the end of that slot.
    pub fn due(&self, now: NaiveDateTime) -> Option<(NaiveDateTime, Option<NaiveDateTime>)> {
        let start = time(&self.start)?;
        // Yesterday's slot may reach past midnight.
        for back in 0..=1 {
            let day = now.date().checked_sub_days(Days::new(back))?;
            let on = match self.when {
                When::Manual => false,
                When::Once => self.date == Some(day),
                When::Days => self.days.contains(&day.weekday().num_days_from_monday()),
            };
            let from = day.and_time(start);
            if !on || from > now {
                continue;
            }
            let stop = self.stop.as_deref().and_then(time).map(|t| {
                let end = day.and_time(t);
                if end <= from { end + Days::new(1) } else { end }
            });
            // Without a stop time, a missed start is made up for on the same day only.
            let open_until = stop.unwrap_or((day + Days::new(1)).and_time(NaiveTime::MIN));
            if now >= open_until {
                continue;
            }
            let from = match self.every_hours.filter(|h| *h > 0) {
                Some(h) => {
                    let step = TimeDelta::hours(h.into());
                    let rounds = (now - from).num_seconds() / step.num_seconds();
                    from + step * rounds as i32
                }
                None => from,
            };
            return Some((from, stop));
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(text: &str) -> NaiveDateTime {
        NaiveDateTime::parse_from_str(text, "%Y-%m-%d %H:%M").unwrap()
    }

    #[test]
    fn a_night_slot_reaches_into_the_next_day() {
        // 2026-12-25 is a Friday (4).
        let q = Queue {
            when: When::Days, days: vec![4], start: "23:00".into(), stop: Some("06:00".into()), ..Queue::default()
        };
        assert_eq!(q.due(at("2026-12-25 22:59")), None);
        let slot = Some((at("2026-12-25 23:00"), Some(at("2026-12-26 06:00"))));
        assert_eq!(q.due(at("2026-12-25 23:00")), slot);
        assert_eq!(q.due(at("2026-12-26 05:59")), slot);
        assert_eq!(q.due(at("2026-12-26 06:00")), None);
        assert_eq!(q.due(at("2026-12-26 23:30")), None, "Saturday is not chosen");
    }

    #[test]
    fn once_and_without_a_stop_time() {
        let q = Queue { when: When::Once, date: at("2026-12-25 00:00").date().into(), start: "08:00".into(), ..Queue::default() };
        assert_eq!(q.due(at("2026-12-25 20:00")), Some((at("2026-12-25 08:00"), None)));
        assert_eq!(q.due(at("2026-12-26 00:00")), None);
        assert_eq!(Queue { when: When::Manual, ..q }.due(at("2026-12-25 20:00")), None);
    }

    #[test]
    fn repeats_within_the_slot() {
        let q = Queue {
            when: When::Days, days: (0..7).collect(), start: "08:00".into(), stop: Some("20:00".into()),
            every_hours: Some(3), ..Queue::default()
        };
        let from = |now| q.due(at(now)).map(|d| d.0);
        assert_eq!(from("2026-12-25 10:59"), Some(at("2026-12-25 08:00")));
        assert_eq!(from("2026-12-25 14:30"), Some(at("2026-12-25 14:00")));
        assert_eq!(from("2026-12-25 20:00"), None);
    }
}
