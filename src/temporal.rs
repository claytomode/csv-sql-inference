//! Strict, allocation-free recognizers for dates, times and timestamps.
//!
//! Only the exact shapes the inference engine accepts are recognized, and every component is
//! range-checked (including leap years), so `2023-02-29` or `24:00:00` are rejected.

/// Returns `true` for a valid calendar date in the form `YYYY-MM-DD` (year 0001–9999).
pub(crate) fn is_date(value: &str) -> bool {
    parse_date(value.as_bytes()).is_some()
}

/// Returns `true` for `YYYY-MM-DD HH:MM:SS[.fraction]`, with a space or `T` separator and
/// 1 to 9 fractional digits.
pub(crate) fn is_datetime(value: &str) -> bool {
    let b = value.as_bytes();
    if b.len() < 19 || !matches!(b[10], b' ' | b'T') {
        return false;
    }
    parse_date(&b[..10]).is_some() && parse_time(&b[11..]) == Some(b.len() - 11)
}

/// Returns `true` for a timestamp as accepted by [`is_datetime`] followed by a UTC offset:
/// `Z`, `±HH`, `±HHMM` or `±HH:MM`.
pub(crate) fn is_datetime_tz(value: &str) -> bool {
    let b = value.as_bytes();
    if b.len() < 20 || !matches!(b[10], b' ' | b'T') || parse_date(&b[..10]).is_none() {
        return false;
    }
    parse_time(&b[11..]).is_some_and(|n| is_offset(&b[11 + n..]))
}

/// Returns `true` for a time of day: `H:MM` or `HH:MM`, optionally followed by `:SS` and a
/// fraction of 1 to 9 digits.
pub(crate) fn is_time(value: &str) -> bool {
    let b = value.as_bytes();
    let h_len = if b.get(1) == Some(&b':') { 1 } else { 2 };
    if b.len() < h_len + 3 || b[h_len] != b':' {
        return false;
    }
    let (Some(h), Some(m)) = (digits(&b[..h_len]), digits(&b[h_len + 1..h_len + 3])) else {
        return false;
    };
    if h > 23 || m > 59 {
        return false;
    }
    match &b[h_len + 3..] {
        [] => true,
        [b':', s1, s2, fraction @ ..] => {
            digits(&[*s1, *s2]).is_some_and(|s| s <= 59)
                && match fraction {
                    [] => true,
                    [b'.', f @ ..] => {
                        (1..=9).contains(&f.len()) && f.iter().all(u8::is_ascii_digit)
                    }
                    _ => false,
                }
        }
        _ => false,
    }
}

/// Which day/month orders a `D/M/YYYY`-style date is valid in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct SlashDate {
    /// Valid as month, day, year (`12/31/2024`).
    pub(crate) month_first: bool,
    /// Valid as day, month, year (`31/12/2024`).
    pub(crate) day_first: bool,
}

/// Parses a date written as two 1- or 2-digit numbers and a 4-digit year, separated by the same
/// `/`, `-` or `.` twice (`1/15/2024`, `15.01.2024`), returning the orders it is a real date in.
pub(crate) fn parse_slash_date(value: &str) -> Option<SlashDate> {
    let b = value.as_bytes();
    let first = b.iter().position(|c| !c.is_ascii_digit())?;
    let sep = b[first];
    if !(1..=2).contains(&first) || !matches!(sep, b'/' | b'-' | b'.') {
        return None;
    }
    let rest = &b[first + 1..];
    let second = rest.iter().position(|c| !c.is_ascii_digit())?;
    if !(1..=2).contains(&second) || rest[second] != sep {
        return None;
    }
    let year_part = &rest[second + 1..];
    if year_part.len() != 4 {
        return None;
    }
    let (a, m, year) = (
        digits(&b[..first])?,
        digits(&rest[..second])?,
        digits(year_part)?,
    );
    let valid = |month: u32, day: u32| {
        year >= 1 && (1..=12).contains(&month) && day >= 1 && day <= days_in_month(year, month)
    };
    let date = SlashDate {
        month_first: valid(a, m),
        day_first: valid(m, a),
    };
    (date.month_first || date.day_first).then_some(date)
}

fn is_offset(b: &[u8]) -> bool {
    match b {
        [b'Z' | b'z'] => true,
        [b'+' | b'-', rest @ ..] => {
            let (hh, mm) = match rest {
                [h1, h2] => ([*h1, *h2], *b"00"),
                [h1, h2, m1, m2] | [h1, h2, b':', m1, m2] => ([*h1, *h2], [*m1, *m2]),
                _ => return false,
            };
            matches!((digits(&hh), digits(&mm)), (Some(h), Some(m)) if h <= 23 && m <= 59)
        }
        _ => false,
    }
}

/// Parses `YYYY-MM-DD`, returning `(year, month, day)` if it is a real date.
fn parse_date(b: &[u8]) -> Option<(u32, u32, u32)> {
    if b.len() != 10 || b[4] != b'-' || b[7] != b'-' {
        return None;
    }
    let year = digits(&b[0..4])?;
    let month = digits(&b[5..7])?;
    let day = digits(&b[8..10])?;
    (year >= 1 && (1..=12).contains(&month) && day >= 1 && day <= days_in_month(year, month))
        .then_some((year, month, day))
}

/// Parses `HH:MM:SS[.fraction]` at the start of `b`, returning how many bytes it used.
fn parse_time(b: &[u8]) -> Option<usize> {
    if b.len() < 8 || b[2] != b':' || b[5] != b':' {
        return None;
    }
    let (h, m, s) = (digits(&b[0..2])?, digits(&b[3..5])?, digits(&b[6..8])?);
    if h > 23 || m > 59 || s > 59 {
        return None;
    }
    if b.get(8) != Some(&b'.') {
        return Some(8);
    }
    let fraction = b[9..].iter().take_while(|c| c.is_ascii_digit()).count();
    (1..=9).contains(&fraction).then_some(9 + fraction)
}

fn digits(b: &[u8]) -> Option<u32> {
    b.iter().try_fold(0u32, |acc, &c| {
        c.is_ascii_digit().then(|| acc * 10 + u32::from(c - b'0'))
    })
}

fn days_in_month(year: u32, month: u32) -> u32 {
    match month {
        4 | 6 | 9 | 11 => 30,
        2 if year % 4 == 0 && (year % 100 != 0 || year % 400 == 0) => 29,
        2 => 28,
        _ => 31,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates() {
        for ok in [
            "2023-01-01",
            "2024-02-29",
            "2000-02-29",
            "0001-12-31",
            "9999-12-31",
        ] {
            assert!(is_date(ok), "{ok}");
        }
        for bad in [
            "2023-02-29",
            "1900-02-29",
            "2023-13-01",
            "2023-00-10",
            "2023-04-31",
            "2023-01-00",
            "0000-01-01",
            "2023-1-01",
            "2023/01/01",
            "20230101",
            "2023-01-01 ",
            "２０２３-01-01",
            "",
        ] {
            assert!(!is_date(bad), "{bad}");
        }
    }

    #[test]
    fn datetimes_with_offsets() {
        for ok in [
            "2023-01-01T10:00:00Z",
            "2023-01-01 10:00:00z",
            "2023-01-01T10:00:00.123+02:00",
            "2023-01-01T10:00:00-0530",
            "2023-01-01T10:00:00+09",
        ] {
            assert!(is_datetime_tz(ok), "{ok}");
            assert!(!is_datetime(ok), "{ok}");
        }
        for bad in [
            "2023-01-01T10:00:00",
            "2023-01-01T10:00:00+24:00",
            "2023-01-01T10:00:00+02:60",
            "2023-01-01T10:00:00+2",
            "2023-01-01T10:00:00+02:0",
            "2023-01-01T10:00:00 +02:00",
            "2023-01-01T10:00:00UTC",
            "2023-01-01T10:00:00Z ",
        ] {
            assert!(!is_datetime_tz(bad), "{bad}");
        }
    }

    #[test]
    fn times() {
        for ok in [
            "00:00",
            "9:30",
            "09:30",
            "23:59:59",
            "10:30:00.5",
            "7:05:09.123456",
        ] {
            assert!(is_time(ok), "{ok}");
        }
        for bad in [
            "24:00",
            "10:60",
            "10:30:60",
            "1030",
            "10:3",
            ":30",
            "10:30:",
            "10:30:00.",
            "123:00",
            "10:30 ",
            "2024-01-01 10:30:00",
            "",
        ] {
            assert!(!is_time(bad), "{bad}");
        }
    }

    #[test]
    fn slash_dates() {
        let parse = |v| parse_slash_date(v).map(|d| (d.month_first, d.day_first));
        assert_eq!(parse("12/31/2024"), Some((true, false)));
        assert_eq!(parse("31/12/2024"), Some((false, true)));
        assert_eq!(parse("1/2/2024"), Some((true, true)));
        assert_eq!(parse("15.01.2024"), Some((false, true)));
        assert_eq!(parse("01-15-2024"), Some((true, false)));
        assert_eq!(parse("2/29/2024"), Some((true, false)));
        for bad in [
            "2/29/2023",
            "13/13/2024",
            "0/1/2024",
            "1/2/24",
            "1/2/02024",
            "1/2-2024",
            "123/1/2024",
            "1//2024",
            "2024-01-15",
            "1/2/2024 ",
            "a/b/cdef",
            "",
        ] {
            assert_eq!(parse(bad), None, "{bad}");
        }
    }

    #[test]
    fn datetimes() {
        for ok in [
            "2023-01-01 00:00:00",
            "2023-01-01T23:59:59",
            "2023-01-01 10:00:00.5",
            "2023-01-01T10:00:00.123456789",
        ] {
            assert!(is_datetime(ok), "{ok}");
        }
        for bad in [
            "2023-01-01",
            "2023-01-01 24:00:00",
            "2023-01-01 10:60:00",
            "2023-01-01 10:00:60",
            "2023-01-01 10:00",
            "2023-01-01 10:00:00.",
            "2023-01-01 10:00:00.1234567890",
            "2023-01-01 10:00:00 ",
            "2023-01-01x10:00:00",
            "2023-02-30 10:00:00",
        ] {
            assert!(!is_datetime(bad), "{bad}");
        }
    }
}
