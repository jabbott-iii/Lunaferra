//! Dates: what C's `gmtime`, `localtime`, `mktime`, and `strftime` do for `os.date` and `os.time`,
//! as glibc does it in the C locale, on Lunaferra's own calendar arithmetic. It is a module of its
//! own because none of it touches the VM: it turns seconds since the Unix epoch into a broken-down
//! time, a [`Tm`], and back, and writes a [`Tm`] by a format.
//!
//! The calendar is the proleptic Gregorian one, every day 86,400 seconds long, as POSIX counts
//! time. A broken-down time's year less 1900, C's `tm_year`, must fit in an `i32`, as glibc's
//! `gmtime` requires, so the years run from -2,147,481,748 to 2,147,485,547. Some conversions write
//! the year as glibc computes it in an `int`, which wraps past 2,147,483,647, and this module wraps
//! it the same way, so that `os.date` writes what PUC-Rio Lua 5.5.1 writes on Linux.

use std::borrow::Cow;

use lunaferra_vm::{Error, Zone};

/// The seconds in a day.
const DAY: i64 = 86_400;

/// The year C's `tm_year` counts from.
const YEAR_BASE: i64 = 1900;

/// The most bytes one conversion of `strftime` may write: PUC-Rio Lua 5.5.1's `SIZETIMEFMT`, 250,
/// less the zero that ends a C string. A longer one writes nothing, as `strftime` returns 0.
const MOST_PER_CONVERSION: usize = 249;

/// The step and the reach of `mktime`'s search for a time whose daylight saving time is the one a
/// date table asks for: about a week, and about eight and a half years on either side, glibc's
/// `stride` and `duration_max / 2 + stride`.
const DST_STRIDE: i64 = 601_200;
const DST_REACH: i64 = 536_454_000 / 2 + DST_STRIDE;

/// The conversions `os.date` accepts, as PUC-Rio Lua 5.5.1's `LUA_STRFTIMEOPTIONS` lists them for
/// C99: the one-character ones, then the two-character ones with the `E` and `O` modifiers.
const ONE: &[u8] = b"aAbBcCdDeFgGhHIjmMnprRStTuUVwWxXyYzZ%";
const TWO: [&[u8]; 19] = [
    b"Ec", b"EC", b"Ex", b"EX", b"Ey", b"EY", b"Od", b"Oe", b"OH", b"OI", b"Om", b"OM", b"OS",
    b"Ou", b"OU", b"OV", b"Ow", b"OW", b"Oy",
];

/// The days of the week and the months, as the C locale names them.
const WEEKDAYS: [&str; 7] = [
    "Sunday",
    "Monday",
    "Tuesday",
    "Wednesday",
    "Thursday",
    "Friday",
    "Saturday",
];
const MONTHS: [&str; 12] = [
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

/// A broken-down time, as C's `struct tm` holds it, with the year in full and the month from 1, as
/// a date table holds them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Tm {
    /// The year in full, such as 1970.
    pub(crate) year: i64,
    /// The month, from 1 to 12.
    pub(crate) month: i64,
    /// The day of the month, from 1 to 31.
    pub(crate) day: i64,
    /// The hour, from 0 to 23.
    pub(crate) hour: i64,
    /// The minute, from 0 to 59.
    pub(crate) minute: i64,
    /// The second, from 0 to 59.
    pub(crate) second: i64,
    /// The day of the year, from 0 for January 1 to 365.
    pub(crate) yday: i64,
    /// The day of the week, from 0 for Sunday to 6.
    pub(crate) wday: i64,
    /// Whether daylight saving time is on.
    pub(crate) dst: bool,
    /// The seconds local time is ahead of UTC.
    pub(crate) offset: i64,
    /// The zone's name, which `%Z` writes.
    pub(crate) zone: Cow<'static, str>,
}

/// Returns the days from 1970-01-01 to `month`/`day` of `year`, in the proleptic Gregorian
/// calendar, as Howard Hinnant's `days_from_civil` counts them; `month` is from 1 to 12.
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let year_of_era = year.rem_euclid(400);
    let shifted_month = (month + 9) % 12;
    let day_of_year = (153 * shifted_month + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

/// Returns the year, the month from 1, and the day of the day `days` after 1970-01-01, as Howard
/// Hinnant's `civil_from_days` finds them.
fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let days = days + 719_468;
    let era = days.div_euclid(146_097);
    let day_of_era = days.rem_euclid(146_097);
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let shifted_month = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * shifted_month + 2) / 5 + 1;
    let month = if shifted_month < 10 {
        shifted_month + 3
    } else {
        shifted_month - 9
    };
    let year = year_of_era + era * 400;
    (if month <= 2 { year + 1 } else { year }, month, day)
}

/// Returns whether `year` is a leap year.
const fn is_leap(year: i64) -> bool {
    year % 4 == 0 && (year % 100 != 0 || year % 400 == 0)
}

/// Returns the broken-down time `seconds` after the epoch, with `zone`'s daylight saving time,
/// offset, and name, or `None` when its `tm_year` doesn't fit in an `i32`, as `gmtime` refuses it.
fn broken_down(seconds: i64, zone: &Zone) -> Option<Tm> {
    let days = seconds.div_euclid(DAY);
    let of_day = seconds.rem_euclid(DAY);
    let (year, month, day) = civil_from_days(days);
    i32::try_from(year - YEAR_BASE).ok()?;
    Some(Tm {
        year,
        month,
        day,
        hour: of_day / 3600,
        minute: of_day / 60 % 60,
        second: of_day % 60,
        yday: days - days_from_civil(year, 1, 1),
        wday: (days + 4).rem_euclid(7),
        dst: zone.dst,
        offset: i64::from(zone.offset),
        zone: zone.name.clone(),
    })
}

/// Returns the broken-down time of `time`, in seconds since the epoch, in UTC, as glibc's `gmtime`
/// gives it, named `GMT`, or `None` when its year can't be represented.
pub(crate) fn utc(time: i64) -> Option<Tm> {
    broken_down(time, &Zone::new(0, false, "GMT"))
}

/// Returns the broken-down local time of `time`, in seconds since the epoch, in `zone`, the zone
/// at `time`, as `localtime` gives it, or `None` when its year can't be represented.
pub(crate) fn local(time: i64, zone: &Zone) -> Option<Tm> {
    time.checked_add(i64::from(zone.offset))
        .and_then(|seconds| broken_down(seconds, zone))
}

/// The fields of a date table that `os.time` reads, each as C's `struct tm` holds it: the year less
/// 1900 and the month from 0, each an `i32`, as PUC-Rio's `getfield` leaves them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Fields {
    pub(crate) year: i32,
    pub(crate) month: i32,
    pub(crate) day: i32,
    pub(crate) hour: i32,
    pub(crate) minute: i32,
    pub(crate) second: i32,
    /// Whether daylight saving time is on, or `None` when the table doesn't say.
    pub(crate) dst: Option<bool>,
}

/// Returns the seconds since the epoch of the local time that `fields` give, and its broken-down
/// time with every field in range, as glibc's `mktime` does: a field past its range carries into
/// the next, so the 32nd of January is the 1st of February. The zone at each time comes from
/// `zone`. Returns `None` when the time's year can't be represented. The time -1 is returned too,
/// though `mktime` can't tell it from its error, so that the caller refuses it after writing the
/// fields back, as PUC-Rio Lua 5.5.1 does.
///
/// When the fields ask for a daylight saving time that the zone doesn't have at that time, the
/// offset comes from the nearest time within about eight and a half years that has it, or else the
/// time moves by an hour, as glibc moves it.
pub(crate) fn make_time(fields: Fields, zone: impl Fn(i64) -> Zone) -> Option<(i64, Tm)> {
    let month = i64::from(fields.month);
    let year = i64::from(fields.year) + YEAR_BASE + month.div_euclid(12);
    let days = days_from_civil(year, month.rem_euclid(12) + 1, 1) + i64::from(fields.day) - 1;
    // Each field is a C `int`, so the days stay within 2^40 and the seconds within 2^57: none of
    // this can overflow, and the saturating operations only say what would happen if it could.
    let local = days.saturating_mul(DAY).saturating_add(
        i64::from(fields.hour) * 3600 + i64::from(fields.minute) * 60 + i64::from(fields.second),
    );
    let mut time = settle(local, &zone);
    if let Some(dst) = fields.dst {
        let found = zone(time);
        if found.dst != dst {
            time = with_dst(local, time, dst, &zone).unwrap_or_else(|| {
                // No time near has it: glibc moves the time by the hour the daylight saving time
                // would add or take away.
                if dst {
                    time.saturating_sub(3600)
                } else {
                    time.saturating_add(3600)
                }
            });
        }
    }
    local_tm(time, &zone).map(|broken| (time, broken))
}

/// Returns the broken-down local time of `time` in the zone `zone` gives at it.
fn local_tm(time: i64, zone: &impl Fn(i64) -> Zone) -> Option<Tm> {
    local(time, &zone(time))
}

/// Returns the time whose local time in `zone` is `local` seconds after the epoch: the offset at a
/// first guess, then the offset at the time that gives, until the two agree or three guesses are
/// made, as a time a change of offset skips has no answer.
fn settle(local: i64, zone: &impl Fn(i64) -> Zone) -> i64 {
    let mut time = local;
    let mut offset = None;
    for _ in 0..3 {
        let found = i64::from(zone(time).offset);
        if offset == Some(found) {
            break;
        }
        offset = Some(found);
        // An offset is a C `int`, and `local` stays within 2^57, so this can't overflow.
        time = local.saturating_sub(found);
    }
    time
}

/// Returns the time whose local time is `local`, under the offset of the nearest time to `time`
/// whose daylight saving time is `dst`, searched a week at a time on either side, as glibc's
/// `mktime` searches, or `None` when none within reach has it.
fn with_dst(local: i64, time: i64, dst: bool, zone: &impl Fn(i64) -> Zone) -> Option<i64> {
    (1..)
        .map(|step| step * DST_STRIDE)
        .take_while(|&delta| delta < DST_REACH)
        .flat_map(|delta| [-delta, delta])
        .filter_map(|delta| time.checked_add(delta))
        .map(zone)
        .find(|found| found.dst == dst)
        .and_then(|found| local.checked_sub(i64::from(found.offset)))
}

/// Returns `value` wrapped into an `i32`, as glibc's `strftime` computes a year in an `int`.
fn wrap_i32(value: i64) -> i64 {
    let low = i64::from(i32::MIN);
    (value - low).rem_euclid(1 << 32) + low
}

/// Returns the days from the start of the ISO 8601 week-numbering year to the day whose day of
/// the year is `yday` and day of the week `wday`, as glibc's `iso_week_days` counts them: negative
/// when the day belongs to the year before.
const fn iso_week_days(yday: i64, wday: i64) -> i64 {
    // Monday starts a week, and the week with the year's first Thursday is its first.
    let big_enough_multiple_of_7 = (366 / 7 + 2) * 7;
    yday - (yday - wday + 4 + big_enough_multiple_of_7) % 7 + 4 - 1
}

/// Returns the ISO 8601 week-numbering year of `tm` and the days from its start, as glibc's
/// `strftime` finds them for `%G`, `%g`, and `%V`.
fn iso_week(tm: &Tm) -> (i64, i64) {
    let days = iso_week_days(tm.yday, tm.wday);
    if days < 0 {
        let year = tm.year - 1;
        let length = if is_leap(year) { 366 } else { 365 };
        (year, iso_week_days(tm.yday + length, tm.wday))
    } else {
        let length = if is_leap(tm.year) { 366 } else { 365 };
        let next = iso_week_days(tm.yday - length, tm.wday);
        if next >= 0 {
            (tm.year + 1, next)
        } else {
            (tm.year, days)
        }
    }
}

/// Returns the length of the conversion at the start of `rest`, the format after a `%`, as
/// PUC-Rio's `checkoption` finds it, or `None` when it names none.
fn conversion(rest: &[u8]) -> Option<usize> {
    if rest.first().is_some_and(|byte| ONE.contains(byte)) {
        Some(1)
    } else if rest.get(..2).is_some_and(|start| TWO.contains(&start)) {
        Some(2)
    } else {
        None
    }
}

/// Writes `tm` by `format`, as PUC-Rio Lua 5.5.1's `os_date` writes it through `strftime` in the C
/// locale: each byte that isn't part of a conversion as it is, and each conversion as glibc writes
/// it. Before the result grows, `room` gets the bytes it grows by, so that the caller counts them
/// against its limits first, and its error stops the writing.
///
/// Returns the result, or else the conversion that names none, from its `%` to the end of the
/// format or to its first zero byte, as the error names it.
///
/// # Errors
///
/// Returns the error of `room`.
pub(crate) fn format(
    format: &[u8],
    tm: &Tm,
    mut room: impl FnMut(usize) -> Result<(), Error>,
) -> Result<Result<Vec<u8>, Vec<u8>>, Error> {
    let mut written = Vec::new();
    let mut rest = format;
    while !rest.is_empty() {
        let plain = rest
            .iter()
            .position(|&byte| byte == b'%')
            .unwrap_or(rest.len());
        let (bytes, after) = rest.split_at(plain);
        room(bytes.len())?;
        written.extend_from_slice(bytes);
        let Some(after) = after.get(1..) else {
            break;
        };
        let Some(length) = conversion(after) else {
            let end = after.iter().position(|&b| b == 0).unwrap_or(after.len());
            return Ok(Err([b"%", &after[..end]].concat()));
        };
        // A two-character conversion's modifier changes nothing in the C locale.
        let piece = convert(after[length - 1], tm);
        if piece.len() <= MOST_PER_CONVERSION {
            room(piece.len())?;
            written.extend_from_slice(piece.as_bytes());
        }
        rest = &after[length..];
    }
    Ok(Ok(written))
}

/// Returns `tm` written by the conversion `letter`, as glibc's `strftime` writes it in the C
/// locale.
fn convert(letter: u8, tm: &Tm) -> String {
    let year = wrap_i32(tm.year);
    let hour12 = match tm.hour % 12 {
        0 => 12,
        hour => hour,
    };
    let weekday = WEEKDAYS
        .get(usize::try_from(tm.wday).unwrap_or(0))
        .copied()
        .unwrap_or_default();
    let month = MONTHS
        .get(usize::try_from(tm.month - 1).unwrap_or(0))
        .copied()
        .unwrap_or_default();
    match letter {
        b'a' => weekday[..3].to_owned(),
        b'A' => weekday.to_owned(),
        b'b' | b'h' => month[..3].to_owned(),
        b'B' => month.to_owned(),
        b'c' => format!(
            "{} {} {:2} {:02}:{:02}:{:02} {year}",
            &weekday[..3],
            &month[..3],
            tm.day,
            tm.hour,
            tm.minute,
            tm.second
        ),
        b'C' => year.div_euclid(100).to_string(),
        b'd' => format!("{:02}", tm.day),
        b'D' | b'x' => format!(
            "{:02}/{:02}/{:02}",
            tm.month,
            tm.day,
            tm.year.rem_euclid(100)
        ),
        b'e' => format!("{:2}", tm.day),
        b'F' => format!("{year}-{:02}-{:02}", tm.month, tm.day),
        b'g' => format!("{:02}", wrap_i32(iso_week(tm).0).rem_euclid(100)),
        b'G' => wrap_i32(iso_week(tm).0).to_string(),
        b'H' => format!("{:02}", tm.hour),
        b'I' => format!("{hour12:02}"),
        b'j' => format!("{:03}", tm.yday + 1),
        b'm' => format!("{:02}", tm.month),
        b'M' => format!("{:02}", tm.minute),
        b'n' => "\n".to_owned(),
        b'p' => (if tm.hour < 12 { "AM" } else { "PM" }).to_owned(),
        b'r' => format!(
            "{hour12:02}:{:02}:{:02} {}",
            tm.minute,
            tm.second,
            if tm.hour < 12 { "AM" } else { "PM" }
        ),
        b'R' => format!("{:02}:{:02}", tm.hour, tm.minute),
        b'S' => format!("{:02}", tm.second),
        b't' => "\t".to_owned(),
        b'T' | b'X' => format!("{:02}:{:02}:{:02}", tm.hour, tm.minute, tm.second),
        b'u' => (if tm.wday == 0 { 7 } else { tm.wday }).to_string(),
        b'U' => format!("{:02}", (tm.yday + 7 - tm.wday) / 7),
        b'V' => format!("{:02}", iso_week(tm).1 / 7 + 1),
        b'w' => tm.wday.to_string(),
        b'W' => format!("{:02}", (tm.yday + 7 - (tm.wday + 6) % 7) / 7),
        b'y' => format!("{:02}", tm.year.rem_euclid(100)),
        b'Y' => year.to_string(),
        b'z' => {
            let sign = if tm.offset < 0 { '-' } else { '+' };
            let minutes = tm.offset.unsigned_abs() / 60;
            format!("{sign}{:02}{:02}", minutes / 60, minutes % 60)
        }
        b'Z' => tm.zone.clone().into_owned(),
        // `%%`, the one conversion left.
        _ => "%".to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Returns `tm` written by `spec`, with room for every byte, or the conversion that names none.
    fn written(spec: &[u8], tm: &Tm) -> Result<Vec<u8>, Vec<u8>> {
        format(spec, tm, |_| Ok(())).unwrap()
    }

    /// Returns `time` in UTC written by `spec`.
    fn utc_text(spec: &str, time: i64) -> String {
        let tm = utc(time).unwrap();
        String::from_utf8(written(spec.as_bytes(), &tm).unwrap()).unwrap()
    }

    /// Returns the fields of a date table that give `year`, `month`, and `day` at noon, with no
    /// daylight saving time asked for.
    fn noon(year: i32, month: i32, day: i32) -> Fields {
        Fields {
            year: year - 1900,
            month: month - 1,
            day,
            hour: 12,
            minute: 0,
            second: 0,
            dst: None,
        }
    }

    #[test]
    fn the_calendar_counts_days_both_ways() {
        for days in (-1_000_000..1_000_000)
            .step_by(997)
            .chain([0, -1, 59, 60, 365, 366])
        {
            let (year, month, day) = civil_from_days(days);
            assert_eq!(days_from_civil(year, month, day), days, "day {days}");
        }
        assert_eq!(civil_from_days(0), (1970, 1, 1));
        assert_eq!(civil_from_days(-1), (1969, 12, 31));
        assert_eq!(civil_from_days(11_016), (2000, 2, 29));
        assert_eq!(days_from_civil(2000, 3, 1), 11_017);
    }

    #[test]
    fn leap_years_follow_the_gregorian_rule() {
        assert!(is_leap(2000) && is_leap(2024) && is_leap(0) && is_leap(-4));
        assert!(!is_leap(1900) && !is_leap(2023) && !is_leap(-1));
    }

    #[test]
    fn utc_breaks_a_time_down_as_gmtime_does() {
        let tm = utc(951_782_400).unwrap();
        assert_eq!(
            (tm.year, tm.month, tm.day, tm.hour, tm.minute, tm.second),
            (2000, 2, 29, 0, 0, 0)
        );
        assert_eq!((tm.yday, tm.wday, tm.dst, tm.offset), (59, 2, false, 0));
        assert_eq!(tm.zone, "GMT");
        let before = utc(-1).unwrap();
        assert_eq!(
            (
                before.year,
                before.month,
                before.day,
                before.hour,
                before.second
            ),
            (1969, 12, 31, 23, 59)
        );
        assert_eq!(before.wday, 3);
    }

    #[test]
    fn a_year_whose_tm_year_passes_an_i32_can_t_be_represented() {
        assert_eq!(utc(-67_768_040_609_740_800).unwrap().year, -2_147_481_748);
        assert_eq!(utc(-67_768_040_609_740_801), None);
        assert_eq!(utc(67_768_036_191_676_799).unwrap().year, 2_147_485_547);
        assert_eq!(utc(67_768_036_191_676_800), None);
        assert_eq!(local(i64::MAX, &Zone::new(1, false, "X")), None);
    }

    #[test]
    fn local_time_adds_the_zone_s_offset_and_takes_its_name() {
        let zone = Zone::new(-7 * 3600, false, "MST");
        let tm = local(0, &zone).unwrap();
        assert_eq!((tm.year, tm.month, tm.day, tm.hour), (1969, 12, 31, 17));
        assert_eq!((tm.offset, &*tm.zone), (-25_200, "MST"));
    }

    #[test]
    fn each_conversion_writes_what_glibc_writes_in_the_c_locale() {
        let cases = [
            ("%a %A %b %B %h", "Thu Thursday Jan January Jan"),
            ("%c", "Thu Jan  1 00:00:00 1970"),
            (
                "%C %y %Y %G %g %V %U %W %j",
                "19 70 1970 1970 70 01 00 00 001",
            ),
            ("%d %e %D %F", "01  1 01/01/70 1970-01-01"),
            (
                "%H %I %M %S %p %r %R %T",
                "00 12 00 00 AM 12:00:00 AM 00:00 00:00:00",
            ),
            ("%u %w %x %X", "4 4 01/01/70 00:00:00"),
            ("%z %Z %%", "+0000 GMT %"),
            ("[%n%t]", "[\n\t]"),
            (
                "%Ec|%EC|%Ex|%EX|%Ey|%EY",
                "Thu Jan  1 00:00:00 1970|19|01/01/70|00:00:00|70|1970",
            ),
            ("%Od %Oe %OH %OI %Om %OM %OS", "01  1 00 12 01 00 00"),
            ("%Ou %OU %OV %Ow %OW %Oy", "4 00 01 4 00 70"),
        ];
        for (spec, written) in cases {
            assert_eq!(utc_text(spec, 0), written, "{spec}");
        }
        assert_eq!(utc_text("%I %p", 43_200), "12 PM");
        assert_eq!(utc_text("%I %p", 46_800), "01 PM");
        assert_eq!(utc_text("%u %a", 259_200), "7 Sun");
    }

    #[test]
    fn iso_weeks_belong_to_the_year_of_their_thursday() {
        // 2009-12-31, a Thursday, is in week 53 of 2009.
        assert_eq!(
            utc_text("%G %g %V %U %W", 1_262_217_600),
            "2009 09 53 52 52"
        );
        // 2010-01-01, a Friday, is still in week 53 of 2009.
        assert_eq!(utc_text("%G %V", 1_262_304_000), "2009 53");
        // 2008-12-29, a Monday, starts week 1 of 2009.
        assert_eq!(utc_text("%G %V", 1_230_508_800), "2009 01");
        // 999-12-31, a Tuesday, is in week 1 of 1000.
        assert_eq!(utc_text("%G %g %V", -30_610_224_001), "1000 00 01");
        // -1-01-01, a Friday, is in week 53 of -2.
        assert_eq!(utc_text("%G %g %V", -62_198_755_200), "-2 98 53");
    }

    #[test]
    fn years_print_without_padding_and_wrap_as_glibc_s_int_does() {
        assert_eq!(
            utc_text("%Y|%C|%y|%F", -62_167_219_201),
            "-1|-1|99|-1-12-31"
        );
        assert_eq!(utc_text("%Y|%C|%y", -30_610_224_001), "999|9|99");
        assert_eq!(utc_text("%Y|%C|%y", 253_402_300_800), "10000|100|00");
        // 2147483648-01-01: glibc's `int` wraps the year, but not `%y`'s.
        let wrapped = "%Y|%C|%y|%G|%g|%c";
        assert_eq!(
            utc_text(wrapped, 67_767_976_233_532_800),
            "-2147483648|-21474837|48|-2147483648|52|Wed Jan  1 00:00:00 -2147483648"
        );
        // 2147483647-12-31, a Tuesday, is in week 1 of the next ISO year, which wraps.
        assert_eq!(
            utc_text("%Y|%G|%g|%V", 67_767_976_233_532_799),
            "2147483647|-2147483648|52|01"
        );
        assert_eq!(
            utc_text("%Y|%C|%y", -67_768_040_609_740_800),
            "-2147481748|-21474818|52"
        );
    }

    #[test]
    fn the_offset_prints_in_hours_and_minutes() {
        let at = |offset| {
            let tm = local(0, &Zone::new(offset, true, "Z")).unwrap();
            String::from_utf8(written(b"%z", &tm).unwrap()).unwrap()
        };
        assert_eq!(at(-25_200), "-0700");
        assert_eq!(at(19_800), "+0530");
        assert_eq!(at(-59), "-0000");
        // glibc's `strftime` writes the hours times 100 plus the minutes, at least four digits.
        assert_eq!(at(-360_000), "-10000");
        assert_eq!(at(360_300), "+10005");
        assert_eq!(at(i32::MIN), "-59652314");
        assert_eq!(at(i32::MAX), "+59652314");
    }

    #[test]
    fn a_conversion_longer_than_strftime_s_buffer_writes_nothing() {
        let tm = local(0, &Zone::new(0, false, "x".repeat(250))).unwrap();
        assert_eq!(written(b"[%Z]", &tm).unwrap(), b"[]");
        let tm = local(0, &Zone::new(0, false, "x".repeat(249))).unwrap();
        assert_eq!(written(b"%Z", &tm).unwrap().len(), 249);
    }

    #[test]
    fn an_unknown_conversion_is_named_to_the_end_or_to_a_zero() {
        let tm = utc(0).unwrap();
        assert_eq!(written(b"%Q hello", &tm), Err(b"%Q hello".to_vec()));
        assert_eq!(written(b"x%Q\0junk", &tm), Err(b"%Q".to_vec()));
        assert_eq!(written(b"%", &tm), Err(b"%".to_vec()));
        assert_eq!(written(b"%E", &tm), Err(b"%E".to_vec()));
        assert_eq!(written(b"%Ez", &tm), Err(b"%Ez".to_vec()));
        assert_eq!(written(b"%O", &tm), Err(b"%O".to_vec()));
        assert_eq!(written(b"a\0b%Y", &tm), Ok(b"a\0b1970".to_vec()));
    }

    #[test]
    fn the_result_grows_only_after_room_is_made_for_it() {
        let tm = utc(0).unwrap();
        let mut asked = Vec::new();
        let result = format(b"ab%Y%%c%", &tm, |bytes| {
            asked.push(bytes);
            Ok(())
        });
        assert_eq!(result, Ok(Err(b"%".to_vec())));
        assert_eq!(asked, [2, 4, 0, 1, 1]);
        let stopped = format(b"abc%Y", &tm, |bytes| {
            if bytes == 4 {
                Err(Error::InstructionLimit { limit: 3 })
            } else {
                Ok(())
            }
        });
        assert_eq!(stopped, Err(Error::InstructionLimit { limit: 3 }));
    }

    #[test]
    fn make_time_carries_each_field_into_the_next() {
        let utc_zone = |_| Zone::UTC;
        assert_eq!(
            make_time(noon(2000, 1, 1), utc_zone).unwrap().0,
            946_728_000
        );
        let fields = Fields {
            year: 100,
            month: 12,
            day: 32,
            hour: 25,
            minute: 61,
            second: -1,
            dst: None,
        };
        let (time, tm) = make_time(fields, utc_zone).unwrap();
        assert_eq!(time, 981_079_259);
        assert_eq!(
            (tm.year, tm.month, tm.day, tm.hour, tm.minute, tm.second),
            (2001, 2, 2, 2, 0, 59)
        );
        assert_eq!((tm.yday, tm.wday, tm.dst), (32, 5, false));
        let back = Fields {
            month: -1,
            ..noon(2000, 1, 1)
        };
        assert_eq!(make_time(back, utc_zone).unwrap().1.month, 12);
    }

    #[test]
    fn make_time_refuses_a_year_past_tm_year_but_gives_the_time_minus_one() {
        let utc_zone = |_| Zone::UTC;
        let last = Fields {
            year: i32::MAX,
            month: 11,
            day: 31,
            hour: 23,
            minute: 59,
            second: 59,
            dst: None,
        };
        assert_eq!(make_time(last, utc_zone).unwrap().0, 67_768_036_191_676_799);
        let past = Fields { second: 60, ..last };
        assert_eq!(make_time(past, utc_zone), None);
        let minus_one = Fields {
            year: 69,
            month: 11,
            day: 31,
            hour: 23,
            minute: 59,
            second: 59,
            dst: None,
        };
        let (time, tm) = make_time(minus_one, utc_zone).unwrap();
        assert_eq!((time, tm.year, tm.second), (-1, 1969, 59));
        let extreme = Fields {
            year: i32::MAX,
            month: i32::MAX,
            day: i32::MAX,
            hour: i32::MAX,
            minute: i32::MAX,
            second: i32::MAX,
            dst: None,
        };
        assert_eq!(make_time(extreme, utc_zone), None);
    }

    #[test]
    fn make_time_moves_an_hour_when_no_time_near_has_the_daylight_saving_time_asked_for() {
        let utc_zone = |_| Zone::UTC;
        let summer = Fields {
            dst: Some(true),
            ..noon(2000, 1, 1)
        };
        let (time, tm) = make_time(summer, utc_zone).unwrap();
        assert_eq!((time, tm.hour, tm.dst), (946_724_400, 11, false));
        let always = |_| Zone::new(3600, true, "S");
        let winter = Fields {
            dst: Some(false),
            ..noon(2000, 1, 1)
        };
        assert_eq!(make_time(winter, always).unwrap().0, 946_728_000);
        let asked = Fields {
            dst: Some(false),
            ..noon(2000, 1, 1)
        };
        assert_eq!(make_time(asked, utc_zone).unwrap().0, 946_728_000);
    }

    /// Returns a zone like Mountain Time in the United States: seven hours behind UTC, and six in
    /// daylight saving time, which this rough rule puts from April through October of every year.
    fn mountain(time: i64) -> Zone {
        let month = utc(time).map_or(1, |tm| tm.month);
        if (4..=10).contains(&month) {
            Zone::new(-6 * 3600, true, "MDT")
        } else {
            Zone::new(-7 * 3600, false, "MST")
        }
    }

    #[test]
    fn make_time_finds_the_offset_of_the_zone_at_the_time() {
        let (winter, tm) = make_time(noon(2000, 1, 1), mountain).unwrap();
        assert_eq!(winter, 946_728_000 + 7 * 3600);
        assert_eq!((tm.hour, tm.dst, &*tm.zone), (12, false, "MST"));
        let (summer, tm) = make_time(noon(2000, 7, 1), mountain).unwrap();
        assert_eq!(summer, 962_452_800 + 6 * 3600);
        assert_eq!((tm.hour, tm.dst, &*tm.zone), (12, true, "MDT"));
    }

    #[test]
    fn make_time_takes_the_offset_of_a_time_near_that_has_the_daylight_saving_time_asked_for() {
        let asked = Fields {
            dst: Some(true),
            ..noon(2000, 1, 1)
        };
        let (time, tm) = make_time(asked, mountain).unwrap();
        // Noon under daylight saving time's offset is 11:00 in standard time.
        assert_eq!(time, 946_728_000 + 6 * 3600);
        assert_eq!((tm.hour, tm.dst), (11, false));
    }

    #[test]
    fn settling_gives_up_after_three_guesses_in_a_skipped_hour() {
        // A zone whose offset flips at every guess, as in an hour that a change skips.
        let flipping = |time: i64| Zone::new(if time % 2 == 0 { 3601 } else { 0 }, false, "F");
        assert_eq!(settle(10_000, &flipping), 6399);
    }
}
