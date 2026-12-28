use jiff::{ToSpan, civil::Date};
use serde::{Deserialize, Serialize};

/// The days a "planned" schedule records on: explicit dates plus optional repeating rules.
/// Weekdays are numbered 1 = Monday … 7 = Sunday.
#[derive(Serialize, Deserialize, Clone, Default, Debug)]
pub struct Plan {
    #[serde(default)]
    pub dates: Vec<Date>,
    pub weekly: Option<Weekly>,
    pub monthly: Option<Monthly>,
    /// Also the days the channel announces streams for (`channels::announced_days`).
    #[serde(default)]
    pub announced: bool,
}

/// Every `every` weeks on `weekdays`, counted from the week of `start`.
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Weekly {
    pub weekdays: Vec<u8>,
    pub every: u32,
    pub start: Date,
}

/// The `nth` (1 … 5, or -1 for the last) `weekdays` of each month.
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Monthly {
    pub weekdays: Vec<u8>,
    pub nth: Vec<i8>,
}

fn monday_of(d: Date) -> Date {
    d.saturating_sub(d.weekday().to_monday_zero_offset().days())
}

impl Plan {
    pub fn matches(&self, day: Date) -> bool {
        let weekday = day.weekday().to_monday_one_offset() as u8;
        let weekly = self.weekly.as_ref().is_some_and(|w| {
            let weeks = (monday_of(day) - monday_of(w.start)).get_days() / 7;
            w.weekdays.contains(&weekday) && weeks >= 0 && i64::from(weeks).checked_rem(w.every.into()) == Some(0)
        });
        let monthly = self.monthly.as_ref().is_some_and(|m| {
            let nth = (day.day() - 1) / 7 + 1;
            let last = day.saturating_add(7.days()).month() != day.month();
            m.weekdays.contains(&weekday) && (m.nth.contains(&nth) || (last && m.nth.contains(&-1)))
        });
        self.dates.contains(&day) || weekly || monthly
    }

    /// The planned days from `from` to `to`, both included.
    pub fn days(&self, from: Date, to: Date) -> Vec<Date> {
        from.series(1.day()).take_while(|d| *d <= to).filter(|d| self.matches(*d)).collect()
    }

    pub fn validate(&self) -> Result<(), String> {
        let weekdays_ok = |w: &[u8]| !w.is_empty() && w.iter().all(|d| (1..=7).contains(d));
        if let Some(w) = &self.weekly
            && (!weekdays_ok(&w.weekdays) || !(1..=52).contains(&w.every))
        {
            return Err("Weekly: pick at least one weekday and repeat every 1 to 52 weeks".into());
        }
        if let Some(m) = &self.monthly
            && (!weekdays_ok(&m.weekdays) || m.nth.is_empty() || !m.nth.iter().all(|n| (1..=5).contains(n) || *n == -1))
        {
            return Err("Monthly: pick at least one weekday and which of them in the month".into());
        }
        if self.dates.is_empty() && self.weekly.is_none() && self.monthly.is_none() && !self.announced {
            return Err("Pick at least one day, a repeating rule or the Twitch schedule".into());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::{Monthly, Plan, Weekly};
    use jiff::civil::Date;

    fn day(s: &str) -> Date {
        s.parse().unwrap()
    }

    #[test]
    fn matches_dates_and_rules() {
        // 2026-09-28 is a Monday
        let dates = Plan { dates: vec![day("2026-10-03")], ..Default::default() };
        assert!(dates.matches(day("2026-10-03")) && !dates.matches(day("2026-10-04")));

        let biweekly = Plan { weekly: Some(Weekly { weekdays: vec![1, 4], every: 2, start: day("2026-09-30") }), ..Default::default() };
        let mondays_and_thursdays: Vec<String> =
            biweekly.days(day("2026-09-28"), day("2026-10-25")).iter().map(|d| d.to_string()).collect();
        // the start week counts from its Monday; the week after is skipped
        assert_eq!(mondays_and_thursdays, ["2026-09-28", "2026-10-01", "2026-10-12", "2026-10-15"]);
        assert!(!biweekly.matches(day("2026-09-21"))); // before the start week

        let monthly = Plan { monthly: Some(Monthly { weekdays: vec![1], nth: vec![2, -1] }), ..Default::default() };
        let second_and_last_monday: Vec<String> =
            monthly.days(day("2026-10-01"), day("2026-10-31")).iter().map(|d| d.to_string()).collect();
        assert_eq!(second_and_last_monday, ["2026-10-12", "2026-10-26"]);
    }

    #[test]
    fn rejects_empty_or_invalid_plans() {
        assert!(Plan::default().validate().is_err());
        let bad = Plan { weekly: Some(Weekly { weekdays: vec![8], every: 1, start: day("2026-01-01") }), ..Default::default() };
        assert!(bad.validate().is_err());
        let ok = Plan { monthly: Some(Monthly { weekdays: vec![7], nth: vec![-1] }), ..Default::default() };
        assert!(ok.validate().is_ok());
    }
}
