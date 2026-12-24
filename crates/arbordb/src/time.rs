//! Date/time (de)serialization helpers for the temporal scalar variants.

use crate::{
    codec::Reader,
    error::{AdbError, AdbResult},
};

use chrono::{NaiveTime, TimeDelta};

/// Decodes a [`NaiveTime`] from its seconds-since-midnight and nanoseconds encoding.
pub(crate) fn decode_time(r: &mut Reader<'_>) -> AdbResult<NaiveTime> {
    let secs = r.u32()?;
    let nanos = r.u32()?;

    NaiveTime::from_num_seconds_from_midnight_opt(secs, nanos)
        .ok_or_else(|| AdbError::Corrupt("out-of-range time scalar".into()))
}

/// Decodes a [`TimeDelta`] from its encoding: its whole seconds, then the nanoseconds left, both of its sign.
pub(crate) fn decode_duration(r: &mut Reader<'_>) -> AdbResult<TimeDelta> {
    let secs = i64::from_be_bytes(r.array()?);
    let nanos = i32::from_be_bytes(r.array()?);

    TimeDelta::try_seconds(secs)
        .and_then(|duration| duration.checked_add(&TimeDelta::nanoseconds(i64::from(nanos))))
        .ok_or_else(|| AdbError::Corrupt("out-of-range duration scalar".into()))
}

/// The current wall-clock time as Unix-epoch milliseconds — the on-disk unit.
#[cfg(feature = "entry-timestamps")]
pub(crate) fn timestamp_now() -> i64 {
    chrono::Utc::now().timestamp_millis()
}
