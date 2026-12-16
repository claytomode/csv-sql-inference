//! Per-column type inference.
//!
//! [`ColumnInferrer`] is a streaming accumulator: values are fed one at a time with
//! [`ColumnInferrer::observe`], partial results from different threads can be combined with
//! [`ColumnInferrer::merge`], and the final type is produced by [`ColumnInferrer::finish`].
//! Memory use is constant regardless of the number of rows.

use std::fmt;

use crate::temporal::{is_date, is_datetime, is_datetime_tz};

const BOOLEAN_LITERALS: &[&str] = &["true", "false", "t", "f", "1", "0"];

/// A dialect-independent SQL column type.
///
/// Character lengths are measured in Unicode scalar values (characters), not bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum SqlType {
    /// 32-bit signed integer.
    Integer,
    /// 64-bit signed integer.
    BigInt,
    /// Double precision floating point number.
    Float,
    /// Exact fixed-point number with `precision` significant digits, `scale` of them after the
    /// decimal point.
    Decimal {
        /// Total number of significant digits (1–38).
        precision: u8,
        /// Number of digits after the decimal point.
        scale: u8,
    },
    /// Fixed-length string of exactly `n` characters.
    Char(usize),
    /// Variable-length string of at most `n` characters.
    Varchar(usize),
    /// Calendar date (`YYYY-MM-DD`).
    Date,
    /// Boolean (`true`/`false`, `t`/`f`, `1`/`0`, case-insensitive).
    Boolean,
    /// Date and time without time zone (`YYYY-MM-DD HH:MM:SS[.fff]`, `T` separator allowed).
    Datetime,
    /// Date and time with a UTC offset (a [`Datetime`](Self::Datetime) followed by `Z`, `±HH`,
    /// `±HHMM` or `±HH:MM`).
    DatetimeTz,
}

impl fmt::Display for SqlType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Integer => f.write_str("INTEGER"),
            Self::BigInt => f.write_str("BIGINT"),
            Self::Float => f.write_str("FLOAT"),
            Self::Decimal { precision, scale } => write!(f, "DECIMAL({precision},{scale})"),
            Self::Char(n) => write!(f, "CHAR({n})"),
            Self::Varchar(n) => write!(f, "VARCHAR({n})"),
            Self::Date => f.write_str("DATE"),
            Self::Boolean => f.write_str("BOOLEAN"),
            Self::Datetime => f.write_str("DATETIME"),
            Self::DatetimeTz => f.write_str("TIMESTAMP WITH TIME ZONE"),
        }
    }
}

/// Bit set of the types every non-null value seen so far is compatible with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Candidates(u8);

impl Candidates {
    const BOOLEAN: u8 = 1 << 0;
    const INTEGER: u8 = 1 << 1;
    const BIGINT: u8 = 1 << 2;
    const FLOAT: u8 = 1 << 3;
    const DATE: u8 = 1 << 4;
    const DATETIME: u8 = 1 << 5;
    const DATETIME_TZ: u8 = 1 << 6;
    const ALL: Self = Self(0b111_1111);

    fn has(self, flag: u8) -> bool {
        self.0 & flag != 0
    }

    fn clear(&mut self, flag: u8) {
        self.0 &= !flag;
    }
}

/// Whether all non-null values seen so far have the same character length.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum UniformLength {
    Unknown,
    Exactly(usize),
    Mixed,
}

impl UniformLength {
    fn combine(self, other: Self) -> Self {
        match (self, other) {
            (Self::Unknown, x) | (x, Self::Unknown) => x,
            (Self::Exactly(a), Self::Exactly(b)) if a == b => self,
            _ => Self::Mixed,
        }
    }
}

/// The result of inferring a single column.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct InferredType {
    /// The strictest type that fits every non-null value.
    pub sql_type: SqlType,
    /// `true` if the column contained at least one null value (or no rows at all).
    pub nullable: bool,
}

/// Streaming type inference for a single column.
///
/// Types are tried from strictest to most general:
///
/// 1. `BOOLEAN` – every value is one of `true`, `false`, `t`, `f`, `1`, `0` (case-insensitive).
/// 2. `INTEGER` – every value fits in an `i32`.
/// 3. `BIGINT`  – every value fits in an `i64`.
/// 4. `DECIMAL(p,s)` – every value is a number in plain decimal notation (no exponent) that fits
///    in 38 significant digits. `p` and `s` are the smallest precision and scale that hold every
///    value exactly.
/// 5. `FLOAT`   – every value is a finite number, possibly in scientific notation.
/// 6. `DATETIME` – every value is `YYYY-MM-DD HH:MM:SS[.fff]` (space or `T` separator).
/// 7. `TIMESTAMP WITH TIME ZONE` – as `DATETIME`, followed by `Z`, `±HH`, `±HHMM` or `±HH:MM`.
/// 8. `DATE`    – every value is `YYYY-MM-DD`.
/// 9. `CHAR(n)` – every value has exactly `n` characters.
/// 10. `VARCHAR(n)` – otherwise; `n` is the longest value in characters.
///
/// Numbers with leading zeros (such as `007` or ZIP code `02134`) are never treated as numeric,
/// since converting them would lose information. A column with no non-null values is
/// `VARCHAR(0)`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ColumnInferrer {
    candidates: Candidates,
    uniform_length: UniformLength,
    max_len: usize,
    decimal: DecimalShape,
    non_null_count: u64,
    null_count: u64,
}

/// Largest precision accepted for `DECIMAL`; supported by every target dialect.
const MAX_DECIMAL_PRECISION: usize = 38;

/// The digits needed to store every numeric value seen so far as an exact decimal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct DecimalShape {
    /// `false` once a value used scientific notation.
    exact: bool,
    integer_digits: usize,
    fraction_digits: usize,
}

impl DecimalShape {
    const fn new() -> Self {
        Self {
            exact: true,
            integer_digits: 0,
            fraction_digits: 0,
        }
    }

    fn observe(&mut self, value: &str) {
        if !self.exact {
            return;
        }
        if value.contains(['e', 'E']) {
            self.exact = false;
            return;
        }
        let unsigned = value.strip_prefix(['+', '-']).unwrap_or(value);
        let (int_part, frac_part) = unsigned.split_once('.').unwrap_or((unsigned, ""));
        let int_digits = int_part.trim_start_matches('0').len();
        self.integer_digits = self.integer_digits.max(int_digits);
        self.fraction_digits = self.fraction_digits.max(frac_part.len());
    }

    fn merge(self, other: Self) -> Self {
        Self {
            exact: self.exact && other.exact,
            integer_digits: self.integer_digits.max(other.integer_digits),
            fraction_digits: self.fraction_digits.max(other.fraction_digits),
        }
    }

    fn to_sql_type(self) -> Option<SqlType> {
        let precision = (self.integer_digits + self.fraction_digits).max(1);
        if !self.exact || precision > MAX_DECIMAL_PRECISION {
            return None;
        }
        Some(SqlType::Decimal {
            precision: u8::try_from(precision).ok()?,
            scale: u8::try_from(self.fraction_digits).ok()?,
        })
    }
}

impl Default for ColumnInferrer {
    fn default() -> Self {
        Self::new()
    }
}

impl ColumnInferrer {
    /// Creates an inferrer that has not observed any values.
    pub const fn new() -> Self {
        Self {
            candidates: Candidates::ALL,
            uniform_length: UniformLength::Unknown,
            max_len: 0,
            decimal: DecimalShape::new(),
            non_null_count: 0,
            null_count: 0,
        }
    }

    /// Records a null value.
    pub fn observe_null(&mut self) {
        self.null_count += 1;
    }

    /// Records a non-null value.
    pub fn observe(&mut self, value: &str) {
        self.non_null_count += 1;

        let len = value.chars().count();
        self.max_len = self.max_len.max(len);
        self.uniform_length = self.uniform_length.combine(UniformLength::Exactly(len));

        let c = &mut self.candidates;
        if c.has(Candidates::BOOLEAN) && !is_boolean(value) {
            c.clear(Candidates::BOOLEAN);
        }

        if c.has(Candidates::INTEGER | Candidates::BIGINT | Candidates::FLOAT) {
            if has_leading_zero(value) {
                c.clear(Candidates::INTEGER | Candidates::BIGINT | Candidates::FLOAT);
            } else {
                if c.has(Candidates::INTEGER) && value.parse::<i32>().is_err() {
                    c.clear(Candidates::INTEGER);
                }
                if c.has(Candidates::BIGINT) && value.parse::<i64>().is_err() {
                    c.clear(Candidates::BIGINT);
                }
                if c.has(Candidates::FLOAT) {
                    if is_finite_decimal(value) {
                        self.decimal.observe(value);
                    } else {
                        c.clear(Candidates::FLOAT);
                    }
                }
            }
        }

        // Keep the decimal shape canonical once it can no longer matter, so the state does not
        // depend on the order values were observed in (see `merge`).
        if !c.has(Candidates::FLOAT) {
            self.decimal = DecimalShape::new();
        }

        if c.has(Candidates::DATETIME) && !is_datetime(value) {
            c.clear(Candidates::DATETIME);
        }
        if c.has(Candidates::DATETIME_TZ) && !is_datetime_tz(value) {
            c.clear(Candidates::DATETIME_TZ);
        }
        if c.has(Candidates::DATE) && !is_date(value) {
            c.clear(Candidates::DATE);
        }
    }

    /// Combines the observations of `other` into `self`.
    ///
    /// The result is the same as if every value observed by `other` had been observed by `self`.
    #[must_use]
    pub fn merge(mut self, other: &Self) -> Self {
        self.candidates.0 &= other.candidates.0;
        self.uniform_length = self.uniform_length.combine(other.uniform_length);
        self.max_len = self.max_len.max(other.max_len);
        self.decimal = if self.candidates.has(Candidates::FLOAT) {
            self.decimal.merge(other.decimal)
        } else {
            DecimalShape::new()
        };
        self.non_null_count += other.non_null_count;
        self.null_count += other.null_count;
        self
    }

    /// Number of non-null values observed.
    pub fn non_null_count(&self) -> u64 {
        self.non_null_count
    }

    /// Number of null values observed.
    pub fn null_count(&self) -> u64 {
        self.null_count
    }

    /// Returns the strictest type compatible with every observed value.
    pub fn finish(&self) -> InferredType {
        let nullable = self.null_count > 0 || self.non_null_count == 0;
        let c = self.candidates;
        let sql_type = if self.non_null_count == 0 {
            SqlType::Varchar(0)
        } else if c.has(Candidates::BOOLEAN) {
            SqlType::Boolean
        } else if c.has(Candidates::INTEGER) {
            SqlType::Integer
        } else if c.has(Candidates::BIGINT) {
            SqlType::BigInt
        } else if c.has(Candidates::FLOAT) {
            self.decimal.to_sql_type().unwrap_or(SqlType::Float)
        } else if c.has(Candidates::DATETIME) {
            SqlType::Datetime
        } else if c.has(Candidates::DATETIME_TZ) {
            SqlType::DatetimeTz
        } else if c.has(Candidates::DATE) {
            SqlType::Date
        } else if let UniformLength::Exactly(n) = self.uniform_length {
            SqlType::Char(n)
        } else {
            SqlType::Varchar(self.max_len)
        };
        InferredType { sql_type, nullable }
    }
}

/// Infers the type of a column from its values, treating empty strings as null.
///
/// This is a convenience wrapper around [`ColumnInferrer`] for data already in memory.
pub fn infer_sql_type(column: &[&str]) -> SqlType {
    let mut inferrer = ColumnInferrer::new();
    for value in column {
        if value.is_empty() {
            inferrer.observe_null();
        } else {
            inferrer.observe(value);
        }
    }
    inferrer.finish().sql_type
}

fn is_boolean(value: &str) -> bool {
    BOOLEAN_LITERALS
        .iter()
        .any(|lit| value.eq_ignore_ascii_case(lit))
}

/// `true` for numbers such as `007`, `-01` or `00.5` whose leading zeros would be lost.
fn has_leading_zero(value: &str) -> bool {
    let digits = value.strip_prefix(['+', '-']).unwrap_or(value).as_bytes();
    digits.len() > 1 && digits[0] == b'0' && digits[1].is_ascii_digit()
}

/// Accepts plain decimal and scientific notation; rejects `NaN`, `inf` and overflowing values.
fn is_finite_decimal(value: &str) -> bool {
    value
        .bytes()
        .all(|b| b.is_ascii_digit() || matches!(b, b'.' | b'-' | b'+' | b'e' | b'E'))
        && value.parse::<f64>().is_ok_and(f64::is_finite)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn integer() {
        assert_eq!(infer_sql_type(&["1", "2", "300"]), SqlType::Integer);
        assert_eq!(infer_sql_type(&["-10", "0", "999"]), SqlType::Integer);
    }

    #[test]
    fn bigint() {
        assert_eq!(infer_sql_type(&["1", "2", "3000000000"]), SqlType::BigInt);
        assert_eq!(infer_sql_type(&["-5000000000", "0"]), SqlType::BigInt);
    }

    #[test]
    fn integer_overflowing_i64_is_decimal() {
        assert_eq!(
            infer_sql_type(&["1", "99999999999999999999"]),
            SqlType::Decimal {
                precision: 20,
                scale: 0
            }
        );
    }

    #[test]
    fn float() {
        assert_eq!(infer_sql_type(&["-0.5", "1e5", "2.0"]), SqlType::Float);
        assert_eq!(infer_sql_type(&["1.5", "2E-3"]), SqlType::Float);
        // More than 38 significant digits cannot be an exact DECIMAL.
        let long = format!("0.{}", "1".repeat(39));
        assert_eq!(infer_sql_type(&[&long]), SqlType::Float);
    }

    #[test]
    fn decimal() {
        let dec = |precision, scale| SqlType::Decimal { precision, scale };
        assert_eq!(infer_sql_type(&["1.0", "2.5", "3.14"]), dec(3, 2));
        assert_eq!(infer_sql_type(&["1", "2.5", "300"]), dec(4, 1));
        assert_eq!(infer_sql_type(&["10000000000", "2.5"]), dec(12, 1));
        assert_eq!(infer_sql_type(&["0.5", "-0.25", "+.125"]), dec(3, 3));
        assert_eq!(infer_sql_type(&["19.99", "1200.50"]), dec(6, 2));
        assert_eq!(infer_sql_type(&["5."]), dec(1, 0));
        assert_eq!(infer_sql_type(&["0.0"]), dec(1, 1));
    }

    #[test]
    fn non_finite_floats_are_text() {
        assert_eq!(infer_sql_type(&["1.5", "NaN"]), SqlType::Char(3));
        assert_eq!(infer_sql_type(&["inf", "-inf"]), SqlType::Varchar(4));
        assert_eq!(infer_sql_type(&["1e999"]), SqlType::Char(5));
    }

    #[test]
    fn leading_zeros_are_preserved_as_text() {
        assert_eq!(infer_sql_type(&["02134", "10001"]), SqlType::Char(5));
        assert_eq!(infer_sql_type(&["007", "12"]), SqlType::Varchar(3));
        assert_eq!(infer_sql_type(&["00.5"]), SqlType::Char(4));
    }

    #[test]
    fn date_and_datetime() {
        assert_eq!(infer_sql_type(&["2023-01-01", "2024-02-15"]), SqlType::Date);
        assert_eq!(
            infer_sql_type(&["2023-01-01 10:00:00", "2024-02-15 23:59:59"]),
            SqlType::Datetime
        );
        assert_eq!(
            infer_sql_type(&["2023-01-01T10:00:00", "2024-02-15 23:59:59.123"]),
            SqlType::Datetime
        );
        assert_eq!(
            infer_sql_type(&["2023-01-01", "2023-01-01 12:00:00"]),
            SqlType::Varchar(19)
        );
        assert_eq!(infer_sql_type(&["2023-13-01"]), SqlType::Char(10));
    }

    #[test]
    fn datetime_with_time_zone() {
        assert_eq!(
            infer_sql_type(&["2023-01-01T10:00:00Z", "2023-06-01 08:30:00.5+02:00", ""]),
            SqlType::DatetimeTz
        );
        // Mixing values with and without an offset is ambiguous, so it falls back to text.
        assert_eq!(
            infer_sql_type(&["2023-01-01T10:00:00Z", "2023-01-01T10:00:00"]),
            SqlType::Varchar(20)
        );
    }

    #[test]
    fn strings() {
        assert_eq!(infer_sql_type(&["hello", "world!"]), SqlType::Varchar(6));
        assert_eq!(infer_sql_type(&["1", "world"]), SqlType::Varchar(5));
        assert_eq!(infer_sql_type(&["abc", "def"]), SqlType::Char(3));
        assert_eq!(infer_sql_type(&["ab", "", "cd"]), SqlType::Char(2));
    }

    #[test]
    fn lengths_are_counted_in_characters() {
        assert_eq!(infer_sql_type(&["café", "naïve!"]), SqlType::Varchar(6));
        assert_eq!(infer_sql_type(&["日本", "東京"]), SqlType::Char(2));
    }

    #[test]
    fn boolean() {
        assert_eq!(
            infer_sql_type(&["true", "false", "TRUE", "False"]),
            SqlType::Boolean
        );
        assert_eq!(infer_sql_type(&["t", "F"]), SqlType::Boolean);
        assert_eq!(infer_sql_type(&["1", "0", "true"]), SqlType::Boolean);
        assert_eq!(infer_sql_type(&["true", "not_bool"]), SqlType::Varchar(8));
    }

    #[test]
    fn nulls() {
        assert_eq!(infer_sql_type(&[]), SqlType::Varchar(0));
        assert_eq!(infer_sql_type(&["", ""]), SqlType::Varchar(0));
        assert_eq!(
            infer_sql_type(&["1.0", ""]),
            SqlType::Decimal {
                precision: 2,
                scale: 1
            }
        );
        assert_eq!(infer_sql_type(&["2023-01-01", ""]), SqlType::Date);
    }

    #[test]
    fn nullability() {
        let mut inf = ColumnInferrer::new();
        inf.observe("1");
        assert!(!inf.finish().nullable);
        inf.observe_null();
        assert!(inf.finish().nullable);
        assert!(ColumnInferrer::new().finish().nullable);
    }

    #[test]
    fn merge_matches_sequential() {
        let values = ["1", "", "abc", "22", "2023-01-01", "x", "1.25", "1e3"];
        for split in 0..=values.len() {
            let (left, right) = values.split_at(split);
            let feed = |vals: &[&str]| {
                let mut inf = ColumnInferrer::new();
                for v in vals {
                    if v.is_empty() {
                        inf.observe_null();
                    } else {
                        inf.observe(v);
                    }
                }
                inf
            };
            assert_eq!(feed(left).merge(&feed(right)), feed(&values));
        }
    }
}
