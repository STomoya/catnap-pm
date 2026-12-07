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
