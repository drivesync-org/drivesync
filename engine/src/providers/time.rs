//! Provider timestamps.
use crate::models::DateTime;

/// Providers emit UTC RFC3339 timestamps. Reject other layouts rather than fabricating a time.
pub(crate) fn timestamp(text: &str) -> Option<DateTime> {
    let (date, time) = text.strip_suffix('Z')?.split_once('T')?;
    if date.len() != 10 {
        return None;
    }
    let mut date = date.split('-');
    let year: i32 = date.next()?.parse().ok()?;
    let month: i32 = date.next()?.parse().ok()?;
    let day: i32 = date.next()?.parse().ok()?;
    if date.next().is_some() {
        return None;
    }
    let (clock, fraction) = time.split_once('.').unwrap_or((time, ""));
    if clock.len() != 8 || (time.contains('.') && fraction.is_empty()) {
        return None;
    }
    let mut clock = clock.split(':');
    let hour: i32 = clock.next()?.parse().ok()?;
    let minute: i32 = clock.next()?.parse().ok()?;
    let second: i32 = clock.next()?.parse().ok()?;
    if clock.next().is_some()
        || !(1..=9999).contains(&year)
        || !(1..=12).contains(&month)
        || !(1..=31).contains(&day)
        || !(0..24).contains(&hour)
        || !(0..60).contains(&minute)
        || !(0..60).contains(&second)
        || fraction.len() > 9
        || !fraction.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    tm.tm_year = year - 1900;
    tm.tm_mon = month - 1;
    tm.tm_mday = day;
    tm.tm_hour = hour;
    tm.tm_min = minute;
    tm.tm_sec = second;
    let seconds = unsafe { libc::timegm(&mut tm) };
    if tm.tm_year != year - 1900 || tm.tm_mon != month - 1 || tm.tm_mday != day {
        return None;
    }
    let millis = format!("{fraction:0<3}").get(..3)?.parse::<i64>().ok()?;
    Some(DateTime {
        unix_millis: seconds.checked_mul(1000)?.checked_add(millis)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn utc_precision_and_invalid_calendar_dates() {
        assert_eq!(
            timestamp("1970-01-01T00:00:00.123456Z")
                .unwrap()
                .unix_millis,
            123
        );
        assert_eq!(timestamp("1970-01-01T00:00:00Z").unwrap().unix_millis, 0);
        assert!(timestamp("2026-02-30T00:00:00Z").is_none());
        assert!(timestamp("2026-01-01T00:00:00+03:00").is_none());
    }
}
