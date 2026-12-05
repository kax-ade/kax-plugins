#![allow(dead_code)]
use cadre_daemon_support::timestamps::format_utc_millis;
use time::{macros::format_description, UtcDateTime};

pub(crate) fn now_nanos() -> i64 {
    i64::try_from(UtcDateTime::now().unix_timestamp_nanos()).unwrap_or_default()
}

pub(crate) fn now_utc_millis() -> String {
    format_utc_millis(UtcDateTime::now())
}

/// Gear Zero timestamps retain the numeric UTC offset and the existing automatic precision.
pub(crate) fn format_utc_rfc3339(at: UtcDateTime) -> String {
    let format = match at.nanosecond() {
        0 => format_description!("[year]-[month]-[day]T[hour]:[minute]:[second]+00:00"),
        ns if ns.is_multiple_of(1_000_000) => {
            format_description!(
                "[year]-[month]-[day]T[hour]:[minute]:[second].[subsecond digits:3]+00:00"
            )
        }
        ns if ns.is_multiple_of(1_000) => {
            format_description!(
                "[year]-[month]-[day]T[hour]:[minute]:[second].[subsecond digits:6]+00:00"
            )
        }
        _ => format_description!(
            "[year]-[month]-[day]T[hour]:[minute]:[second].[subsecond digits:9]+00:00"
        ),
    };
    at.format(format)
        .expect("the timestamp format uses only UTC date and time components")
}

#[cfg(test)]
mod tests {
    use super::*;
    use time::macros::utc_datetime;

    #[test]
    fn gear_zero_timestamp_precision_and_offset_are_preserved() {
        for (at, expected) in [
            (
                utc_datetime!(2026-12-04 01:02:03),
                "2026-12-04T01:02:03+00:00",
            ),
            (
                utc_datetime!(2026-12-04 01:02:03.1),
                "2026-12-04T01:02:03.100+00:00",
            ),
            (
                utc_datetime!(2026-12-04 01:02:03.100001),
                "2026-12-04T01:02:03.100001+00:00",
            ),
            (
                utc_datetime!(2026-12-04 01:02:03.100001010),
                "2026-12-04T01:02:03.100001010+00:00",
            ),
        ] {
            assert_eq!(format_utc_rfc3339(at), expected);
        }
    }
}
