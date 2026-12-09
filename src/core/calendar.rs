use jiff::civil::Date;
use jiff::tz::TimeZone;
use jiff::{Timestamp, ToSpan};

use crate::core::Error;

/// Adds calendar days; weekends and holidays count (spec 5.3a). All date arithmetic goes through here.
pub fn add_days(date: Date, days: i64) -> Result<Date, Error> {
    date.checked_add(days.days()).map_err(|_| {
        Error::Validation(format!(
            "{date} plus {days} days is out of the supported date range"
        ))
    })
}

/// Calendar days from `a` to `b`, negative when `b` is earlier.
pub fn days_between(a: Date, b: Date) -> i64 {
    i64::from(a.until(b).map_or(0, |s| s.get_days()))
}

/// Parses `YYYY-MM` and returns its first day plus the Sunday-first weeks that cover the month.
pub fn month_grid(month: &str) -> Result<(Date, Vec<[Date; 7]>), Error> {
    let bad = || Error::Validation("month must be YYYY-MM".into());
    if month.len() != 7 {
        return Err(bad());
    }
    let first: Date = format!("{month}-01").parse().map_err(|_| bad())?;
    let last = first.last_of_month();
    let mut day = add_days(first, -i64::from(first.weekday().to_sunday_zero_offset()))?;
    let mut weeks = Vec::new();
    while day <= last {
        let mut week = [day; 7];
        for (i, slot) in week.iter_mut().enumerate() {
            *slot = add_days(day, i as i64)?;
        }
        day = add_days(day, 7)?;
        weeks.push(week);
    }
    Ok((first, weeks))
}

/// `YYYY-MM` of a date.
pub fn month_of(d: Date) -> String {
    d.strftime("%Y-%m").to_string()
}

/// The first day of the month `by` months away from `month`'s.
pub fn shift_month(month: Date, by: i32) -> Result<Date, Error> {
    month
        .first_of_month()
        .checked_add(by.months())
        .map_err(|_| Error::Validation("month is out of the supported date range".into()))
}

/// Today's date in an IANA time zone, or the host's zone for `"system"`.
pub fn today(tz: &str) -> Result<Date, Error> {
    Ok(today_and_zone(tz)?.0)
}

/// Today's date and the resolved zone name; `"system"` resolves to the host zone's IANA name.
pub fn today_and_zone(tz: &str) -> Result<(Date, String), Error> {
    let zone = if tz == "system" {
        TimeZone::system()
    } else {
        TimeZone::get(tz).map_err(|e| Error::Internal(format!("time zone {tz:?}: {e}")))?
    };
    let name = zone.iana_name().unwrap_or(tz).to_string();
    Ok((Timestamp::now().to_zoned_datetime(zone).date(), name))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dt(s: &str) -> Date {
        s.parse().unwrap()
    }

    #[test]
    fn month_grid_starts_sunday_and_covers_month() {
        let (first, weeks) = month_grid("2026-12").unwrap();
        assert_eq!(first, dt("2026-12-01"));
        assert_eq!(weeks.len(), 5);
        assert_eq!(weeks[0][0], dt("2026-11-29"));
        assert!(weeks.last().unwrap().contains(&dt("2026-12-31")));
        assert!(
            weeks
                .iter()
                .all(|w| w[0].weekday() == jiff::civil::Weekday::Sunday)
        );
    }

    #[test]
    fn month_grid_february_leap_year() {
        let (_, weeks) = month_grid("2028-02").unwrap();
        assert!(weeks.iter().flatten().any(|d| *d == dt("2028-02-29")));
    }

    #[test]
    fn month_grid_six_rows() {
        assert_eq!(month_grid("2026-08").unwrap().1.len(), 6);
    }

    #[test]
    fn month_grid_rejects_bad_input() {
        for bad in ["2026-13", "2026-1", "x", "2026-00", ""] {
            assert!(
                matches!(month_grid(bad), Err(Error::Validation(_))),
                "{bad}"
            );
        }
    }

    #[test]
    fn shift_month_crosses_year() {
        assert_eq!(shift_month(dt("2026-12-01"), 1).unwrap(), dt("2027-01-01"));
        assert_eq!(shift_month(dt("2026-01-01"), -1).unwrap(), dt("2025-12-01"));
        assert_eq!(month_of(dt("2027-01-15")), "2027-01");
    }

    #[test]
    fn days_between_signs() {
        let d = |s: &str| s.parse::<Date>().unwrap();
        assert_eq!(days_between(d("2026-12-01"), d("2026-12-08")), 7);
        assert_eq!(days_between(d("2026-12-08"), d("2026-12-01")), -7);
    }

    #[test]
    fn add_days_crosses_months_and_years() {
        let d = |s: &str| s.parse::<Date>().unwrap();
        assert_eq!(add_days(d("2026-01-31"), 1).unwrap(), d("2026-02-01"));
        assert_eq!(add_days(d("2026-12-31"), 1).unwrap(), d("2027-01-01"));
        assert_eq!(add_days(d("2026-03-01"), -1).unwrap(), d("2026-02-28"));
        assert_eq!(add_days(d("2028-02-28"), 1).unwrap(), d("2028-02-29"));
    }

    #[test]
    fn add_days_out_of_range_is_validation() {
        let max = "9999-12-31".parse::<Date>().unwrap();
        assert_eq!(add_days(max, 1).unwrap_err().code(), "validation");
    }
}
