//! Minimal 5-field cron parser and next-fire calculator (Beijing time, UTC+8).
//!
//! Supported syntax per field: `*`, `*/n`, `a`, `a-b`, `a-b/n`, `a/n`, and
//! comma separated lists. Fields are minute (0-59), hour (0-23), day of month
//! (1-31), month (1-12) and day of week (0-7, where 0 and 7 both mean Sunday).
//! When both day-of-month and day-of-week are restricted, a day matches if
//! either field matches (classic Vixie cron behaviour).
//!
//! Cron fields are interpreted in Beijing time (UTC+8). China has no daylight
//! saving time, so a fixed offset is exact and no tz database is needed: we
//! shift the input by `+8h` into the Beijing wall-clock epoch scale, run the
//! calendar math on that, then shift the result back by `-8h`.

use crate::model::time::{civil_from_days, weekday_sun0};

/// Fixed offset of Beijing time from UTC (UTC+8, no daylight saving).
pub const BEIJING_OFFSET_MS: i64 = 8 * 3600 * 1000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CronSchedule {
    minutes: Vec<u32>,
    hours: Vec<u32>,
    doms: Vec<u32>,
    months: Vec<u32>,
    dows: Vec<u32>,
    dom_any: bool,
    dow_any: bool,
}

fn parse_field(raw: &str, min: u32, max: u32, dow: bool) -> Result<(Vec<u32>, bool), String> {
    let raw = raw.trim();
    if raw.is_empty() {
        return Err("empty cron field".into());
    }
    let any = raw == "*" || raw.starts_with("*/");
    let mut values = Vec::new();
    for part in raw.split(',') {
        let part = part.trim();
        if part.is_empty() {
            return Err(format!("invalid cron field `{raw}`"));
        }
        let (range, step) = match part.split_once('/') {
            Some((r, s)) => {
                let step: u32 = s
                    .parse()
                    .map_err(|_| format!("invalid cron step `{s}`"))?;
                if step == 0 {
                    return Err("cron step must be greater than 0".into());
                }
                (r, Some(step))
            }
            None => (part, None),
        };
        let (lo, hi) = if range == "*" {
            (min, max)
        } else if let Some((a, b)) = range.split_once('-') {
            let a: u32 = a
                .parse()
                .map_err(|_| format!("invalid cron value `{a}`"))?;
            let b: u32 = b
                .parse()
                .map_err(|_| format!("invalid cron value `{b}`"))?;
            if a > b {
                return Err(format!("invalid cron range `{range}`"));
            }
            (a, b)
        } else {
            let v: u32 = range
                .parse()
                .map_err(|_| format!("invalid cron value `{range}`"))?;
            match step {
                Some(_) => (v, max),
                None => (v, v),
            }
        };
        if lo < min || hi > max {
            return Err(format!(
                "cron value out of range [{min},{max}]: `{part}`"
            ));
        }
        let step = step.unwrap_or(1);
        let mut v = lo;
        while v <= hi {
            let normalized = if dow && v == 7 { 0 } else { v };
            if !values.contains(&normalized) {
                values.push(normalized);
            }
            v += step;
        }
    }
    if values.is_empty() {
        return Err(format!("invalid cron field `{raw}`"));
    }
    values.sort_unstable();
    Ok((values, any))
}

impl CronSchedule {
    /// Parse a 5-field cron expression.
    pub fn parse(expr: &str) -> Result<Self, String> {
        let fields: Vec<&str> = expr.split_whitespace().collect();
        if fields.len() != 5 {
            return Err("cron expression must have 5 fields: minute hour day month weekday".into());
        }
        let (minutes, _) = parse_field(fields[0], 0, 59, false)?;
        let (hours, _) = parse_field(fields[1], 0, 23, false)?;
        let (doms, dom_any) = parse_field(fields[2], 1, 31, false)?;
        let (months, _) = parse_field(fields[3], 1, 12, false)?;
        let (dows, dow_any) = parse_field(fields[4], 0, 7, true)?;
        Ok(Self {
            minutes,
            hours,
            doms,
            months,
            dows,
            dom_any,
            dow_any,
        })
    }

    fn day_matches(&self, days: i64) -> bool {
        let (_, month, dom) = civil_from_days(days);
        if !self.months.contains(&(month as u32)) {
            return false;
        }
        let dow = weekday_sun0(days) as u32;
        let dom_match = self.doms.contains(&(dom as u32));
        let dow_match = self.dows.contains(&dow);
        match (self.dom_any, self.dow_any) {
            (true, true) => true,
            (false, true) => dom_match,
            (true, false) => dow_match,
            (false, false) => dom_match || dow_match,
        }
    }

    /// Next fire time (epoch ms) strictly after `from_ms`, with cron fields
    /// interpreted in Beijing time (UTC+8).
    pub fn next_after(&self, from_ms: i64) -> Option<i64> {
        // Work on Beijing wall-clock time expressed as if it were UTC.
        let local_ms = from_ms.checked_add(BEIJING_OFFSET_MS)?;
        let start_minute = local_ms.div_euclid(60_000) + 1;
        let start_day = start_minute.div_euclid(1440);
        let start_sod = start_minute.rem_euclid(1440) as u32;
        // Eight years covers the longest possible gap between two leap days.
        for offset in 0..=2928i64 {
            let day = start_day + offset;
            if !self.day_matches(day) {
                continue;
            }
            for h in &self.hours {
                for m in &self.minutes {
                    let sod = h * 60 + m;
                    if offset == 0 && sod < start_sod {
                        continue;
                    }
                    let local = (day * 1440 + sod as i64).checked_mul(60_000)?;
                    return local.checked_sub(BEIJING_OFFSET_MS);
                }
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Epoch ms for a UTC wall-clock time.
    fn utc(y: i64, mo: i64, d: i64, h: i64, mi: i64) -> i64 {
        crate::model::time::days_from_civil(y, mo, d) * 86_400_000
            + h * 3_600_000
            + mi * 60_000
    }

    /// Epoch ms for a Beijing wall-clock time (UTC+8).
    fn bj(y: i64, mo: i64, d: i64, h: i64, mi: i64) -> i64 {
        utc(y, mo, d, h, mi) - BEIJING_OFFSET_MS
    }

    #[test]
    fn beijing_offset_matches_utc_epoch() {
        // 2025-01-01 09:00 Beijing == 2025-01-01 01:00 UTC.
        assert_eq!(bj(2025, 1, 1, 9, 0), utc(2025, 1, 1, 1, 0));
        // Midnight Beijing is the previous day 16:00 UTC.
        assert_eq!(bj(2025, 1, 1, 0, 0), utc(2024, 12, 31, 16, 0));
    }

    #[test]
    fn every_minute_and_step() {
        let c = CronSchedule::parse("* * * * *").unwrap();
        let from = bj(2025, 1, 1, 10, 0) + 1_000;
        assert_eq!(c.next_after(from), Some(bj(2025, 1, 1, 10, 1)));
        let c = CronSchedule::parse("*/15 * * * *").unwrap();
        assert_eq!(c.next_after(from), Some(bj(2025, 1, 1, 10, 15)));
        // Exactly on a matching minute: next match, strictly greater.
        assert_eq!(c.next_after(bj(2025, 1, 1, 10, 15)), Some(bj(2025, 1, 1, 10, 30)));
        assert_eq!(c.next_after(bj(2025, 1, 1, 23, 45)), Some(bj(2025, 1, 2, 0, 0)));
    }

    #[test]
    fn fixed_time_in_beijing_and_weekday() {
        let c = CronSchedule::parse("0 9 * * *").unwrap();
        // 2025-01-01 00:00 Beijing -> 2025-01-01 09:00 Beijing = 01:00 UTC.
        assert_eq!(c.next_after(bj(2025, 1, 1, 0, 0)), Some(utc(2025, 1, 1, 1, 0)));
        assert_eq!(c.next_after(bj(2025, 1, 1, 0, 0)), Some(bj(2025, 1, 1, 9, 0)));
        // Exactly at the match: roll to the next day.
        assert_eq!(c.next_after(bj(2025, 1, 1, 9, 0)), Some(bj(2025, 1, 2, 9, 0)));
        // 08:59 Beijing (00:59 UTC) is still before the match.
        assert_eq!(c.next_after(utc(2025, 1, 1, 0, 59)), Some(utc(2025, 1, 1, 1, 0)));

        let c = CronSchedule::parse("30 9 * * 1-5").unwrap();
        // 2025-01-03 is Friday; next weekday 09:30 is the same day if before.
        assert_eq!(
            c.next_after(bj(2025, 1, 3, 8, 0)),
            Some(bj(2025, 1, 3, 9, 30))
        );
        // Exactly at Friday 09:30 Beijing -> Monday 2025-01-06 09:30 Beijing.
        assert_eq!(
            c.next_after(bj(2025, 1, 3, 9, 30)),
            Some(bj(2025, 1, 6, 9, 30))
        );
    }

    #[test]
    fn dom_and_dow_union_and_lists() {
        let c = CronSchedule::parse("0 0 1 * 0").unwrap();
        // 2025-01-01 is Wednesday; next match is Sunday 2025-01-05.
        assert_eq!(
            c.next_after(bj(2024, 12, 31, 12, 0)),
            Some(bj(2025, 1, 1, 0, 0))
        );
        assert_eq!(
            c.next_after(bj(2025, 1, 1, 0, 0)),
            Some(bj(2025, 1, 5, 0, 0))
        );
        let c = CronSchedule::parse("0,30 8,20 * * *").unwrap();
        assert_eq!(
            c.next_after(bj(2025, 1, 1, 8, 0)),
            Some(bj(2025, 1, 1, 8, 30))
        );
        assert_eq!(
            c.next_after(bj(2025, 1, 1, 8, 30)),
            Some(bj(2025, 1, 1, 20, 0))
        );
    }

    #[test]
    fn month_rollover_and_new_year() {
        let c = CronSchedule::parse("0 0 1 * *").unwrap();
        // 2025-01-31 23:59 Beijing -> 2025-02-01 00:00 Beijing.
        assert_eq!(
            c.next_after(bj(2025, 1, 31, 23, 59)),
            Some(bj(2025, 2, 1, 0, 0))
        );
        let c = CronSchedule::parse("0 0 1 1 *").unwrap();
        // 2024-12-31 23:59 Beijing -> 2025-01-01 00:00 Beijing = 2024-12-31 16:00 UTC.
        assert_eq!(
            c.next_after(bj(2024, 12, 31, 23, 59)),
            Some(utc(2024, 12, 31, 16, 0))
        );
    }

    #[test]
    fn sunday_seven_and_invalid_inputs() {
        let c = CronSchedule::parse("0 12 * * 7").unwrap();
        assert_eq!(
            c.next_after(bj(2025, 1, 4, 0, 0)),
            Some(bj(2025, 1, 5, 12, 0))
        );
        for bad in ["", "* * * *", "60 * * * *", "* 24 * * *", "*/0 * * * *", "a * * * *", "* * 0 * *", "* * * 13 *", "* * * * 8"] {
            assert!(CronSchedule::parse(bad).is_err(), "should reject {bad:?}");
        }
        assert_eq!(CronSchedule::parse("0 0 31 2 *").unwrap().next_after(0), None);
    }
}
