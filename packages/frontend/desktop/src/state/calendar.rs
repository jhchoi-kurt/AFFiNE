//! The local date of the shell, which follows the host clock across midnight.

use blocksuite_editor::{block_flow::civil_from_days, database::days_from_civil};

use super::DesktopAppState;

const DAY_MS: i64 = 86_400_000;

/// Days since 1970-01-01 for a `YYYY-MM-DD` date string.
pub(crate) fn parse_day(date: &str) -> Option<i64> {
    let mut parts = date.splitn(3, '-');
    Some(days_from_civil(
        parts.next()?.parse().ok()?,
        parts.next()?.parse().ok()?,
        parts.next()?.parse().ok()?,
    ))
}

impl DesktopAppState {
    /// Make the local date of `now_ms` the date of today, for the dates that the shell shows
    /// and the date filters. `offset_minutes` gives the minutes that the local time zone runs
    /// ahead of UTC at a time. Answers whether the date changed.
    pub(crate) fn follow_local_date(
        &mut self,
        now_ms: i64,
        offset_minutes: &dyn Fn(i64) -> i32,
    ) -> bool {
        let day = (now_ms + i64::from(offset_minutes(now_ms)) * 60_000).div_euclid(DAY_MS);
        if parse_day(&self.today_date) == Some(day) {
            return false;
        }
        let (year, month, day) = civil_from_days(day);
        let date = format!("{year:04}-{month:02}-{day:02}");
        self.store.use_system_calendar(&date);
        self.today_date = date;
        true
    }
}
