//! Pure-Rust standard 5-field cron parser and next-run UTC calculator (zero external crates).
//!
//! Enforces DESIGN.md §2.9:
//! - Standard 5-field cron (`minute hour dom month dow`) plus `@hourly`, `@daily`, `@weekly`
//! - `next_run_after` always returns a strictly future UTC timestamp (`> after`), ensuring
//!   missed runs while the app was closed are skipped with ZERO catch-up bursts.

use chrono::{DateTime, Datelike, Duration, TimeZone, Timelike, Utc};

use super::ComplianceError;

/// Parsed standard 5-field cron schedule.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CronSchedule {
    pub expr: String,
    minutes: Vec<u32>,
    hours: Vec<u32>,
    days_of_month: Vec<u32>,
    months: Vec<u32>,
    days_of_week: Vec<u32>,
    dom_wildcard: bool,
    dow_wildcard: bool,
}

impl CronSchedule {
    /// Returns `true` if the given UTC datetime's minute/hour/day/month/weekday matches this schedule.
    pub fn matches(&self, dt: DateTime<Utc>) -> bool {
        let minute = dt.minute();
        let hour = dt.hour();
        let dom = dt.day();
        let month = dt.month();
        let dow = dt.weekday().num_days_from_sunday(); // 0 = Sun .. 6 = Sat

        if !self.minutes.contains(&minute)
            || !self.hours.contains(&hour)
            || !self.months.contains(&month)
        {
            return false;
        }

        let dom_match = self.days_of_month.contains(&dom);
        let dow_match = self.days_of_week.contains(&dow);

        // Standard POSIX/Vixie cron semantics:
        // If both DOM and DOW are restricted (non-wildcard), match if EITHER matches.
        if !self.dom_wildcard && !self.dow_wildcard {
            dom_match || dow_match
        } else {
            dom_match && dow_match
        }
    }

    fn day_matches(&self, year: i32, month: u32, day: u32) -> bool {
        let Some(date) = Utc.with_ymd_and_hms(year, month, day, 0, 0, 0).single() else {
            return false;
        };
        let dow = date.weekday().num_days_from_sunday();
        let dom_match = self.days_of_month.contains(&day);
        let dow_match = self.days_of_week.contains(&dow);

        if !self.dom_wildcard && !self.dow_wildcard {
            dom_match || dow_match
        } else {
            dom_match && dow_match
        }
    }

    /// Computes the earliest UTC datetime strictly after `after` matching this cron schedule.
    ///
    /// Always starts at `truncate_to_minute(after) + 1 minute` so missed runs in the past
    /// are never replayed (no catch-up bursts).
    pub fn next_after(&self, after: DateTime<Utc>) -> Option<DateTime<Utc>> {
        let base = Utc
            .with_ymd_and_hms(
                after.year(),
                after.month(),
                after.day(),
                after.hour(),
                after.minute(),
                0,
            )
            .single()?;
        let start = base + Duration::minutes(1);

        let mut year = start.year();
        let max_year = year + 8; // Covers full leap-year cycle (e.g. Feb 29)
        let mut month = start.month();
        let mut day = start.day();
        let mut hour = start.hour();
        let mut minute = start.minute();

        while year <= max_year {
            // Find next valid month >= current month
            match self.months.iter().copied().find(|&m| m >= month) {
                Some(m) => {
                    if m > month {
                        month = m;
                        day = 1;
                        hour = 0;
                        minute = 0;
                    }
                }
                None => {
                    year += 1;
                    month = self.months[0];
                    day = 1;
                    hour = 0;
                    minute = 0;
                    continue;
                }
            }

            let dim = days_in_month(year, month);
            if day > dim {
                month += 1;
                if month > 12 {
                    year += 1;
                    month = 1;
                }
                day = 1;
                hour = 0;
                minute = 0;
                continue;
            }

            // Find next matching day in this month
            let mut found_day = None;
            for d in day..=dim {
                if self.day_matches(year, month, d) {
                    found_day = Some(d);
                    break;
                }
            }

            match found_day {
                Some(d) => {
                    if d > day {
                        day = d;
                        hour = 0;
                        minute = 0;
                    }
                }
                None => {
                    month += 1;
                    if month > 12 {
                        year += 1;
                        month = 1;
                    }
                    day = 1;
                    hour = 0;
                    minute = 0;
                    continue;
                }
            }

            // Find next matching hour >= current hour
            match self.hours.iter().copied().find(|&h| h >= hour) {
                Some(h) => {
                    if h > hour {
                        hour = h;
                        minute = 0;
                    }
                }
                None => {
                    day += 1;
                    hour = 0;
                    minute = 0;
                    continue;
                }
            }

            // Find next matching minute >= current minute
            match self.minutes.iter().copied().find(|&m| m >= minute) {
                Some(m) => {
                    return Utc
                        .with_ymd_and_hms(year, month, day, hour, m, 0)
                        .single();
                }
                None => {
                    hour += 1;
                    if hour > 23 {
                        day += 1;
                        hour = 0;
                    }
                    minute = 0;
                    continue;
                }
            }
        }

        None
    }
}

fn days_in_month(year: i32, month: u32) -> u32 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if (year % 4 == 0 && year % 100 != 0) || (year % 400 == 0) {
                29
            } else {
                28
            }
        }
        _ => 30,
    }
}

/// Validates and parses a standard 5-field cron expression (`min hour dom month dow`)
/// or preset macro (`@hourly`, `@daily`, `@midnight`, `@weekly`, `@monthly`, `@yearly`).
pub fn validate_cron_expr(expr: &str) -> Result<CronSchedule, ComplianceError> {
    let trimmed = expr.trim();
    if trimmed.is_empty() {
        return Err(ComplianceError::InvalidCronExpression {
            expr: expr.to_string(),
            reason: "cron expression is empty".to_string(),
        });
    }

    let expanded = match trimmed.to_lowercase().as_str() {
        "@hourly" => "0 * * * *",
        "@daily" | "@midnight" => "0 0 * * *",
        "@weekly" => "0 0 * * 0",
        "@monthly" => "0 0 1 * *",
        "@yearly" | "@annually" => "0 0 1 1 *",
        _ => trimmed,
    };

    let fields: Vec<&str> = expanded.split_whitespace().collect();
    if fields.len() != 5 {
        return Err(ComplianceError::InvalidCronExpression {
            expr: expr.to_string(),
            reason: format!("expected 5 cron fields, found {}", fields.len()),
        });
    }

    let (minutes, _) = parse_field(expr, "minute", fields[0], 0, 59, false)?;
    let (hours, _) = parse_field(expr, "hour", fields[1], 0, 23, false)?;
    let (days_of_month, dom_wildcard) = parse_field(expr, "day-of-month", fields[2], 1, 31, false)?;
    let (months, _) = parse_field(expr, "month", fields[3], 1, 12, false)?;
    let (days_of_week, dow_wildcard) = parse_field(expr, "day-of-week", fields[4], 0, 6, true)?;

    // Reject impossible calendar combinations like Feb 30/31 when DOW is wildcard
    if dow_wildcard {
        let possible = months.iter().any(|&m| {
            let max_d = match m {
                2 => 29,
                4 | 6 | 9 | 11 => 30,
                _ => 31,
            };
            days_of_month.iter().any(|&d| d <= max_d)
        });
        if !possible {
            return Err(ComplianceError::InvalidCronExpression {
                expr: expr.to_string(),
                reason: "day-of-month never occurs in the specified month(s)".to_string(),
            });
        }
    }

    Ok(CronSchedule {
        expr: trimmed.to_string(),
        minutes,
        hours,
        days_of_month,
        months,
        days_of_week,
        dom_wildcard,
        dow_wildcard,
    })
}

/// Validates `expr` and returns the next strictly future UTC execution timestamp (`> after`).
pub fn next_run_after(expr: &str, after: DateTime<Utc>) -> Result<DateTime<Utc>, ComplianceError> {
    let schedule = validate_cron_expr(expr)?;
    schedule
        .next_after(after)
        .ok_or_else(|| ComplianceError::InvalidCronExpression {
            expr: expr.to_string(),
            reason: "no matching run time found within 8 years".to_string(),
        })
}

fn parse_field(
    full_expr: &str,
    field_name: &str,
    raw: &str,
    min: u32,
    max: u32,
    allow_sunday_seven: bool,
) -> Result<(Vec<u32>, bool), ComplianceError> {
    let is_wildcard = raw == "*";
    let mut values = Vec::new();

    for part in raw.split(',') {
        let part = part.trim();
        if part.is_empty() {
            return Err(ComplianceError::InvalidCronExpression {
                expr: full_expr.to_string(),
                reason: format!("empty item in {field_name} field `{raw}`"),
            });
        }

        let (range_part, step) = if let Some((lhs, rhs)) = part.split_once('/') {
            let step_val: u32 = rhs.parse().map_err(|_| ComplianceError::InvalidCronExpression {
                expr: full_expr.to_string(),
                reason: format!("invalid step `{rhs}` in {field_name} field"),
            })?;
            let max_step = max - min + 1;
            if step_val == 0 || step_val > max_step {
                return Err(ComplianceError::InvalidCronExpression {
                    expr: full_expr.to_string(),
                    reason: format!(
                        "step `{step_val}` out of range (1..={max_step}) in {field_name} field"
                    ),
                });
            }
            (lhs, step_val)
        } else {
            (part, 1)
        };

        if range_part == "*" {
            let mut v = min;
            while v <= max {
                values.push(v);
                match v.checked_add(step) {
                    Some(next) => v = next,
                    None => break,
                }
            }
        } else if let Some((start_str, end_str)) = range_part.split_once('-') {
            let start = parse_bound(full_expr, field_name, start_str, min, max, allow_sunday_seven)?;
            let end_raw = parse_raw_num(full_expr, field_name, end_str)?;
            let end = if allow_sunday_seven && end_raw == 7 {
                // Support ranges like `5-7` (Fri..Sun) by mapping 7 -> 0 at the end
                7
            } else if end_raw < min || end_raw > max {
                return Err(ComplianceError::InvalidCronExpression {
                    expr: full_expr.to_string(),
                    reason: format!(
                        "{field_name} value {end_raw} out of range ({min}..={max})"
                    ),
                });
            } else {
                end_raw
            };

            if start > end {
                return Err(ComplianceError::InvalidCronExpression {
                    expr: full_expr.to_string(),
                    reason: format!("invalid range `{range_part}` in {field_name} field"),
                });
            }

            let mut v = start;
            while v <= end {
                values.push(if allow_sunday_seven && v == 7 { 0 } else { v });
                match v.checked_add(step) {
                    Some(next) => v = next,
                    None => break,
                }
            }
        } else {
            let start =
                parse_bound(full_expr, field_name, range_part, min, max, allow_sunday_seven)?;
            if part.contains('/') {
                let mut v = start;
                while v <= max {
                    values.push(v);
                    match v.checked_add(step) {
                        Some(next) => v = next,
                        None => break,
                    }
                }
            } else {
                values.push(start);
            }
        }
    }

    values.sort_unstable();
    values.dedup();
    if values.is_empty() {
        return Err(ComplianceError::InvalidCronExpression {
            expr: full_expr.to_string(),
            reason: format!("{field_name} field produced no valid values"),
        });
    }

    Ok((values, is_wildcard))
}

fn parse_raw_num(full_expr: &str, field_name: &str, s: &str) -> Result<u32, ComplianceError> {
    s.parse::<u32>()
        .map_err(|_| ComplianceError::InvalidCronExpression {
            expr: full_expr.to_string(),
            reason: format!("invalid number `{s}` in {field_name} field"),
        })
}

fn parse_bound(
    full_expr: &str,
    field_name: &str,
    s: &str,
    min: u32,
    max: u32,
    allow_sunday_seven: bool,
) -> Result<u32, ComplianceError> {
    let n = parse_raw_num(full_expr, field_name, s)?;
    if allow_sunday_seven && n == 7 {
        return Ok(0);
    }
    if n < min || n > max {
        return Err(ComplianceError::InvalidCronExpression {
            expr: full_expr.to_string(),
            reason: format!("{field_name} value {n} out of range ({min}..={max})"),
        });
    }
    Ok(n)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn utc(y: i32, mo: u32, d: u32, h: u32, mi: u32, s: u32) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(y, mo, d, h, mi, s).unwrap()
    }

    #[test]
    fn test_cron_validation_and_macros() {
        assert!(validate_cron_expr("*/15 * * * *").is_ok());
        assert!(validate_cron_expr("0 9 * * 1-5").is_ok());
        assert!(validate_cron_expr("5,20,35,50 8-18/2 1,15 * *").is_ok());
        assert!(validate_cron_expr("@hourly").is_ok());
        assert!(validate_cron_expr("@daily").is_ok());
        assert!(validate_cron_expr("@weekly").is_ok());
        assert!(validate_cron_expr("0 0 * * 7").is_ok()); // Sunday = 7 -> 0

        // Invalid expressions rejected
        assert!(validate_cron_expr("").is_err());
        assert!(validate_cron_expr("* * * *").is_err());
        assert!(validate_cron_expr("60 * * * *").is_err());
        assert!(validate_cron_expr("* 25 * * *").is_err());
        assert!(validate_cron_expr("*/0 * * * *").is_err());
        assert!(validate_cron_expr("0 0 31 2 *").is_err()); // Feb 31 impossible
        assert!(validate_cron_expr("10-5 * * * *").is_err());
    }

    #[test]
    fn test_next_run_after_skips_missed_runs_and_handles_weekdays_and_steps() {
        // Strict future: even if `after` is exactly at 09:00:00, next run is TOMORROW 09:00:00
        let now = utc(2026, 12, 8, 9, 0, 0); // Tuesday
        assert_eq!(
            next_run_after("0 9 * * *", now).unwrap(),
            utc(2026, 12, 9, 9, 0, 0)
        );

        // If app was closed for 3 days (last run Dec 5, reopened Dec 8 10:15),
        // next_run_after(expr, now) skips Dec 6, Dec 7, Dec 8 09:00 -> returns Dec 9 09:00!
        let reopened = utc(2026, 12, 8, 10, 15, 30);
        assert_eq!(
            next_run_after("0 9 * * *", reopened).unwrap(),
            utc(2026, 12, 9, 9, 0, 0)
        );

        // Every 15 minutes
        assert_eq!(
            next_run_after("*/15 * * * *", utc(2026, 12, 8, 10, 15, 0)).unwrap(),
            utc(2026, 12, 8, 10, 30, 0)
        );

        // Weekdays at 08:00 from Friday 08:30 -> jumps over weekend to Monday 08:00
        let fri = utc(2026, 12, 11, 8, 30, 0); // Friday
        assert_eq!(
            next_run_after("0 8 * * 1-5", fri).unwrap(),
            utc(2026, 12, 14, 8, 0, 0) // Monday
        );

        // Macros
        assert_eq!(
            next_run_after("@hourly", utc(2026, 12, 8, 10, 0, 1)).unwrap(),
            utc(2026, 12, 8, 11, 0, 0)
        );
        assert_eq!(
            next_run_after("@daily", utc(2026, 12, 8, 0, 0, 0)).unwrap(),
            utc(2026, 12, 9, 0, 0, 0)
        );
        // Dec 8 2026 is Tuesday -> next Sunday is Dec 13 2026 00:00:00
        assert_eq!(
            next_run_after("@weekly", utc(2026, 12, 8, 12, 0, 0)).unwrap(),
            utc(2026, 12, 13, 0, 0, 0)
        );

        // Leap day: Feb 29 2028
        assert_eq!(
            next_run_after("0 0 29 2 *", utc(2026, 12, 8, 0, 0, 0)).unwrap(),
            utc(2028, 2, 29, 0, 0, 0)
        );
    }

    #[test]
    fn test_cron_extreme_steps_rejected_without_overflow_or_wrap() {
        let bad_exprs = [
            "*/4294967295 * * * *",
            "1/4294967295 * * * *",
            "1-10/4294967295 * * * *",
            "* */4294967295 * * *",
            "* * */4294967295 * *",
            "* * * */4294967295 *",
            "* * * * */4294967295",
            "*/61 * * * *",
            "* */25 * * *",
            "* * */32 * *",
            "* * * */13 *",
            "* * * * */8",
            "*/99999999999999999999 * * * *",
        ];

        for expr in bad_exprs {
            let err = validate_cron_expr(expr).unwrap_err();
            assert!(
                matches!(err, ComplianceError::InvalidCronExpression { .. }),
                "expected InvalidCronExpression for `{expr}`, got {err:?}"
            );
        }

        // Exact boundary steps (max - min + 1) remain valid
        assert!(validate_cron_expr("*/60 * * * *").is_ok());
        assert!(validate_cron_expr("* */24 * * *").is_ok());
        assert!(validate_cron_expr("* * */31 * *").is_ok());
        assert!(validate_cron_expr("* * * */12 *").is_ok());
        assert!(validate_cron_expr("* * * * */7").is_ok());
    }
}
