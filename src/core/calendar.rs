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

/// Today's date in an IANA time zone, or the host's zone for `"system"`.
pub fn today(tz: &str) -> Result<Date, Error> {
    let zone = if tz == "system" {
        TimeZone::system()
    } else {
        TimeZone::get(tz).map_err(|e| Error::Internal(format!("time zone {tz:?}: {e}")))?
    };
    Ok(Timestamp::now().to_zoned_datetime(zone).date())
}

#[cfg(test)]
mod tests {
    use super::*;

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
