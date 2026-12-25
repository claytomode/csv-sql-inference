//! Per-column type inference.
//!
//! [`ColumnInferrer`] is a streaming accumulator: values are fed one at a time with
//! [`ColumnInferrer::observe`], partial results from different threads can be combined with
//! [`ColumnInferrer::merge`], and the final type is produced by [`ColumnInferrer::finish`].
//! Memory use is constant regardless of the number of rows.

use std::fmt;

use crate::number::{DecimalMark, Decoration, parse_formatted, parse_plain};
use crate::temporal::{is_date, is_datetime, is_datetime_tz, is_time, parse_slash_date};

const BOOLEAN_LITERALS: &[&str] = &["true", "false", "t", "f", "yes", "no", "y", "n", "1", "0"];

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
    /// Calendar date: `YYYY-MM-DD`, or day, month and year as numbers in either order
    /// (see [`DateFormat`]).
    Date,
    /// Boolean (`true`/`false`, `t`/`f`, `yes`/`no`, `y`/`n`, `1`/`0`, case-insensitive).
    Boolean,
    /// Date and time without time zone (`YYYY-MM-DD HH:MM:SS[.fff]`, `T` separator allowed).
    Datetime,
    /// Date and time with a UTC offset (a [`Datetime`](Self::Datetime) followed by `Z`, `±HH`,
    /// `±HHMM` or `±HH:MM`).
    DatetimeTz,
    /// Time of day without a date (`H:MM`, `HH:MM`, optionally with `:SS[.fff]`).
    Time,
    /// UUID in the canonical 8-4-4-4-12 hexadecimal form (case-insensitive).
    Uuid,
    /// JSON object or array.
    Json,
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
            Self::Time => f.write_str("TIME"),
            Self::Uuid => f.write_str("UUID"),
            Self::Json => f.write_str("JSON"),
        }
    }
}

/// Which number comes first in dates such as `01/02/2024` that are valid either way round.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[non_exhaustive]
pub enum DateOrder {
    /// Month, then day (`12/31/2024`), as in the United States.
    #[default]
    MonthFirst,
    /// Day, then month (`31/12/2024`), as in most of Europe.
    DayFirst,
}

/// How the values of a [`SqlType::Date`] column are written.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum DateFormat {
    /// `YYYY-MM-DD`.
    Iso,
    /// Month, day and 4-digit year, separated by `/`, `-` or `.` (`12/31/2024`, `1-5-2024`).
    MonthFirst,
    /// Day, month and 4-digit year, separated by `/`, `-` or `.` (`31/12/2024`, `5.1.2024`).
    DayFirst,
}

/// Bit set of types, one bit per type a value can be checked against.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Candidates(u16);

impl Candidates {
    const BOOLEAN: u16 = 1 << 0;
    const INTEGER: u16 = 1 << 1;
    const BIGINT: u16 = 1 << 2;
    const FLOAT: u16 = 1 << 3;
    const DATE: u16 = 1 << 4;
    const DATETIME: u16 = 1 << 5;
    const DATETIME_TZ: u16 = 1 << 6;
    const UUID: u16 = 1 << 7;
    const JSON: u16 = 1 << 8;
    const TIME: u16 = 1 << 9;
    const DATE_MONTH_FIRST: u16 = 1 << 10;
    const DATE_DAY_FIRST: u16 = 1 << 11;
    /// A formatted number (`1,234.50`, `$5`, `45%`) with a decimal point.
    const FORMATTED_POINT: u16 = 1 << 12;
    /// A formatted number (`1.234,50`, `5 €`, `45%`) with a decimal comma.
    const FORMATTED_COMMA: u16 = 1 << 13;
    const COUNT: usize = 14;
    const ALL: Self = Self((1 << Self::COUNT) - 1);
    const NUMERIC: u16 = Self::INTEGER | Self::BIGINT | Self::FLOAT;
    const SLASH_DATE: u16 = Self::DATE_MONTH_FIRST | Self::DATE_DAY_FIRST;
    const FORMATTED: u16 = Self::FORMATTED_POINT | Self::FORMATTED_COMMA;

    fn has(self, flag: u16) -> bool {
        self.0 & flag != 0
    }

    fn clear(&mut self, flag: u16) {
        self.0 &= !flag;
    }
}

/// A check whether a value is of one type.
type Recognizer = fn(&str) -> bool;

/// Types in the order they are preferred, with how an explanation names them (singular and
/// plural).
const TYPE_NAMES: [(u16, &str, &str); Candidates::COUNT] = [
    (Candidates::BOOLEAN, "a boolean", "booleans"),
    (Candidates::INTEGER, "an integer", "integers"),
    (Candidates::BIGINT, "an integer", "integers"),
    (Candidates::FLOAT, "a number", "numbers"),
    (Candidates::FORMATTED_POINT, "a number", "numbers"),
    (Candidates::FORMATTED_COMMA, "a number", "numbers"),
    (Candidates::DATETIME, "a timestamp", "timestamps"),
    (
        Candidates::DATETIME_TZ,
        "a timestamp with a time zone",
        "timestamps with a time zone",
    ),
    (Candidates::DATE, "a date", "dates"),
    (Candidates::DATE_MONTH_FIRST, "a date", "dates"),
    (Candidates::DATE_DAY_FIRST, "a date", "dates"),
    (Candidates::TIME, "a time", "times"),
    (Candidates::UUID, "a UUID", "UUIDs"),
    (
        Candidates::JSON,
        "a JSON object or array",
        "JSON objects or arrays",
    ),
];

/// A column that would have a type if not for this many values or fewer gets an explanation
/// naming them. Each type stops being checked after one more mismatch than this.
const MAX_EXPLAINED_MISMATCHES: usize = 3;
/// Mismatched values are quoted in explanations up to this many characters.
const MAX_QUOTED_CHARS: usize = 40;

/// A value that did not match a type, and the data row it was in, if known.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct Mismatch {
    row: Option<u64>,
    value: String,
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

/// How much headroom inferred types leave for data that is not in the sample.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[non_exhaustive]
pub enum Mode {
    /// The tightest type that fits every observed value exactly, and `NOT NULL` when no nulls
    /// were seen.
    #[default]
    Strict,
    /// Types with room for future rows: string lengths rounded up with spare capacity, `CHAR`
    /// widened to `VARCHAR`, wider `DECIMAL`s, `BIGINT` for integers near the 32-bit limit,
    /// `INTEGER` for columns that are only `1`/`0`, and every column nullable.
    Smart,
}

/// In [`Mode::Smart`], integer columns whose largest magnitude exceeds this become `BIGINT`.
const SMART_BIGINT_THRESHOLD: u64 = i32::MAX as u64 / 10;
/// In [`Mode::Smart`], `DECIMAL` precision is raised to at least this.
const SMART_MIN_DECIMAL_PRECISION: u8 = 18;
/// In [`Mode::Smart`], `DECIMAL` precision gets at least this many extra digits.
const SMART_DECIMAL_HEADROOM: u8 = 4;
/// In [`Mode::Smart`], the length used for a string column with no values.
const SMART_EMPTY_VARCHAR: usize = 256;
/// In [`Mode::Smart`], the shortest string length emitted.
const SMART_MIN_VARCHAR: usize = 16;

/// The result of inferring a single column.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct InferredType {
    /// The inferred type.
    pub sql_type: SqlType,
    /// Whether the column should accept nulls. In [`Mode::Strict`], `true` if the column
    /// contained a null value or no rows at all; in [`Mode::Smart`], always `true`.
    pub nullable: bool,
    /// For a [`SqlType::Date`] column, how its values are written; `None` for other types.
    pub date_format: Option<DateFormat>,
    /// For a numeric column whose values are formatted for people, with thousands separators,
    /// a currency symbol or a percent sign (`1,234.50`, `$5`, `1.234,50 €`, `45%`), the decimal
    /// mark they use; `None` for plain numbers and other types.
    pub decimal_mark: Option<DecimalMark>,
}

/// Streaming type inference for a single column.
///
/// Types are tried from strictest to most general:
///
/// 1. `BOOLEAN` – every value is one of `true`, `false`, `t`, `f`, `yes`, `no`, `y`, `n`, `1`,
///    `0` (case-insensitive).
/// 2. `INTEGER` – every value fits in an `i32`.
/// 3. `BIGINT`  – every value fits in an `i64`.
/// 4. `DECIMAL(p,s)` – every value is a number in plain decimal notation (no exponent) that fits
///    in 38 significant digits. `p` and `s` are the smallest precision and scale that hold every
///    value exactly.
/// 5. `FLOAT`   – every value is a finite number, possibly in scientific notation.
/// 6. Formatted numbers – every value is a number with thousands separators, a currency symbol
///    or a percent sign, such as `1,234.50`, `$1,234.50`, `(1,234.50)` (negative), `1.234,50 €`
///    or `45%`. Whole numbers without a currency symbol or percent sign are `INTEGER` or
///    `BIGINT`; others are `DECIMAL(p,s)`, with percentages stored as written (`45%` is 45).
///    A column may mix plain and formatted numbers, but not two currencies, or currencies and
///    percentages. When every value could have a decimal point or a decimal comma (`1,234`),
///    the [`DecimalMark`] set with [`with_decimal_mark`](Self::with_decimal_mark) decides.
/// 7. `DATETIME` – every value is `YYYY-MM-DD HH:MM:SS[.fff]` (space or `T` separator).
/// 8. `TIMESTAMP WITH TIME ZONE` – as `DATETIME`, followed by `Z`, `±HH`, `±HHMM` or `±HH:MM`.
/// 9. `DATE`    – every value is `YYYY-MM-DD`, or every value is a date written as month, day
///    and 4-digit year, or every value as day, month and year (`12/31/2024`, `31.12.2024`).
///    When both orders fit every value, the [`DateOrder`] set with
///    [`with_date_order`](Self::with_date_order) decides.
/// 10. `TIME`    – every value is `H:MM` or `HH:MM`, optionally with `:SS[.fff]`.
/// 11. `UUID`   – every value is a UUID in 8-4-4-4-12 hexadecimal form.
/// 12. `JSON`   – every value is a JSON object or array.
/// 13. `CHAR(n)` – every value has exactly `n` characters.
/// 14. `VARCHAR(n)` – otherwise; `n` is the longest value in characters.
///
/// Numbers with leading zeros (such as `007` or ZIP code `02134`) are never treated as numeric,
/// since converting them would lose information. A column with no non-null values is
/// `VARCHAR(0)`.
///
/// When a few values keep a column from getting a type, [`explain`](Self::explain) names them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ColumnInferrer {
    /// Types every non-null value seen so far matches.
    candidates: Candidates,
    /// Types values are still checked against: the candidates, plus types with at most
    /// [`MAX_EXPLAINED_MISMATCHES`] mismatches so far.
    tracked: Candidates,
    /// For each tracked type that is not a candidate, the values that did not match it, sorted.
    mismatches: [Vec<Mismatch>; Candidates::COUNT],
    uniform_length: UniformLength,
    max_len: usize,
    decimal: DecimalShape,
    /// Largest integer magnitude seen while the column could still be an integer.
    max_abs_integer: u64,
    /// Whether a word literal (`true`, `f`, ...) was seen while the column could be boolean.
    boolean_words: bool,
    non_null_count: u64,
    null_count: u64,
    date_order: DateOrder,
    decimal_mark: DecimalMark,
    /// Digits of formatted numbers read with each decimal mark, while that is a candidate.
    point_shape: DecimalShape,
    comma_shape: DecimalShape,
    /// What surrounds the formatted numbers seen while either decimal mark is a candidate;
    /// `None` before the first.
    decoration: Option<Decoration>,
    /// Report numeric columns as text, for columns whose name says they hold codes.
    numbers_as_text: bool,
}

/// Largest precision accepted for `DECIMAL`; supported by every target dialect.
const MAX_DECIMAL_PRECISION: u8 = 38;

/// The digits needed to store every numeric value seen so far as an exact decimal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct DecimalShape {
    /// `false` once a value used scientific notation.
    exact: bool,
    integer_digits: usize,
    fraction_digits: usize,
}

impl DecimalShape {
    const INEXACT: Self = Self {
        exact: false,
        integer_digits: 0,
        fraction_digits: 0,
    };

    const fn new() -> Self {
        Self {
            exact: true,
            integer_digits: 0,
            fraction_digits: 0,
        }
    }

    fn observe_digits(&mut self, integer_digits: usize, fraction_digits: usize) {
        if self.exact {
            self.integer_digits = self.integer_digits.max(integer_digits);
            self.fraction_digits = self.fraction_digits.max(fraction_digits);
        }
    }

    fn observe(&mut self, value: &str) {
        if !self.exact {
            return;
        }
        if value.contains(['e', 'E']) {
            // Digit counts no longer matter; reset them so the state is order-independent.
            *self = Self::INEXACT;
            return;
        }
        let unsigned = value.strip_prefix(['+', '-']).unwrap_or(value);
        let (int_part, frac_part) = unsigned.split_once('.').unwrap_or((unsigned, ""));
        let int_digits = int_part.trim_start_matches('0').len();
        self.integer_digits = self.integer_digits.max(int_digits);
        self.fraction_digits = self.fraction_digits.max(frac_part.len());
    }

    fn merge(self, other: Self) -> Self {
        if !self.exact || !other.exact {
            return Self::INEXACT;
        }
        Self {
            exact: true,
            integer_digits: self.integer_digits.max(other.integer_digits),
            fraction_digits: self.fraction_digits.max(other.fraction_digits),
        }
    }

    fn to_sql_type(self) -> Option<SqlType> {
        let precision = (self.integer_digits + self.fraction_digits).max(1);
        if !self.exact || precision > usize::from(MAX_DECIMAL_PRECISION) {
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
    /// Creates an inferrer that has not observed any values, reading ambiguous dates
    /// month-first.
    pub const fn new() -> Self {
        Self {
            candidates: Candidates::ALL,
            tracked: Candidates::ALL,
            mismatches: [const { Vec::new() }; Candidates::COUNT],
            uniform_length: UniformLength::Unknown,
            max_len: 0,
            decimal: DecimalShape::new(),
            max_abs_integer: 0,
            boolean_words: false,
            non_null_count: 0,
            null_count: 0,
            date_order: DateOrder::MonthFirst,
            decimal_mark: DecimalMark::Point,
            point_shape: DecimalShape::new(),
            comma_shape: DecimalShape::new(),
            decoration: None,
            numbers_as_text: false,
        }
    }

    /// Sets which decimal mark formatted numbers such as `1,234` are read with when every one
    /// in the column could have either.
    #[must_use]
    pub const fn with_decimal_mark(mut self, mark: DecimalMark) -> Self {
        self.decimal_mark = mark;
        self
    }

    /// Sets whether a column whose values are all numbers is reported as text instead, as
    /// suits ZIP codes and phone numbers; [`explain`](Self::explain) then says why.
    #[must_use]
    pub const fn with_numbers_as_text(mut self, numbers_as_text: bool) -> Self {
        self.numbers_as_text = numbers_as_text;
        self
    }

    /// Sets which order dates such as `01/02/2024`, valid either way round, are read in when
    /// every date in the column fits both.
    #[must_use]
    pub const fn with_date_order(mut self, order: DateOrder) -> Self {
        self.date_order = order;
        self
    }

    /// Records a null value.
    pub fn observe_null(&mut self) {
        self.null_count += 1;
    }

    /// Records a non-null value.
    pub fn observe(&mut self, value: &str) {
        self.observe_value(value, None);
    }

    /// Records a non-null value from data row `row` (counting from 1, header excluded), so
    /// [`explain`](Self::explain) can say where a mismatched value is.
    pub fn observe_in_row(&mut self, value: &str, row: u64) {
        self.observe_value(value, Some(row));
    }

    fn observe_value(&mut self, value: &str, row: Option<u64>) {
        self.non_null_count += 1;

        let len = value.chars().count();
        self.max_len = self.max_len.max(len);
        self.uniform_length = self.uniform_length.combine(UniformLength::Exactly(len));

        let t = self.tracked;
        let c = self.candidates;
        let mut failed = 0u16;
        if t.has(Candidates::BOOLEAN) {
            if !is_boolean(value) {
                failed |= Candidates::BOOLEAN;
            } else if c.has(Candidates::BOOLEAN) && !matches!(value, "1" | "0") {
                self.boolean_words = true;
            }
        }

        if t.has(Candidates::NUMERIC) {
            if has_leading_zero(value) {
                failed |= t.0 & Candidates::NUMERIC;
            } else {
                if t.has(Candidates::INTEGER) && value.parse::<i32>().is_err() {
                    failed |= Candidates::INTEGER;
                }
                if t.has(Candidates::BIGINT) {
                    match value.parse::<i64>() {
                        Ok(n) if c.has(Candidates::BIGINT) => {
                            self.max_abs_integer = self.max_abs_integer.max(n.unsigned_abs());
                        }
                        Ok(_) => {}
                        Err(_) => failed |= Candidates::BIGINT,
                    }
                }
                if t.has(Candidates::FLOAT) {
                    if !is_finite_decimal(value) {
                        failed |= Candidates::FLOAT;
                    } else if c.has(Candidates::FLOAT) {
                        self.decimal.observe(value);
                    }
                }
            }
        }

        if t.0 & Candidates::FORMATTED != 0 {
            self.observe_formatted(value, &mut failed);
        }

        let checks: [(u16, Recognizer); 6] = [
            (Candidates::DATETIME, is_datetime),
            (Candidates::DATETIME_TZ, is_datetime_tz),
            (Candidates::DATE, is_date),
            (Candidates::TIME, is_time),
            (Candidates::UUID, is_uuid),
            (Candidates::JSON, is_json_container),
        ];
        for (flag, check) in checks {
            if t.has(flag) && !check(value) {
                failed |= flag;
            }
        }
        if t.has(Candidates::SLASH_DATE) {
            let date = parse_slash_date(value);
            if !date.is_some_and(|d| d.month_first) {
                failed |= t.0 & Candidates::DATE_MONTH_FIRST;
            }
            if !date.is_some_and(|d| d.day_first) {
                failed |= t.0 & Candidates::DATE_DAY_FIRST;
            }
        }

        if failed != 0 {
            self.record_mismatch(failed, value, row);
        }
        self.normalize();
    }

    /// Checks `value` as a formatted number with each decimal mark still tracked.
    fn observe_formatted(&mut self, value: &str, failed: &mut u16) {
        let t = self.tracked;
        let (point, comma) = parse_plain(value).unwrap_or_else(|| {
            let parse = |flag, mark| {
                if t.has(flag) {
                    parse_formatted(value, mark)
                } else {
                    None
                }
            };
            (
                parse(Candidates::FORMATTED_POINT, DecimalMark::Point),
                parse(Candidates::FORMATTED_COMMA, DecimalMark::Comma),
            )
        });
        let c = self.candidates;
        let mut decoration = None;
        for (flag, number, shape) in [
            (Candidates::FORMATTED_POINT, point, &mut self.point_shape),
            (Candidates::FORMATTED_COMMA, comma, &mut self.comma_shape),
        ] {
            if !t.has(flag) {
                continue;
            }
            let Some(number) = number else {
                *failed |= flag;
                continue;
            };
            if c.has(flag) {
                decoration = Some(number.decoration);
                shape.observe_digits(number.integer_digits, number.fraction_digits);
            }
        }
        if decoration.is_some() {
            self.combine_decoration(decoration);
        }
    }

    /// Adds formatted numbers decorated as `other` to those seen; a second currency, or a
    /// currency and a percentage, rule formatted numbers out.
    fn combine_decoration(&mut self, other: Option<Decoration>) {
        match (self.decoration, other) {
            (_, None) => {}
            (None | Some(Decoration::Plain), _) => self.decoration = other,
            (Some(_), Some(Decoration::Plain)) => {}
            (Some(a), Some(b)) if a == b => {}
            (Some(_), Some(_)) => self.candidates.clear(Candidates::FORMATTED),
        }
    }

    /// Records that `value` does not match the types in `failed`.
    fn record_mismatch(&mut self, failed: u16, value: &str, row: Option<u64>) {
        self.candidates.clear(failed);
        for (i, list) in self.mismatches.iter_mut().enumerate() {
            let flag = 1u16 << i;
            if failed & flag == 0 {
                continue;
            }
            if list.len() == MAX_EXPLAINED_MISMATCHES {
                // Too many to explain: stop checking this type.
                list.clear();
                self.tracked.clear(flag);
                continue;
            }
            let quoted = match value.char_indices().nth(MAX_QUOTED_CHARS) {
                Some((end, _)) => format!("{}…", &value[..end]),
                None => value.to_owned(),
            };
            let mismatch = Mismatch { row, value: quoted };
            let at = list.binary_search(&mismatch).unwrap_or_else(|at| at);
            list.insert(at, mismatch);
        }
    }

    /// Combines the observations of `other` into `self`.
    ///
    /// The result is the same as if every value observed by `other` had been observed by `self`.
    #[must_use]
    pub fn merge(mut self, other: &Self) -> Self {
        self.candidates.0 &= other.candidates.0;
        self.tracked.0 &= other.tracked.0;
        for (i, (list, other_list)) in self
            .mismatches
            .iter_mut()
            .zip(&other.mismatches)
            .enumerate()
        {
            let flag = 1u16 << i;
            if !self.tracked.has(flag) {
                list.clear();
                continue;
            }
            list.extend_from_slice(other_list);
            if list.len() > MAX_EXPLAINED_MISMATCHES {
                list.clear();
                self.tracked.clear(flag);
            } else {
                list.sort();
            }
        }
        self.uniform_length = self.uniform_length.combine(other.uniform_length);
        self.max_len = self.max_len.max(other.max_len);
        self.decimal = self.decimal.merge(other.decimal);
        self.max_abs_integer = self.max_abs_integer.max(other.max_abs_integer);
        self.boolean_words |= other.boolean_words;
        self.point_shape = self.point_shape.merge(other.point_shape);
        self.comma_shape = self.comma_shape.merge(other.comma_shape);
        self.combine_decoration(other.decoration);
        self.normalize();
        self.non_null_count += other.non_null_count;
        self.null_count += other.null_count;
        self
    }

    /// Resets statistics that can no longer affect the result, so the state does not depend on
    /// the order values were observed or merged in.
    fn normalize(&mut self) {
        let c = self.candidates;
        if !c.has(Candidates::FLOAT) {
            self.decimal = DecimalShape::new();
        }
        if !c.has(Candidates::BIGINT) {
            self.max_abs_integer = 0;
        }
        if !c.has(Candidates::BOOLEAN) {
            self.boolean_words = false;
        }
        if !c.has(Candidates::FORMATTED_POINT) {
            self.point_shape = DecimalShape::new();
        }
        if !c.has(Candidates::FORMATTED_COMMA) {
            self.comma_shape = DecimalShape::new();
        }
        if c.0 & Candidates::FORMATTED == 0 {
            self.decoration = None;
        }
    }

    /// Number of non-null values observed.
    pub fn non_null_count(&self) -> u64 {
        self.non_null_count
    }

    /// Number of null values observed.
    pub fn null_count(&self) -> u64 {
        self.null_count
    }

    /// Returns the strictest type compatible with every observed value
    /// (equivalent to [`finish_with(Mode::Strict)`](Self::finish_with)).
    pub fn finish(&self) -> InferredType {
        self.finish_with(Mode::Strict)
    }

    /// Returns the type for the observed values, with the headroom `mode` asks for.
    pub fn finish_with(&self, mode: Mode) -> InferredType {
        let strict = self.finish_strict();
        match mode {
            Mode::Strict => strict,
            Mode::Smart => InferredType {
                sql_type: self.widen(strict.sql_type),
                nullable: true,
                date_format: strict.date_format,
                decimal_mark: strict.decimal_mark,
            },
        }
    }

    fn widen(&self, sql_type: SqlType) -> SqlType {
        match sql_type {
            SqlType::Boolean if !self.boolean_words => SqlType::Integer,
            SqlType::Integer
                if self.max_abs_integer > SMART_BIGINT_THRESHOLD
                    || self
                        .formatted()
                        .is_some_and(|(_, shape)| shape.integer_digits >= 9) =>
            {
                SqlType::BigInt
            }
            SqlType::Char(n) | SqlType::Varchar(n) => SqlType::Varchar(smart_length(n)),
            SqlType::Decimal { precision, scale } => SqlType::Decimal {
                precision: (precision + SMART_DECIMAL_HEADROOM)
                    .clamp(SMART_MIN_DECIMAL_PRECISION, MAX_DECIMAL_PRECISION),
                scale,
            },
            other => other,
        }
    }

    fn finish_strict(&self) -> InferredType {
        let nullable = self.null_count > 0 || self.non_null_count == 0;
        let (mut sql_type, date_format, mut decimal_mark) = self.finish_type();
        if self.kept_as_text() {
            sql_type = self.text_type();
            decimal_mark = None;
        }
        InferredType {
            sql_type,
            nullable,
            date_format,
            decimal_mark,
        }
    }

    /// The strictest type, ignoring [`with_numbers_as_text`](Self::with_numbers_as_text).
    fn finish_type(&self) -> (SqlType, Option<DateFormat>, Option<DecimalMark>) {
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
        } else if let Some((mark, shape)) = self.formatted() {
            let plain = self.decoration == Some(Decoration::Plain);
            let sql_type = match (
                plain && shape.exact,
                shape.fraction_digits,
                shape.integer_digits,
            ) {
                (true, 0, 0..=9) => SqlType::Integer,
                (true, 0, 10..=18) => SqlType::BigInt,
                _ => shape.to_sql_type().unwrap_or(SqlType::Float),
            };
            return (sql_type, None, Some(mark));
        } else if c.has(Candidates::DATETIME) {
            SqlType::Datetime
        } else if c.has(Candidates::DATETIME_TZ) {
            SqlType::DatetimeTz
        } else if c.has(Candidates::DATE | Candidates::SLASH_DATE) {
            return (SqlType::Date, Some(self.date_format()), None);
        } else if c.has(Candidates::TIME) {
            SqlType::Time
        } else if c.has(Candidates::UUID) {
            SqlType::Uuid
        } else if c.has(Candidates::JSON) {
            SqlType::Json
        } else {
            self.text_type()
        };
        (sql_type, None, None)
    }

    fn text_type(&self) -> SqlType {
        if let UniformLength::Exactly(n) = self.uniform_length {
            SqlType::Char(n)
        } else {
            SqlType::Varchar(self.max_len)
        }
    }

    /// Whether a numeric column is reported as text because of
    /// [`with_numbers_as_text`](Self::with_numbers_as_text).
    fn kept_as_text(&self) -> bool {
        self.numbers_as_text
            && matches!(
                self.finish_type().0,
                SqlType::Integer | SqlType::BigInt | SqlType::Float | SqlType::Decimal { .. }
            )
    }

    /// For a column of formatted numbers that are not all plain numbers, the decimal mark they
    /// are read with and their digits.
    fn formatted(&self) -> Option<(DecimalMark, DecimalShape)> {
        let c = self.candidates;
        if c.0 & (Candidates::BOOLEAN | Candidates::NUMERIC) != 0 {
            return None;
        }
        let mark = match (
            c.has(Candidates::FORMATTED_POINT),
            c.has(Candidates::FORMATTED_COMMA),
        ) {
            (true, true) => self.decimal_mark,
            (true, false) => DecimalMark::Point,
            (false, true) => DecimalMark::Comma,
            (false, false) => return None,
        };
        let shape = match mark {
            DecimalMark::Comma => self.comma_shape,
            _ => self.point_shape,
        };
        Some((mark, shape))
    }

    /// The format of a column whose candidates include a date format.
    fn date_format(&self) -> DateFormat {
        let c = self.candidates;
        match (
            c.has(Candidates::DATE),
            c.has(Candidates::DATE_MONTH_FIRST),
            c.has(Candidates::DATE_DAY_FIRST),
        ) {
            (true, ..) => DateFormat::Iso,
            (false, true, true) => match self.date_order {
                DateOrder::MonthFirst => DateFormat::MonthFirst,
                DateOrder::DayFirst => DateFormat::DayFirst,
            },
            (false, true, false) => DateFormat::MonthFirst,
            (false, false, _) => DateFormat::DayFirst,
        }
    }

    /// Explains a result that may not be what was expected, or returns `None`:
    ///
    /// - When a column is text only because of a few values, it names them, for example
    ///   `"invalid-date" (row 5) is not a date; the other 6 values are`. Rows are known for
    ///   values recorded with [`observe_in_row`](Self::observe_in_row).
    /// - When a date column's values could be read month-first or day-first, it says which
    ///   order was used.
    pub fn explain(&self) -> Option<String> {
        if self.kept_as_text() {
            return Some(
                "its name suggests codes such as ZIP or phone numbers, so its numbers are kept \
                 as text"
                    .to_owned(),
            );
        }
        if self.mixed_decorations() {
            return Some(
                "every value is a number, but they mix currencies, or currencies and \
                 percentages, so the column is kept as text"
                    .to_owned(),
            );
        }
        let both_marks = self.candidates.0 & Candidates::FORMATTED == Candidates::FORMATTED;
        if both_marks && self.finish_type().2.is_some() {
            let (used, other) = match self.decimal_mark {
                DecimalMark::Comma => ("comma", "point"),
                _ => ("point", "comma"),
            };
            return Some(format!(
                "every number could have a decimal point or a decimal comma; read with a decimal \
                 {used}, not a decimal {other}"
            ));
        }
        match self.finish_strict().sql_type {
            SqlType::Char(_) | SqlType::Varchar(_) if self.non_null_count > 0 => {
                self.explain_text()
            }
            SqlType::Date
                if self.candidates.0 & Candidates::SLASH_DATE == Candidates::SLASH_DATE =>
            {
                let (used, other) = match self.date_order {
                    DateOrder::MonthFirst => ("month/day/year", "day/month/year"),
                    DateOrder::DayFirst => ("day/month/year", "month/day/year"),
                };
                Some(format!(
                    "every date could be read as {used} or {other}; read as {used}"
                ))
            }
            _ => None,
        }
    }

    /// Whether every value is a formatted number with some decimal mark, but the column is not
    /// one because they mix currencies, or currencies and percentages.
    fn mixed_decorations(&self) -> bool {
        self.non_null_count > 0
            && self.candidates.0 & (Candidates::BOOLEAN | Candidates::NUMERIC) == 0
            && [Candidates::FORMATTED_POINT, Candidates::FORMATTED_COMMA]
                .iter()
                .any(|&flag| {
                    // Every other way out of the candidates records a mismatching value.
                    self.tracked.has(flag)
                        && !self.candidates.has(flag)
                        && self.mismatches[flag.trailing_zeros() as usize].is_empty()
                })
    }

    fn explain_text(&self) -> Option<String> {
        // The type the fewest values kept the column from; ties go to the stricter type.
        let (flag, mismatches) = TYPE_NAMES
            .iter()
            .map(|&(flag, ..)| (flag, &self.mismatches[flag.trailing_zeros() as usize]))
            .filter(|(flag, list)| {
                let matched = self.non_null_count - list.len() as u64;
                self.tracked.has(*flag) && !list.is_empty() && matched >= 2 * list.len() as u64
            })
            .min_by_key(|(_, list)| list.len())?;
        let (_, singular, plural) = TYPE_NAMES.iter().find(|(f, ..)| *f == flag)?;
        let quoted: Vec<String> = mismatches
            .iter()
            .map(|m| match m.row {
                Some(row) => format!("{:?} (row {row})", m.value),
                None => format!("{:?}", m.value),
            })
            .collect();
        let values = match quoted.as_slice() {
            [one] => one.clone(),
            [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
            [] => return None,
        };
        if flag & Candidates::NUMERIC != 0 && mismatches.iter().all(|m| has_leading_zero(&m.value))
        {
            let what = if mismatches.len() == 1 {
                "has a leading zero"
            } else {
                "have leading zeros"
            };
            return Some(format!(
                "{values} {what}, so the column is kept as text to preserve them"
            ));
        }
        let matched = self.non_null_count - mismatches.len() as u64;
        let others = if matched == 1 {
            "the other value is".to_owned()
        } else {
            format!("the other {matched} values are")
        };
        Some(if mismatches.len() == 1 {
            format!("{values} is not {singular}; {others}")
        } else {
            format!("{values} are not {plural}; {others}")
        })
    }
}

/// A string length with at least 50% spare capacity, rounded up to a power of two.
fn smart_length(n: usize) -> usize {
    if n == 0 {
        SMART_EMPTY_VARCHAR
    } else {
        (n + n.div_ceil(2))
            .next_power_of_two()
            .max(SMART_MIN_VARCHAR)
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

/// `true` for `xxxxxxxx-xxxx-xxxx-xxxx-xxxxxxxxxxxx` with hexadecimal digits.
fn is_uuid(value: &str) -> bool {
    let b = value.as_bytes();
    b.len() == 36
        && b.iter().enumerate().all(|(i, c)| match i {
            8 | 13 | 18 | 23 => *c == b'-',
            _ => c.is_ascii_hexdigit(),
        })
}

/// `true` for a syntactically valid JSON object or array (scalars are left to other types).
fn is_json_container(value: &str) -> bool {
    let bytes = value.as_bytes();
    matches!(
        (bytes.first(), bytes.last()),
        (Some(b'{'), Some(b'}')) | (Some(b'['), Some(b']'))
    ) && serde_json::from_str::<serde::de::IgnoredAny>(value).is_ok()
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
    fn uuid() {
        assert_eq!(
            infer_sql_type(&[
                "123e4567-e89b-12d3-a456-426614174000",
                "",
                "A987FBC9-4BED-3078-CF07-9141BA07C9F3",
            ]),
            SqlType::Uuid
        );
        // Not quite UUIDs: fall back to fixed-length text.
        assert_eq!(
            infer_sql_type(&["123e4567-e89b-12d3-a456-42661417400g"]),
            SqlType::Char(36)
        );
        assert_eq!(
            infer_sql_type(&["123e4567e89b12d3a456426614174000"]),
            SqlType::Char(32)
        );
    }

    #[test]
    fn json() {
        assert_eq!(
            infer_sql_type(&[r#"{"a": 1, "b": [true, null]}"#, "[1, 2, 3]", "{}"]),
            SqlType::Json
        );
        // Malformed JSON, or bare scalars, are not JSON columns.
        assert_eq!(infer_sql_type(&[r#"{"a": 1"#, "{}"]), SqlType::Varchar(7));
        assert_eq!(infer_sql_type(&["{not json}"]), SqlType::Char(10));
        assert_eq!(infer_sql_type(&[r#""text""#]), SqlType::Char(6));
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
    fn yes_no_booleans() {
        assert_eq!(infer_sql_type(&["yes", "No", "YES"]), SqlType::Boolean);
        assert_eq!(infer_sql_type(&["Y", "n", "y"]), SqlType::Boolean);
        assert_eq!(infer_sql_type(&["yes", "maybe"]), SqlType::Varchar(5));
        // Word literals keep a column boolean in smart mode too.
        assert_eq!(smart(&["y", "n"]).sql_type, SqlType::Boolean);
    }

    #[test]
    fn time() {
        assert_eq!(infer_sql_type(&["10:30", "9:05", "23:59"]), SqlType::Time);
        assert_eq!(
            infer_sql_type(&["10:30:00", "", "00:00:00.123456"]),
            SqlType::Time
        );
        assert_eq!(infer_sql_type(&["10:30", "25:00"]), SqlType::Char(5));
    }

    fn finish(values: &[&str], order: DateOrder) -> InferredType {
        let mut inf = ColumnInferrer::new().with_date_order(order);
        for v in values {
            inf.observe(v);
        }
        inf.finish()
    }

    #[test]
    fn month_first_and_day_first_dates() {
        use DateOrder::{DayFirst, MonthFirst};
        let format = |values: &[&str], order| {
            let t = finish(values, order);
            (t.sql_type, t.date_format)
        };
        let date = |f| (SqlType::Date, Some(f));
        assert_eq!(
            format(&["2024-01-15", "2023-12-31"], MonthFirst),
            date(DateFormat::Iso)
        );
        // Only one order fits, whatever the preference.
        assert_eq!(
            format(&["12/31/2024", "1/2/2024"], DayFirst),
            date(DateFormat::MonthFirst)
        );
        assert_eq!(
            format(&["31.12.2024", "1.2.2024"], MonthFirst),
            date(DateFormat::DayFirst)
        );
        // Both fit: the preference decides.
        assert_eq!(
            format(&["01/02/2024", "03/04/2024"], MonthFirst),
            date(DateFormat::MonthFirst)
        );
        assert_eq!(
            format(&["01/02/2024", "03/04/2024"], DayFirst),
            date(DateFormat::DayFirst)
        );
        // Neither order fits every value, or formats are mixed.
        assert_eq!(
            format(&["12/31/2024", "31/12/2024"], MonthFirst).0,
            SqlType::Char(10)
        );
        assert_eq!(
            format(&["2024-01-15", "1/15/2024"], MonthFirst).0,
            SqlType::Varchar(10)
        );
        assert_eq!(format(&["2024-01-15"], MonthFirst).1, Some(DateFormat::Iso));
        assert_eq!(format(&["12"], MonthFirst).1, None);
    }

    fn formatted(values: &[&str], mark: DecimalMark) -> (SqlType, Option<DecimalMark>) {
        let mut inf = ColumnInferrer::new().with_decimal_mark(mark);
        for v in values {
            inf.observe(v);
        }
        let t = inf.finish();
        (t.sql_type, t.decimal_mark)
    }

    #[test]
    fn formatted_numbers() {
        use DecimalMark::{Comma, Point};
        let decimal = |precision, scale| SqlType::Decimal { precision, scale };
        assert_eq!(
            formatted(&["$1,234.50", "$9.99", "($12,000.00)"], Point),
            (decimal(7, 2), Some(Point))
        );
        assert_eq!(
            formatted(&["1.234,50 €", "-9,99 €"], Point),
            (decimal(6, 2), Some(Comma))
        );
        assert_eq!(
            formatted(&["45%", "-3.5%", "100%"], Point),
            (decimal(4, 1), Some(Point))
        );
        // Whole numbers without a symbol stay integers, sized by their digits.
        assert_eq!(
            formatted(&["1,234,567", "12"], Point),
            (SqlType::Integer, Some(Point))
        );
        assert_eq!(
            formatted(&["1,234,567,890", "12"], Point),
            (SqlType::BigInt, Some(Point))
        );
        // Currency amounts are exact decimals even when whole.
        assert_eq!(
            formatted(&["$5", "$12"], Point),
            (decimal(2, 0), Some(Point))
        );
        // Plain numbers keep their plain types and need no unformatting.
        assert_eq!(formatted(&["1234", "5"], Point), (SqlType::Integer, None));
        assert_eq!(formatted(&["1.5", "2.25"], Comma), (decimal(3, 2), None));
        // Plain numbers may mix with formatted ones.
        assert_eq!(
            formatted(&["999", "1,000"], Point),
            (SqlType::Integer, Some(Point))
        );
    }

    #[test]
    fn ambiguous_decimal_marks_follow_the_preference() {
        use DecimalMark::{Comma, Point};
        let values = ["1,234", "5,678"];
        assert_eq!(formatted(&values, Point), (SqlType::Integer, Some(Point)));
        assert_eq!(
            formatted(&values, Comma),
            (
                SqlType::Decimal {
                    precision: 4,
                    scale: 3
                },
                Some(Comma)
            )
        );
        // `1,234.5` only fits a decimal point, so the preference does not matter.
        assert_eq!(formatted(&["1,234", "1,234.5"], Comma).1, Some(Point));
        assert_eq!(
            explain(&["1,234", "5,678"]).as_deref(),
            Some(
                "every number could have a decimal point or a decimal comma; read with a \
                 decimal point, not a decimal comma"
            )
        );
        assert_eq!(explain(&["1,234", "1,234.5"]), None);
    }

    #[test]
    fn mixed_currencies_are_text() {
        for values in [&["$5", "€5"][..], &["$5", "5%"], &["12%", "1,234", "$5"]] {
            assert!(
                matches!(
                    formatted(values, DecimalMark::Point).0,
                    SqlType::Char(_) | SqlType::Varchar(_)
                ),
                "{values:?}"
            );
            assert_eq!(
                explain(values).as_deref(),
                Some(
                    "every value is a number, but they mix currencies, or currencies and \
                     percentages, so the column is kept as text"
                ),
                "{values:?}"
            );
        }
        // Not every value is a number: the usual explanation.
        assert!(
            explain(&["$5", "$6", "$7", "n/a dollars"])
                .unwrap()
                .contains("is not a number")
        );
    }

    #[test]
    fn numbers_as_text() {
        let finish = |values: &[&str]| {
            let mut inf = ColumnInferrer::new().with_numbers_as_text(true);
            for v in values {
                inf.observe(v);
            }
            (inf.finish().sql_type, inf.explain())
        };
        let (sql_type, note) = finish(&["10001", "94105"]);
        assert_eq!(sql_type, SqlType::Char(5));
        assert!(note.unwrap().contains("its name suggests codes"));
        assert_eq!(finish(&["5551234", "555123"]).0, SqlType::Varchar(7));
        // Only numbers are affected.
        assert_eq!(finish(&["2024-01-15"]), (SqlType::Date, None));
        assert_eq!(finish(&["true", "false"]), (SqlType::Boolean, None));
        assert_eq!(finish(&["abc"]), (SqlType::Char(3), None));
    }

    fn explain(values: &[&str]) -> Option<String> {
        let mut inf = ColumnInferrer::new();
        for (i, v) in values.iter().enumerate() {
            if v.is_empty() {
                inf.observe_null();
            } else {
                inf.observe_in_row(v, i as u64 + 1);
            }
        }
        inf.explain()
    }

    #[test]
    fn explains_values_that_keep_a_column_text() {
        assert_eq!(
            explain(&["2023-01-01", "2023-02-01", "invalid-date", "2023-04-01"]).as_deref(),
            Some(r#""invalid-date" (row 3) is not a date; the other 3 values are"#)
        );
        assert_eq!(
            explain(&["1", "NA", "2", "3", "?", "4", ""]).as_deref(),
            Some(r#""NA" (row 2) and "?" (row 5) are not integers; the other 4 values are"#)
        );
        assert_eq!(
            explain(&["1.5", "2", "x", "4"]).as_deref(),
            Some(r#""x" (row 3) is not a number; the other 3 values are"#)
        );
        assert_eq!(
            explain(&["10001", "02134", "94105"]).as_deref(),
            Some(
                r#""02134" (row 2) has a leading zero, so the column is kept as text to preserve them"#
            )
        );
        assert_eq!(
            explain(&["yes", "no", "maybe", "yes"]).as_deref(),
            Some(r#""maybe" (row 3) is not a boolean; the other 3 values are"#)
        );
        // Long values are shortened.
        let long = "x".repeat(50);
        let note = explain(&["1", "2", &long, "3"]).unwrap();
        assert!(
            note.starts_with(&format!("\"{}…\" (row 3)", "x".repeat(40))),
            "{note}"
        );
    }

    #[test]
    fn no_explanation_when_values_are_mostly_text() {
        assert_eq!(explain(&["apple", "banana", "cherry"]), None);
        // As many mismatches as matches: not a near miss.
        assert_eq!(explain(&["1", "x"]), None);
        // More mismatches than are ever explained.
        assert_eq!(
            explain(&["1", "2", "3", "4", "5", "6", "7", "8", "a", "b", "c", "d"]),
            None
        );
        assert_eq!(explain(&["1", "2"]), None);
        assert_eq!(explain(&[""]), None);
    }

    #[test]
    fn explains_ambiguous_date_order() {
        assert_eq!(
            explain(&["01/02/2024", "03/04/2024"]).as_deref(),
            Some(
                "every date could be read as month/day/year or day/month/year; read as month/day/year"
            )
        );
        assert_eq!(explain(&["12/31/2024"]), None);
    }

    #[test]
    fn explanations_survive_merging() {
        let values = ["1", "2", "x", "3", "4", "5", "6", "y"];
        let feed = |range: std::ops::Range<usize>| {
            let mut inf = ColumnInferrer::new();
            for i in range {
                inf.observe_in_row(values[i], i as u64 + 1);
            }
            inf
        };
        let whole = feed(0..values.len());
        for split in 0..=values.len() {
            let merged = feed(split..values.len()).merge(&feed(0..split));
            assert_eq!(merged, whole);
        }
        assert_eq!(
            whole.explain().as_deref(),
            Some(r#""x" (row 3) and "y" (row 8) are not integers; the other 6 values are"#)
        );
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

    fn smart(values: &[&str]) -> InferredType {
        let mut inf = ColumnInferrer::new();
        for v in values {
            if v.is_empty() {
                inf.observe_null();
            } else {
                inf.observe(v);
            }
        }
        inf.finish_with(Mode::Smart)
    }

    #[test]
    fn smart_mode() {
        let ty = |values: &[&str]| smart(values).sql_type;
        assert_eq!(ty(&["US", "DE"]), SqlType::Varchar(16));
        assert_eq!(ty(&["apple", "banana"]), SqlType::Varchar(16));
        assert_eq!(ty(&[&"x".repeat(20)]), SqlType::Varchar(32));
        assert_eq!(ty(&[&"x".repeat(100)]), SqlType::Varchar(256));
        assert_eq!(ty(&[""]), SqlType::Varchar(256));
        assert_eq!(
            ty(&["19.99", "1200.50"]),
            SqlType::Decimal {
                precision: 18,
                scale: 2
            }
        );
        assert_eq!(
            ty(&["1234567890123456789012345678901234567.5"]),
            SqlType::Decimal {
                precision: 38,
                scale: 1
            }
        );
        assert_eq!(ty(&["1", "250000000"]), SqlType::BigInt);
        assert_eq!(ty(&["1", "-200000000"]), SqlType::Integer);
        assert_eq!(ty(&["1", "0", "1"]), SqlType::Integer);
        assert_eq!(ty(&["true", "0"]), SqlType::Boolean);
        assert_eq!(ty(&["2024-01-01"]), SqlType::Date);
        assert!(smart(&["1"]).nullable);
    }

    #[test]
    fn strict_is_the_default() {
        let mut inf = ColumnInferrer::new();
        inf.observe("US");
        assert_eq!(inf.finish(), inf.finish_with(Mode::Strict));
        assert_eq!(inf.finish().sql_type, SqlType::Char(2));
        assert!(!inf.finish().nullable);
    }

    #[test]
    fn merge_matches_sequential() {
        let values = [
            "1",
            "",
            "true",
            "abc",
            "22",
            "2023-01-01",
            "x",
            "1.25",
            "1e3",
            "900000000",
        ];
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
