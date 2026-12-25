//! Recognizes numbers written for people rather than machines: thousands separators,
//! currency symbols, percent signs and accounting-style negatives, such as `1,234.50`,
//! `$1,234.50`, `1.234,50 €`, `45%` and `(1,234.50)`.

/// The character that separates the whole part of a number from its fraction.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[non_exhaustive]
pub enum DecimalMark {
    /// `1,234.50`, as in the United States and the United Kingdom.
    #[default]
    Point,
    /// `1.234,50`, as in most of continental Europe and South America.
    Comma,
}

impl DecimalMark {
    /// The character itself: `.` or `,`.
    pub const fn as_char(self) -> char {
        match self {
            Self::Point => '.',
            Self::Comma => ',',
        }
    }
}

/// Currency symbols accepted before or after a number.
pub(crate) const CURRENCY_SYMBOLS: [char; 5] = ['$', '€', '£', '¥', '₹'];

/// No-break space and narrow no-break space, used as thousands separators in French and as the
/// gap between a number and its currency symbol.
const NBSP: char = '\u{a0}';
const NARROW_NBSP: char = '\u{202f}';

/// What surrounds the digits of a formatted number.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Decoration {
    /// Digits only, possibly grouped.
    Plain,
    Percent,
    Currency(char),
}

/// The digits of a formatted number, enough to size an exact `DECIMAL` for it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Formatted {
    pub(crate) decoration: Decoration,
    /// Digits before the decimal mark, not counting leading zeros.
    pub(crate) integer_digits: usize,
    /// Digits after the decimal mark.
    pub(crate) fraction_digits: usize,
}

/// Parses `value` as a formatted number whose decimal mark is `mark`.
///
/// Accepts an optional sign or surrounding parentheses (a negative amount), one currency
/// symbol before or after the digits or a `%` after them (each optionally separated by a
/// no-break space, or a space next to `%` and a trailing symbol), and digits grouped in threes
/// by `,` (or `.` with a decimal comma), `'`, a no-break space or a narrow no-break space.
/// Numbers with leading zeros, such as `007`, are rejected, as everywhere else.
pub(crate) fn parse_formatted(value: &str, mark: DecimalMark) -> Option<Formatted> {
    match (parse_plain(value), mark) {
        (Some((point, _)), DecimalMark::Point) => point,
        (Some((_, comma)), DecimalMark::Comma) => comma,
        (None, _) => parse_general(value, mark),
    }
}

/// [`parse_formatted`] without the fast path.
fn parse_general(value: &str, mark: DecimalMark) -> Option<Formatted> {
    let mut s = value;
    let parenthesized = s.len() > 2 && s.starts_with('(') && s.ends_with(')');
    if parenthesized {
        s = &s[1..s.len() - 1];
    }
    let mut signed = false;
    if !parenthesized {
        if let Some(rest) = s.strip_prefix(['-', '+']) {
            s = rest;
            signed = true;
        }
    }

    let mut decoration = Decoration::Plain;
    if let Some(symbol) = s.chars().next().filter(|c| CURRENCY_SYMBOLS.contains(c)) {
        s = s[symbol.len_utf8()..].trim_start_matches([' ', NBSP, NARROW_NBSP]);
        decoration = Decoration::Currency(symbol);
        if !parenthesized && !signed {
            s = s.strip_prefix(['-', '+']).unwrap_or(s);
        }
    }
    if let Some(rest) = s.strip_suffix('%') {
        if decoration != Decoration::Plain {
            return None;
        }
        s = rest.trim_end_matches([' ', NBSP, NARROW_NBSP]);
        decoration = Decoration::Percent;
    } else if let Some(symbol) = s
        .chars()
        .next_back()
        .filter(|c| CURRENCY_SYMBOLS.contains(c))
    {
        if decoration != Decoration::Plain {
            return None;
        }
        s = s[..s.len() - symbol.len_utf8()].trim_end_matches([' ', NBSP, NARROW_NBSP]);
        decoration = Decoration::Currency(symbol);
    }

    let (whole, fraction) = match s.split_once(mark.as_char()) {
        Some((whole, fraction)) => {
            if fraction.is_empty() || !fraction.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            (whole, fraction)
        }
        None => (s, ""),
    };
    let integer_digits = grouped_digits(whole, mark)?;
    Some(Formatted {
        decoration,
        integer_digits,
        fraction_digits: fraction.len(),
    })
}

/// Fast path for plain numbers such as `-12` or `3.25`, by far the most common values: what
/// [`parse_formatted`] returns for `value` with a decimal point and with a decimal comma, or
/// `None` if `value` needs the general path.
pub(crate) fn parse_plain(value: &str) -> Option<(Option<Formatted>, Option<Formatted>)> {
    let bytes = value.as_bytes();
    let unsigned = match bytes.first()? {
        b'-' | b'+' => &bytes[1..],
        _ => bytes,
    };
    let whole_len = unsigned.iter().take_while(|b| b.is_ascii_digit()).count();
    if whole_len == 0 {
        return None;
    }
    let fraction_len = match unsigned.get(whole_len) {
        None => 0,
        Some(b'.') if unsigned.len() > whole_len + 1 => {
            let fraction = &unsigned[whole_len + 1..];
            if !fraction.iter().all(u8::is_ascii_digit) {
                return None;
            }
            fraction.len()
        }
        Some(_) => return None,
    };
    if unsigned[0] == b'0' && whole_len > 1 {
        // Leading zeros: never a number.
        return Some((None, None));
    }
    let number = |integer_digits, fraction_digits| Formatted {
        decoration: Decoration::Plain,
        integer_digits,
        fraction_digits,
    };
    let whole_digits = if unsigned[0] == b'0' { 0 } else { whole_len };
    let point = Some(number(whole_digits, fraction_len));
    let comma = if fraction_len == 0 {
        point
    } else if fraction_len == 3 && whole_len <= 3 && whole_digits > 0 {
        // With a decimal comma, `1.234` is 1234 with its thousands grouped.
        Some(number(whole_len + 3, 0))
    } else {
        None
    };
    Some((point, comma))
}

/// Validates the whole part of a number, plain (`1234`) or grouped in threes (`1,234`), and
/// returns its number of digits excluding a lone leading zero.
fn grouped_digits(whole: &str, mark: DecimalMark) -> Option<usize> {
    let separator = whole.chars().find(|c| !c.is_ascii_digit());
    let first_len = match separator {
        None => whole.len(),
        Some(sep) => {
            let allowed = match mark {
                DecimalMark::Point => sep == ',',
                DecimalMark::Comma => sep == '.',
            } || matches!(sep, '\'' | NBSP | NARROW_NBSP);
            if !allowed {
                return None;
            }
            let mut groups = whole.split(sep);
            let first = groups.next()?;
            if !(1..=3).contains(&first.len()) {
                return None;
            }
            for group in groups {
                if group.len() != 3 || !group.bytes().all(|b| b.is_ascii_digit()) {
                    return None;
                }
            }
            first.len()
        }
    };
    let bytes = whole.as_bytes();
    if first_len == 0 || !bytes[..first_len].iter().all(u8::is_ascii_digit) {
        return None;
    }
    if bytes[0] == b'0' && whole.len() > 1 {
        // `0` alone is fine, but `007` and `0,123` would lose their leading zero.
        return None;
    }
    let digits = whole.bytes().filter(u8::is_ascii_digit).count();
    Some(if whole == "0" { 0 } else { digits })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn point(value: &str) -> Option<(Decoration, usize, usize)> {
        parse_formatted(value, DecimalMark::Point)
            .map(|f| (f.decoration, f.integer_digits, f.fraction_digits))
    }

    fn comma(value: &str) -> Option<(Decoration, usize, usize)> {
        parse_formatted(value, DecimalMark::Comma)
            .map(|f| (f.decoration, f.integer_digits, f.fraction_digits))
    }

    #[test]
    fn grouped_numbers() {
        assert_eq!(point("1,234"), Some((Decoration::Plain, 4, 0)));
        assert_eq!(point("1,234,567.89"), Some((Decoration::Plain, 7, 2)));
        assert_eq!(point("12'345.5"), Some((Decoration::Plain, 5, 1)));
        assert_eq!(point("-1,234"), Some((Decoration::Plain, 4, 0)));
        assert_eq!(comma("1.234,50"), Some((Decoration::Plain, 4, 2)));
        assert_eq!(comma("1\u{a0}234,5"), Some((Decoration::Plain, 4, 1)));
        assert_eq!(comma("1\u{202f}234"), Some((Decoration::Plain, 4, 0)));
        assert_eq!(comma("0,5"), Some((Decoration::Plain, 0, 1)));
        assert_eq!(point("0.25"), Some((Decoration::Plain, 0, 2)));
    }

    #[test]
    fn currency_and_percent() {
        assert_eq!(point("$1,234.50"), Some((Decoration::Currency('$'), 4, 2)));
        assert_eq!(point("-$5"), Some((Decoration::Currency('$'), 1, 0)));
        assert_eq!(point("$-5"), Some((Decoration::Currency('$'), 1, 0)));
        assert_eq!(
            point("($1,234.50)"),
            Some((Decoration::Currency('$'), 4, 2))
        );
        assert_eq!(point("£ 12"), Some((Decoration::Currency('£'), 2, 0)));
        assert_eq!(comma("1.234,50 €"), Some((Decoration::Currency('€'), 4, 2)));
        assert_eq!(
            comma("-12,5\u{a0}€"),
            Some((Decoration::Currency('€'), 2, 1))
        );
        assert_eq!(point("45%"), Some((Decoration::Percent, 2, 0)));
        assert_eq!(point("-3.5 %"), Some((Decoration::Percent, 1, 1)));
        assert_eq!(comma("12,5 %"), Some((Decoration::Percent, 2, 1)));
    }

    #[test]
    fn ambiguous_values_parse_both_ways() {
        assert_eq!(point("1,234"), Some((Decoration::Plain, 4, 0)));
        assert_eq!(comma("1,234"), Some((Decoration::Plain, 1, 3)));
        assert_eq!(point("1.234"), Some((Decoration::Plain, 1, 3)));
        assert_eq!(comma("1.234"), Some((Decoration::Plain, 4, 0)));
    }

    proptest::proptest! {
        /// The fast path for plain numbers agrees with the general parser.
        #[test]
        fn fast_path_matches_general_parser(value in "[-+]?[0-9]{0,4}([.,][0-9]{0,4})?|\\PC{0,8}") {
            if let Some((point, comma)) = parse_plain(&value) {
                proptest::prop_assert_eq!(point, parse_general(&value, DecimalMark::Point));
                proptest::prop_assert_eq!(comma, parse_general(&value, DecimalMark::Comma));
            }
        }
    }

    #[test]
    fn rejects_what_is_not_a_formatted_number() {
        for value in [
            "",
            "$",
            "%",
            "()",
            "1,23",
            "1,2345",
            "1234,567",
            ",123",
            "1,,234",
            "1,234,",
            "1.",
            "1.2.3",
            "007",
            "0,123",
            "$007",
            "1 234",
            "555-1234",
            "+1 555 1234",
            "12$34",
            "$5%",
            "$5€",
            "--5",
            "-(5)",
            "(-5)",
            "1,234.5x",
            "1e5",
            "abc",
            "1,5",
            "1.234,5",
            "12:30",
            "2024-01-15",
        ] {
            assert_eq!(
                point(value),
                None,
                "{value:?} should not parse with a point"
            );
        }
        for value in ["1,234.5", "1.23", "1.2345", "1,2,3", "1.234.5"] {
            assert_eq!(
                comma(value),
                None,
                "{value:?} should not parse with a comma"
            );
        }
    }
}
