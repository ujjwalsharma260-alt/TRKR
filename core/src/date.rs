//! Calendar dates used by TRKR.
//!
//! TRKR only needs plain civil dates (`YYYY-MM-DD`), so this module implements
//! the small amount of calendar arithmetic required (validation, day/month
//! stepping, weekday, month grids) without pulling in a date/time crate. That
//! keeps the core deterministic and makes it trivially unit-testable.

use std::fmt;

/// Earliest date TRKR accepts in the date picker, in storage and in backups.
pub const MIN_DATE: Date = Date { year: 1970, month: 1, day: 1 };
/// Latest date TRKR accepts in storage and in backups (sanity upper bound).
pub const MAX_DATE: Date = Date {
    year: 2100,
    month: 12,
    day: 31,
};

pub const WEEKDAY_SHORT: [&str; 7] = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];
pub const WEEKDAY_LONG: [&str; 7] = [
    "Monday",
    "Tuesday",
    "Wednesday",
    "Thursday",
    "Friday",
    "Saturday",
    "Sunday",
];
pub const MONTH_LONG: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];
pub const MONTH_SHORT: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

/// A plain civil calendar date (proleptic Gregorian calendar).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Date {
    pub year: i32,
    pub month: u32,
    pub day: u32,
}

impl Date {
    /// Builds a date, returning `None` when the fields do not describe a real
    /// calendar day (e.g. month 13, 30 February, ...).
    pub fn new(year: i32, month: u32, day: u32) -> Option<Date> {
        if !(1..=12).contains(&month) || year < 1 || year > 9999 {
            return None;
        }
        if day < 1 || day > days_in_month(year, month) {
            return None;
        }
        Some(Date { year, month, day })
    }

    /// Strict `YYYY-MM-DD` parser. Requires exactly 10 characters and a real
    /// calendar day. Does not enforce [`MIN_DATE`]/[`MAX_DATE`].
    pub fn parse_iso(s: &str) -> Option<Date> {
        let b = s.as_bytes();
        if b.len() != 10 {
            return None;
        }
        if b[4] != b'-' || b[7] != b'-' {
            return None;
        }
        let digits = |range: std::ops::Range<usize>| -> Option<i32> {
            let mut value = 0i32;
            for &c in &b[range] {
                if !c.is_ascii_digit() {
                    return None;
                }
                value = value * 10 + (c - b'0') as i32;
            }
            Some(value)
        };
        let year = digits(0..4)?;
        let month = digits(5..7)? as u32;
        let day = digits(8..10)? as u32;
        Date::new(year, month, day)
    }

    /// Canonical `YYYY-MM-DD` representation (the only form stored in files).
    pub fn to_iso(&self) -> String {
        format!("{:04}-{:02}-{:02}", self.year, self.month, self.day)
    }

    /// Days since 1970-01-01 (Howard Hinnant's `days_from_civil` algorithm).
    pub fn days_since_epoch(&self) -> i64 {
        let y = if self.month <= 2 {
            self.year as i64 - 1
        } else {
            self.year as i64
        };
        let era = if y >= 0 { y } else { y - 399 } / 400;
        let yoe = y - era * 400; // [0, 399]
        let mp = if self.month > 2 {
            self.month as i64 - 3
        } else {
            self.month as i64 + 9
        };
        let doy = (153 * mp + 2) / 5 + self.day as i64 - 1; // [0, 365]
        let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy; // [0, 146096]
        era * 146_097 + doe - 719_468
    }

    /// Inverse of [`Date::days_since_epoch`].
    pub fn from_days_since_epoch(days: i64) -> Date {
        let z = days + 719_468;
        let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
        let doe = z - era * 146_097; // [0, 146096]
        let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365; // [0, 399]
        let y = yoe + era * 400;
        let doy = doe - (365 * yoe + yoe / 4 - yoe / 100); // [0, 365]
        let mp = (5 * doy + 2) / 153; // [0, 11]
        let d = doy - (153 * mp + 2) / 5 + 1; // [1, 31]
        let m = if mp < 10 { mp + 3 } else { mp - 9 }; // [1, 12]
        let year = if m <= 2 { y + 1 } else { y };
        Date {
            year: year as i32,
            month: m as u32,
            day: d as u32,
        }
    }

    pub fn add_days(&self, delta: i64) -> Date {
        Date::from_days_since_epoch(self.days_since_epoch() + delta)
    }

    pub fn prev_day(&self) -> Date {
        self.add_days(-1)
    }

    pub fn next_day(&self) -> Date {
        self.add_days(1)
    }

    /// Weekday with Monday = 0 … Sunday = 6. 1970-01-01 was a Thursday.
    pub fn weekday(&self) -> u32 {
        (self.days_since_epoch() + 3).rem_euclid(7) as u32
    }

    /// Number of days in the month that contains this date.
    pub fn days_in_this_month(&self) -> u32 {
        days_in_month(self.year, self.month)
    }

    /// `(year, month)` shifted by `delta` months.
    pub fn add_months(year: i32, month: u32, delta: i32) -> (i32, u32) {
        let total = year * 12 + (month as i32 - 1) + delta;
        let new_year = total.div_euclid(12);
        let new_month = total.rem_euclid(12) as u32 + 1;
        (new_year, new_month)
    }

    /// "Sun, 28 Dec 2026"
    pub fn title(&self) -> String {
        format!(
            "{}, {} {} {}",
            WEEKDAY_SHORT[self.weekday() as usize],
            self.day,
            MONTH_SHORT[(self.month - 1) as usize],
            self.year
        )
    }

    /// "28 Dec 2026"
    pub fn short_label(&self) -> String {
        format!(
            "{} {} {}",
            self.day,
            MONTH_SHORT[(self.month - 1) as usize],
            self.year
        )
    }

    /// "December 2026"
    pub fn month_label(year: i32, month: u32) -> String {
        format!("{} {}", MONTH_LONG[(month - 1) as usize], year)
    }

    /// True when this date lies inside the range accepted by TRKR.
    pub fn is_supported(&self) -> bool {
        *self >= MIN_DATE && *self <= MAX_DATE
    }
}

impl fmt::Display for Date {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.to_iso())
    }
}

pub fn is_leap_year(year: i32) -> bool {
    (year % 4 == 0 && year % 100 != 0) || year % 400 == 0
}

pub fn days_in_month(year: i32, month: u32) -> u32 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if is_leap_year(year) {
                29
            } else {
                28
            }
        }
        _ => 0,
    }
}

/// One cell of a month grid shown in the date picker.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DayCell {
    /// Day number shown in the cell ("1".."31"), empty for padding cells.
    pub label: String,
    /// Canonical ISO date of the cell, empty for padding cells.
    pub iso: String,
    /// True for padding cells and for dates outside the selectable range.
    pub disabled: bool,
    pub selected: bool,
    pub is_today: bool,
    pub in_month: bool,
}

/// Builds the 42 cells (6 weeks × 7 days, Monday first) of the month grid for
/// `(year, month)`. Dates after `today` and before [`MIN_DATE`] are disabled.
pub fn month_grid(year: i32, month: u32, today: Date, selected: Date) -> Vec<DayCell> {
    let mut cells = Vec::with_capacity(42);
    let first = Date {
        year,
        month,
        day: 1,
    };
    let leading = first.weekday() as usize; // Monday = 0
    for _ in 0..leading {
        cells.push(DayCell {
            label: String::new(),
            iso: String::new(),
            disabled: true,
            selected: false,
            is_today: false,
            in_month: false,
        });
    }
    for day in 1..=days_in_month(year, month) {
        let date = Date { year, month, day };
        let disabled = date > today || date < MIN_DATE;
        cells.push(DayCell {
            label: day.to_string(),
            iso: date.to_iso(),
            disabled,
            selected: date == selected,
            is_today: date == today,
            in_month: true,
        });
    }
    while cells.len() < 42 {
        cells.push(DayCell {
            label: String::new(),
            iso: String::new(),
            disabled: true,
            selected: false,
            is_today: false,
            in_month: false,
        });
    }
    cells
}

/// Parses the local "now" snapshot produced by the Android layer
/// (`YYYY-MM-DDTHH:MM`). Returns the date and minutes since midnight.
pub fn parse_now_info(s: &str) -> Option<(Date, u32)> {
    let b = s.as_bytes();
    if b.len() != 16 || b[10] != b'T' || b[13] != b':' {
        return None;
    }
    let date = Date::parse_iso(&s[0..10])?;
    let hh: u32 = s[11..13].parse().ok()?;
    let mm: u32 = s[14..16].parse().ok()?;
    if hh > 23 || mm > 59 {
        return None;
    }
    Some((date, hh * 60 + mm))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_valid_and_rejects_invalid_iso_dates() {
        assert_eq!(Date::parse_iso("2025-12-28"), Date::new(2025, 12, 28));
        assert_eq!(Date::parse_iso("2024-02-29"), Date::new(2024, 2, 29));
        assert_eq!(Date::parse_iso("2023-02-29"), None);
        assert_eq!(Date::parse_iso("2025-13-01"), None);
        assert_eq!(Date::parse_iso("2025-00-10"), None);
        assert_eq!(Date::parse_iso("2025-04-31"), None);
        assert_eq!(Date::parse_iso("2025-4-1"), None);
        assert_eq!(Date::parse_iso("2025-04-01 "), None);
        assert_eq!(Date::parse_iso("20250401"), None);
        assert_eq!(Date::parse_iso("abcd-04-01"), None);
    }

    #[test]
    fn iso_round_trip() {
        for iso in ["1970-01-01", "2000-02-29", "2025-12-31", "2100-12-31"] {
            assert_eq!(Date::parse_iso(iso).unwrap().to_iso(), iso);
        }
    }

    #[test]
    fn epoch_and_weekdays() {
        let epoch = Date::new(1970, 1, 1).unwrap();
        assert_eq!(epoch.days_since_epoch(), 0);
        assert_eq!(epoch.weekday(), 3); // Thursday, Monday = 0
        let d = Date::new(2026, 12, 28).unwrap();
        assert_eq!(d.weekday(), 0); // Monday
        assert_eq!(d.title(), "Mon, 28 Dec 2026");
        let d2 = Date::new(2025, 1, 1).unwrap();
        assert_eq!(d2.weekday(), 2); // Wednesday
        assert_eq!(d2.add_days(365).to_iso(), "2026-01-01");
        assert_eq!(d2.prev_day().to_iso(), "2024-12-31");
    }

    #[test]
    fn days_round_trip_across_many_years() {
        let mut d = Date::new(1999, 12, 20).unwrap();
        for _ in 0..3000 {
            let days = d.days_since_epoch();
            assert_eq!(Date::from_days_since_epoch(days), d);
            d = d.next_day();
        }
        // 1999-12-20 + 3000 days: 8 years (2000 and 2004 leap days) reach
        // 2007-12-20 (2922 days), then 78 more days land on 2008-03-07
        // (the 2008 leap day is one of those 78 days).
        assert_eq!(d.to_iso(), "2008-03-07");
    }

    #[test]
    fn month_arithmetic() {
        assert_eq!(Date::add_months(2026, 12, 1), (2027, 1));
        assert_eq!(Date::add_months(2026, 1, -1), (2025, 12));
        assert_eq!(Date::add_months(2026, 1, -12), (2025, 1));
        assert_eq!(Date::add_months(2026, 12, -25), (2024, 11));
    }

    #[test]
    fn month_grid_layout() {
        // December 2026 starts on a Tuesday (Monday = 0 -> index 1).
        let today = Date::new(2026, 12, 28).unwrap();
        let selected = Date::new(2026, 12, 10).unwrap();
        let grid = month_grid(2026, 12, today, selected);
        assert_eq!(grid.len(), 42);
        assert_eq!(grid[0].label, "");
        assert!(grid[0].disabled);
        assert_eq!(grid[1].label, "1");
        assert_eq!(grid[1].iso, "2026-12-01");
        assert!(!grid[1].disabled);
        // 10th of December is at index 1 + 9.
        assert!(grid[10].selected);
        assert_eq!(grid[10].iso, "2026-12-10");
        // 28th is today and at index 1 + 27.
        assert!(grid[28].is_today);
        assert!(!grid[28].disabled);
        // 29th and later are in the future -> locked.
        assert!(grid[29].disabled);
        assert!(grid[41].disabled);
        // Grid ends with padding after the 31st (index 1 + 30 = 31).
        assert_eq!(grid[31].iso, "2026-12-31");
        assert_eq!(grid[32].label, "");
        assert!(grid[32].disabled);
    }

    #[test]
    fn month_grid_disables_dates_before_min_date() {
        let today = Date::new(2026, 12, 28).unwrap();
        let grid = month_grid(1969, 12, today, today);
        assert!(grid.iter().all(|c| c.disabled));
        let grid = month_grid(1970, 1, today, today);
        assert_eq!(grid[3].iso, "1970-01-01"); // 1970-01-01 was a Thursday
        assert!(!grid[3].disabled);
    }

    #[test]
    fn now_info_parsing() {
        let (d, m) = parse_now_info("2026-12-28T14:05").unwrap();
        assert_eq!(d, Date::new(2026, 12, 28).unwrap());
        assert_eq!(m, 14 * 60 + 5);
        assert!(parse_now_info("2026-12-28 14:05").is_none());
        assert!(parse_now_info("2026-12-28T24:00").is_none());
        assert!(parse_now_info("2026-12-28T14:60").is_none());
        assert!(parse_now_info("2026-12-28T14:05:00").is_none());
        assert!(parse_now_info("").is_none());
    }
}
