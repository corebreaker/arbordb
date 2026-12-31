//! The temporal scalars in the parts that storage and the index keys hold, and in the texts that an export
//! and Serde write.
//!
//! A date is the number of its day, a time its seconds since midnight, then its nanoseconds past them,
//! and an instant the date and the time that it has in UTC.
//! ArborDb 1.0 wrote the same parts, but took its dates and its times from `chrono`, whose types hold more:
//! those of a year past 9999 or before -9999, and a leap second (`23:59:60`), are out of range here.
//!
//! Those of the standard library have parts of their own. A `Duration` is its seconds, then its nanoseconds past them,
//! and a `SystemTime` its nanoseconds since the Unix epoch, which hold the time of any platform, to any year.

use std::time::{Duration, SystemTime};

use jiff::{
    civil::{Date, Time},
    tz::Offset,
    SignedDuration,
    Timestamp,
};

use crate::{
    codec::Reader,
    error::{AdbError, AdbResult},
};

/// The day numbered 0, the eve of the year 1.
const DAY_ZERO: Date = Date::constant(0, 12, 31);

/// The number of the day on which the Unix epoch begins, 1 January 1970.
const EPOCH_DAY: i64 = 719_163;

/// The seconds of a day.
const DAY_SECONDS: u32 = 24 * 60 * 60;

/// The nanoseconds of a second.
const SECOND_NANOS: i32 = 1_000_000_000;

/// The nanoseconds of 400 years, of 146 097 days: the calendar then goes round, and gives the same dates again.
const CALENDAR_NANOS: i128 = 146_097 * DAY_SECONDS as i128 * SECOND_NANOS as i128;

/// The number of the day of a date.
pub(crate) fn day_number(date: Date) -> i32 {
    // Whole days, of which no date is more than 3 652 424 away.
    (date.duration_since(DAY_ZERO).as_hours() / 24) as i32
}

/// The seconds of a time since midnight, then its nanoseconds past them.
pub(crate) fn time_parts(time: Time) -> (u32, u32) {
    let minutes = i32::from(time.hour()) * 60 + i32::from(time.minute());
    let seconds = minutes * 60 + i32::from(time.second());

    (seconds as u32, time.subsec_nanosecond() as u32)
}

/// The number of the day of an instant in UTC, then the parts of its time on that day, as [`time_parts`] gives them.
pub(crate) fn instant_parts(instant: Timestamp) -> (i32, u32, u32) {
    let (mut seconds, mut nanos) = (instant.as_second(), instant.subsec_nanosecond());

    // Before the epoch, both count backwards, where the parts of a time never do.
    if nanos < 0 {
        seconds -= 1;
        nanos += SECOND_NANOS;
    }

    let day = seconds.div_euclid(i64::from(DAY_SECONDS)) + EPOCH_DAY;
    let seconds = seconds.rem_euclid(i64::from(DAY_SECONDS));

    (day as i32, seconds as u32, nanos as u32)
}

/// Decodes a date from the number of its day.
pub(crate) fn decode_date(r: &mut Reader<'_>) -> AdbResult<Date> {
    let day = i32::from_be_bytes(r.array()?);

    DAY_ZERO
        .checked_add(SignedDuration::from_hours(i64::from(day) * 24))
        .map_err(|_| out_of_range("date"))
}

/// Decodes a time from its [parts](time_parts).
pub(crate) fn decode_time(r: &mut Reader<'_>) -> AdbResult<Time> {
    let (seconds, nanos) = decode_time_parts(r)?;
    let (hour, minute, second) = (seconds / 3600, seconds / 60 % 60, seconds % 60);

    Time::new(hour as i8, minute as i8, second as i8, nanos).map_err(|_| out_of_range("time"))
}

/// Decodes an instant from its [parts](instant_parts).
pub(crate) fn decode_instant(r: &mut Reader<'_>) -> AdbResult<Timestamp> {
    let day = i64::from(i32::from_be_bytes(r.array()?));
    let (seconds, nanos) = decode_time_parts(r)?;
    let since_epoch = (day - EPOCH_DAY) * i64::from(DAY_SECONDS) + i64::from(seconds);

    Timestamp::new(since_epoch, nanos).map_err(|_| out_of_range("datetime"))
}

/// Reads the [parts](time_parts) of a time, which are those of a leap second, or of no time, where it refuses them.
fn decode_time_parts(r: &mut Reader<'_>) -> AdbResult<(u32, i32)> {
    let seconds = r.u32()?;
    let nanos = r.u32()?;

    match i32::try_from(nanos) {
        Ok(nanos) if seconds < DAY_SECONDS && nanos < SECOND_NANOS => Ok((seconds, nanos)),
        _ => Err(out_of_range("time")),
    }
}

/// Decodes a duration from its encoding: its whole seconds, then the nanoseconds left, both of its sign.
pub(crate) fn decode_duration(r: &mut Reader<'_>) -> AdbResult<SignedDuration> {
    let seconds = i64::from_be_bytes(r.array()?);
    let nanos = i32::from_be_bytes(r.array()?);

    SignedDuration::from_secs(seconds)
        .checked_add(SignedDuration::from_nanos(i64::from(nanos)))
        .ok_or_else(|| out_of_range("duration"))
}

/// The duration of `nanos` nanoseconds in all, as an index key holds one.
pub(crate) fn duration_of_nanos(nanos: i128) -> AdbResult<SignedDuration> {
    SignedDuration::try_from_nanos_i128(nanos).ok_or_else(|| out_of_range("duration"))
}

/// Decodes a duration of the standard library: its whole seconds, then the nanoseconds left.
pub(crate) fn decode_std_duration(r: &mut Reader<'_>) -> AdbResult<Duration> {
    let seconds = r.u64()?;
    let nanos = r.u32()?;

    // `Duration::new` would add the seconds that these make to the others, and panic past the last one.
    if nanos >= SECOND_NANOS as u32 {
        return Err(out_of_range("std_duration"));
    }

    Ok(Duration::new(seconds, nanos))
}

/// The nanoseconds of a time of the standard library since the Unix epoch, negative before it.
/// They hold that of any platform, whose seconds take 64 bits at most.
pub(crate) fn nanos_since_epoch(time: SystemTime) -> i128 {
    match time.duration_since(SystemTime::UNIX_EPOCH) {
        Ok(after) => after.as_nanos() as i128,
        Err(before) => -(before.duration().as_nanos() as i128),
    }
}

/// The time of the standard library that stands `nanos` nanoseconds past the Unix epoch, or before it
/// where they are negative, unless it is one that this platform does not hold.
/// Windows, which counts by 100 nanoseconds, leaves the last two digits out.
pub(crate) fn system_time(nanos: i128) -> Option<SystemTime> {
    let (away, second) = (nanos.unsigned_abs(), SECOND_NANOS as u128);
    let away = Duration::new(u64::try_from(away / second).ok()?, (away % second) as u32);

    if nanos < 0 {
        SystemTime::UNIX_EPOCH.checked_sub(away)
    } else {
        SystemTime::UNIX_EPOCH.checked_add(away)
    }
}

/// The refusal of the parts of a `what` that stands out of its range.
#[cold]
fn out_of_range(what: &str) -> AdbError {
    AdbError::Corrupt(format!("out-of-range {what} scalar"))
}

/// The text of a time, as ISO 8601 writes one: `23:59:59.250`.
pub(crate) fn time_text(time: Time) -> String {
    let digits = fraction_digits(time.subsec_nanosecond());

    format!("{time:.digits$}")
}

/// The text of an instant in UTC, as RFC 3339 writes one: `2026-06-28T12:00:00.250+00:00`.
pub(crate) fn instant_text(instant: Timestamp) -> String {
    let digits = fraction_digits(instant.subsec_nanosecond());

    format!("{:.digits$}", instant.display_with_offset(Offset::UTC))
}

/// The text of the time of the standard library that stands `nanos` nanoseconds past the Unix epoch:
/// that of an [instant](instant_text), whatever its year is. One that takes more than four digits has a sign,
/// as one before the year 0 has, and six digits at least: `+014645-06-30T15:06:40+00:00`.
pub(crate) fn system_time_text(nanos: i128) -> String {
    // The same date in the 400 years that begin with the epoch, each of which takes four digits.
    let instant = Timestamp::UNIX_EPOCH + SignedDuration::from_nanos_i128(nanos.rem_euclid(CALENDAR_NANOS));
    let year = nanos.div_euclid(CALENDAR_NANOS) * 400 + i128::from(Offset::UTC.to_datetime(instant).year());

    let text = instant_text(instant);
    let past_year = &text[4..];

    if (0..=9999).contains(&year) {
        format!("{year:04}{past_year}")
    } else {
        format!("{year:+07}{past_year}")
    }
}

/// The digits of a fraction of a second in the text of a time: none for a whole second,
/// else three, six or nine, the fewest that write its nanoseconds whole.
fn fraction_digits(nanos: i32) -> usize {
    match nanos {
        0 => 0,
        _ if nanos % 1_000_000 == 0 => 3,
        _ if nanos % 1_000 == 0 => 6,
        _ => 9,
    }
}

/// The text of a duration, as a decimal number of seconds: `-90.5`.
/// It has a fraction only where the duration has one, so that a whole number of seconds stays an integer.
pub(crate) fn seconds_text(duration: SignedDuration) -> String {
    format!("{}{}", sign(duration), std_seconds_text(duration.unsigned_abs()))
}

/// The text of a duration of the standard library, as [`seconds_text`] writes one: `90.5`.
pub(crate) fn std_seconds_text(duration: Duration) -> String {
    let (seconds, nanos) = (duration.as_secs(), duration.subsec_nanos());

    if nanos == 0 {
        return seconds.to_string();
    }

    let fraction = format!("{nanos:09}");

    format!("{seconds}.{}", fraction.trim_end_matches('0'))
}

/// The text of a duration, as ISO 8601 writes one, in seconds alone: `-PT90.5S`.
#[cfg(feature = "serde")]
pub(crate) fn duration_text(duration: SignedDuration) -> String {
    format!("{}{}", sign(duration), std_duration_text(duration.unsigned_abs()))
}

/// The text of a duration of the standard library, as [`duration_text`] writes one: `PT90.5S`.
#[cfg(feature = "serde")]
pub(crate) fn std_duration_text(duration: Duration) -> String {
    format!("PT{}S", std_seconds_text(duration))
}

/// What begins the text of a duration, before that of its absolute value.
fn sign(duration: SignedDuration) -> &'static str {
    if duration.is_negative() { "-" } else { "" }
}

/// The current wall-clock time as Unix-epoch milliseconds — the on-disk unit.
#[cfg(feature = "entry-timestamps")]
pub(crate) fn timestamp_now() -> i64 {
    Timestamp::now().as_millisecond()
}

#[cfg(test)]
mod tests {
    use jiff::civil::date;

    use super::*;

    #[test]
    fn a_day_keeps_its_number() {
        for (day, number) in [
            (date(1, 1, 1), 1),
            (date(1970, 1, 1), 719_163),
            (date(2026, 6, 21), 739_788),
            (Date::MIN, -3_652_424),
            (Date::MAX, 3_652_059),
        ] {
            assert_eq!(day_number(day), number);
            assert_eq!(decode_date(&mut Reader::new(&number.to_be_bytes())).unwrap(), day);
        }

        assert_eq!(i64::from(day_number(date(1970, 1, 1))), EPOCH_DAY);
    }

    #[test]
    fn an_instant_has_the_parts_of_its_date_and_its_time_in_utc() {
        for (seconds, nanos) in [
            (0, 0),
            (0, 1),
            (-1, 0),
            (-1, 999_999_999),
            (-86_400, 0),
            (-86_401, 1),
            (1_782_045_015, 250_000_000),
            (Timestamp::MIN.as_second(), 0),
            (Timestamp::MAX.as_second(), 999_999_999),
        ] {
            let instant = Timestamp::new(seconds, nanos).unwrap();
            let utc = Offset::UTC.to_datetime(instant);
            let (day, seconds, nanos) = instant_parts(instant);

            assert_eq!(day, day_number(utc.date()), "{instant}");
            assert_eq!((seconds, nanos), time_parts(utc.time()), "{instant}");

            let parts = [day.to_be_bytes(), seconds.to_be_bytes(), nanos.to_be_bytes()].concat();
            assert_eq!(decode_instant(&mut Reader::new(&parts)).unwrap(), instant);
            assert_eq!(decode_time(&mut Reader::new(&parts[4..])).unwrap(), utc.time());
        }
    }

    #[test]
    fn a_fraction_of_a_second_takes_three_digits_six_or_nine() {
        for (nanos, time, instant) in [
            (0, "01:02:03", "1970-01-01T00:00:00+00:00"),
            (250_000_000, "01:02:03.250", "1970-01-01T00:00:00.250+00:00"),
            (4_000, "01:02:03.000004", "1970-01-01T00:00:00.000004+00:00"),
            (100, "01:02:03.000000100", "1970-01-01T00:00:00.000000100+00:00"),
        ] {
            assert_eq!(time_text(Time::constant(1, 2, 3, nanos)), time);
            assert_eq!(instant_text(Timestamp::new(0, nanos).unwrap()), instant);
        }

        // Before the epoch, the fraction still counts from the second before it.
        let before = Timestamp::new(-1, 250_000_000).unwrap();
        assert_eq!(instant_text(before), "1969-12-31T23:59:59.250+00:00");
    }

    #[test]
    fn a_duration_is_written_in_seconds() {
        for (duration, seconds) in [
            (SignedDuration::ZERO, "0"),
            (SignedDuration::from_hours(-1), "-3600"),
            (SignedDuration::from_millis(1_500), "1.5"),
            (SignedDuration::from_millis(-500), "-0.5"),
            (SignedDuration::from_millis(-90_500), "-90.5"),
            (SignedDuration::from_nanos(1), "0.000000001"),
            (SignedDuration::MIN, "-9223372036854775808.999999999"),
        ] {
            assert_eq!(seconds_text(duration), seconds);
        }
    }

    #[test]
    fn a_duration_of_the_standard_library_is_written_in_seconds_too() {
        for (duration, seconds) in [
            (Duration::ZERO, "0"),
            (Duration::from_hours(1), "3600"),
            (Duration::from_millis(90_500), "90.5"),
            (Duration::from_nanos(1), "0.000000001"),
            (Duration::MAX, "18446744073709551615.999999999"),
        ] {
            assert_eq!(std_seconds_text(duration), seconds);

            #[cfg(feature = "serde")]
            assert_eq!(std_duration_text(duration), format!("PT{seconds}S"));
        }
    }

    #[test]
    fn a_time_of_the_standard_library_has_the_text_of_the_instant_that_it_is() {
        let day = CALENDAR_NANOS / 146_097;
        let (first, last) = (Timestamp::MIN.as_nanosecond(), Timestamp::MAX.as_nanosecond());

        for nanos in [
            0,
            1,
            -1,
            250_000_000,
            -750_000_000,
            1_782_648_000_000_000_000,
            // On either side of 400 years, then of the years 0 and 1.
            CALENDAR_NANOS - 1,
            CALENDAR_NANOS,
            -CALENDAR_NANOS - 1,
            -CALENDAR_NANOS,
            -719_528 * day - 1,
            -719_528 * day,
            -719_162 * day - 1,
            -719_162 * day,
            first,
            last,
        ] {
            let instant = Timestamp::from_nanosecond(nanos).unwrap();

            assert_eq!(system_time_text(nanos), instant_text(instant));
        }

        // An instant of `jiff` ends before the first of these, whose year takes four digits still.
        for (nanos, text) in [
            (last + 1, "9999-12-30T22:00:01+00:00"),
            (2_932_897 * day - 1, "9999-12-31T23:59:59.999999999+00:00"),
            (2_932_897 * day, "+010000-01-01T00:00:00+00:00"),
            (400_000_000_000 * 1_000_000_000, "+014645-06-30T15:06:40+00:00"),
            (i128::MAX, "+5391559471918239498981-03-22T13:41:55.884105727+00:00"),
            (i128::MIN, "-5391559471918239495042-10-11T10:18:04.115894272+00:00"),
        ] {
            assert_eq!(system_time_text(nanos), text);
        }
    }

    #[test]
    fn a_time_of_the_standard_library_goes_to_its_nanoseconds_and_back() {
        // Windows counts by 100 nanoseconds, from the year 1601 on.
        for nanos in [
            0,
            100,
            -100,
            1_000_000_000,
            -1_000_000_000,
            1_782_045_015_123_456_700,
            -11_644_473_600_000_000_000,
            400_000_000_000 * 1_000_000_000,
        ] {
            assert_eq!(nanos_since_epoch(system_time(nanos).unwrap()), nanos);
        }

        let second = SystemTime::UNIX_EPOCH + Duration::from_secs(1);
        assert_eq!(system_time(1_000_000_000), Some(second));
        assert_eq!(
            system_time(-1_000_000_000),
            Some(SystemTime::UNIX_EPOCH - Duration::from_secs(1))
        );

        // Neither the seconds of any platform reach these times, nor those of a duration the last ones.
        let past_all = i128::from(i64::MAX) * 1_000_000_000 + 1_000_000_000;
        for nanos in [past_all, -past_all * 2, i128::MAX, i128::MIN] {
            assert_eq!(system_time(nanos), None, "{nanos}");
        }
    }

    #[cfg(feature = "serde")]
    #[test]
    fn a_duration_reads_back_from_its_iso_text() {
        for (duration, text) in [
            (SignedDuration::ZERO, "PT0S"),
            (SignedDuration::from_secs(5), "PT5S"),
            (SignedDuration::from_hours(24), "PT86400S"),
            (SignedDuration::from_millis(-500), "-PT0.5S"),
            (SignedDuration::from_millis(-90_500), "-PT90.5S"),
            (SignedDuration::MAX, "PT9223372036854775807.999999999S"),
        ] {
            assert_eq!(duration_text(duration), text);
            assert_eq!(text.parse::<SignedDuration>().unwrap(), duration);
        }
    }

    #[cfg(feature = "entry-timestamps")]
    #[test]
    fn the_time_now_is_in_milliseconds_since_the_unix_epoch() {
        let clock = std::time::SystemTime::UNIX_EPOCH.elapsed().unwrap().as_millis() as i64;

        // In any other unit, the two would be years apart.
        assert!((timestamp_now() - clock).abs() < 60_000);
    }
}
