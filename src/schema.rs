//! Reading CSV input and inferring a table schema from it.

use std::collections::HashSet;
use std::hash::{BuildHasher, BuildHasherDefault, DefaultHasher, Hasher};
use std::io::Read;

use csv::{ReaderBuilder, StringRecord, Trim};
use rayon::prelude::*;

use crate::error::{Error, Result};
use crate::inference::{ColumnInferrer, DateFormat, DateOrder, InferredType, Mode, SqlType};
use crate::number::DecimalMark;
use crate::python::PkStrategy;

/// Number of records buffered before they are inferred in parallel.
const BATCH_SIZE: usize = 16 * 1024;

/// Fewest records one parallel task infers.
const MIN_ROWS_PER_TASK: usize = 1024;

/// Uniqueness is tracked for at most this many distinct values per column (about 16 MB each);
/// beyond that a column's uniqueness is reported as unknown.
const MAX_UNIQUENESS_TRACKED: usize = 1 << 20;

/// Values longer than this many bytes are not plausible keys, so their column is not tracked.
const MAX_KEY_LEN: usize = 64;

/// Values treated as `NULL` by default, in addition to the empty string (see
/// [`InferenceOptions::default_null_values`]). `NA` and `None` are left out because they are
/// also real values, such as the country code for Namibia.
pub const DEFAULT_NULL_VALUES: &[&str] =
    &["NULL", "null", "Null", "N/A", "n/a", "#N/A", "NaN", "nan"];

/// Options controlling how CSV input is read and interpreted.
///
/// Build one with the `with_*` methods, starting from [`InferenceOptions::new`]:
///
/// ```
/// use csv_sql_inference::{InferenceOptions, Mode};
///
/// let options = InferenceOptions::new()
///     .with_delimiter(b';')
///     .with_null_value("NULL")
///     .with_mode(Mode::Smart);
/// assert_eq!(options.delimiter, b';');
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
// Independent switches, each set with its own `with_*` method.
#[allow(clippy::struct_excessive_bools)]
pub struct InferenceOptions {
    /// Field delimiter. Defaults to `,`.
    pub delimiter: u8,
    /// Quote character. Defaults to `"`.
    pub quote: u8,
    /// Strip leading and trailing whitespace from every field before inference.
    pub trim: bool,
    /// How much headroom inferred types leave for future rows. Defaults to [`Mode::Strict`].
    pub mode: Mode,
    /// Infer `FLOAT` instead of exact `DECIMAL(p,s)` for non-integer numbers.
    pub prefer_float: bool,
    /// Values that represent SQL `NULL` in addition to the empty string and, unless
    /// [`default_null_values`](Self::default_null_values) is off, [`DEFAULT_NULL_VALUES`].
    /// Compared exactly.
    pub null_values: Vec<String>,
    /// Also treat [`DEFAULT_NULL_VALUES`] (`NULL`, `N/A`, `NaN`, ...) as `NULL`. On by default.
    pub default_null_values: bool,
    /// Which number comes first in dates such as `01/02/2024` when every date in a column could
    /// be read either way. Defaults to [`DateOrder::MonthFirst`].
    pub date_order: DateOrder,
    /// Which decimal mark formatted numbers such as `1,234` are read with when every number in
    /// a column could have either. Defaults to [`DecimalMark::Point`]; numbers that can only be
    /// read one way, such as `1.234,50`, are read that way regardless.
    pub decimal_mark: DecimalMark,
    /// Keep numeric columns as text when their name says they hold codes rather than
    /// quantities: names containing `zip`, `postcode`, `postal`, `phone`, `fax`, `ssn`, `isbn`,
    /// `ean`, `upc`, `barcode` or `iban`, and names that are just `tel`, `mobile` or `cell`
    /// (optionally followed by `number` or `no`). On by default.
    pub name_hints: bool,
    /// Check which columns are unique, filling in [`Column::unique`]. Off by default because it
    /// makes inference noticeably slower.
    pub track_uniqueness: bool,
    /// Read at most this many data rows. Faster on huge files, but rows after the limit may
    /// not fit the inferred types. `None` (the default) reads everything.
    pub max_rows: Option<u64>,
}

impl Default for InferenceOptions {
    fn default() -> Self {
        Self {
            delimiter: b',',
            quote: b'"',
            trim: false,
            mode: Mode::Strict,
            prefer_float: false,
            null_values: Vec::new(),
            default_null_values: true,
            date_order: DateOrder::MonthFirst,
            decimal_mark: DecimalMark::Point,
            name_hints: true,
            track_uniqueness: false,
            max_rows: None,
        }
    }
}

impl InferenceOptions {
    /// Default options: comma-delimited, `"` quotes, no trimming, empty fields and
    /// [`DEFAULT_NULL_VALUES`] are null, [`Mode::Strict`], `DECIMAL` for fractional numbers,
    /// and ambiguous dates read month-first.
    pub fn new() -> Self {
        Self::default()
    }

    /// Sets the field delimiter.
    #[must_use]
    pub fn with_delimiter(mut self, delimiter: u8) -> Self {
        self.delimiter = delimiter;
        self
    }

    /// Sets the quote character.
    #[must_use]
    pub fn with_quote(mut self, quote: u8) -> Self {
        self.quote = quote;
        self
    }

    /// Sets whether fields are trimmed before inference.
    #[must_use]
    pub fn with_trim(mut self, trim: bool) -> Self {
        self.trim = trim;
        self
    }

    /// Sets the inference mode.
    #[must_use]
    pub fn with_mode(mut self, mode: Mode) -> Self {
        self.mode = mode;
        self
    }

    /// Sets whether fractional numbers are inferred as `FLOAT` instead of `DECIMAL(p,s)`.
    #[must_use]
    pub fn with_prefer_float(mut self, prefer_float: bool) -> Self {
        self.prefer_float = prefer_float;
        self
    }

    /// Sets whether to check which columns are unique. Needed for
    /// [`Schema::suggested_primary_key`].
    #[must_use]
    pub fn with_track_uniqueness(mut self, track: bool) -> Self {
        self.track_uniqueness = track;
        self
    }

    /// Sets the most data rows to read. See [`InferenceOptions::max_rows`].
    #[must_use]
    pub fn with_max_rows(mut self, max_rows: Option<u64>) -> Self {
        self.max_rows = max_rows;
        self
    }

    /// Sets whether [`DEFAULT_NULL_VALUES`] are treated as `NULL`.
    #[must_use]
    pub fn with_default_null_values(mut self, enabled: bool) -> Self {
        self.default_null_values = enabled;
        self
    }

    /// Sets which order ambiguous dates such as `01/02/2024` are read in.
    #[must_use]
    pub fn with_date_order(mut self, order: DateOrder) -> Self {
        self.date_order = order;
        self
    }

    /// Sets which decimal mark ambiguous formatted numbers such as `1,234` are read with.
    #[must_use]
    pub fn with_decimal_mark(mut self, mark: DecimalMark) -> Self {
        self.decimal_mark = mark;
        self
    }

    /// Sets whether numeric columns named like codes (`zip`, `phone`, ...) are kept as text.
    /// See [`InferenceOptions::name_hints`].
    #[must_use]
    pub fn with_name_hints(mut self, enabled: bool) -> Self {
        self.name_hints = enabled;
        self
    }

    /// Whether `value` is read as `NULL` with these options.
    pub fn is_null(&self, value: &str) -> bool {
        value.is_empty()
            || (self.default_null_values && DEFAULT_NULL_VALUES.contains(&value))
            || self.null_values.iter().any(|v| v == value)
    }

    /// Adds a value that represents `NULL`, in addition to the empty string.
    #[must_use]
    pub fn with_null_value(mut self, value: impl Into<String>) -> Self {
        self.null_values.push(value.into());
        self
    }

    /// Adds several values that represent `NULL`.
    #[must_use]
    pub fn with_null_values<I, S>(mut self, values: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.null_values.extend(values.into_iter().map(Into::into));
        self
    }
}

/// A single column of an inferred schema.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct Column {
    /// Column name. Header names are trimmed, blank names become `column_<n>` and
    /// duplicates (compared case-insensitively) get a numeric suffix, so names are unique
    /// and non-empty.
    pub name: String,
    /// Inferred type.
    pub sql_type: SqlType,
    /// Whether the column accepts nulls (see [`InferredType::nullable`]).
    pub nullable: bool,
    /// Number of null values in the input.
    pub null_count: u64,
    /// Whether every value is non-null and distinct: `Some(true)` if so, `Some(false)` if a
    /// null or duplicate was found, and `None` if it was not checked
    /// ([`InferenceOptions::track_uniqueness`] off, values longer than 64 bytes, or more than
    /// about a million rows).
    pub unique: Option<bool>,
    /// For a [`SqlType::Date`] column, how its values are written; `None` for other types.
    pub date_format: Option<DateFormat>,
    /// For a numeric column whose values have thousands separators, a currency symbol or a
    /// percent sign, the decimal mark they use (see [`InferredType::decimal_mark`]); `None`
    /// otherwise. Such values must have their symbols and separators removed before loading.
    pub decimal_mark: Option<DecimalMark>,
    /// Why the column got a type that may be unexpected, if it did: the few values that kept it
    /// from a stricter type, which order ambiguous dates were read in, or that its name kept it
    /// as text. See
    /// [`ColumnInferrer::explain`].
    pub note: Option<String>,
}

/// The inferred schema of a CSV file.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[non_exhaustive]
pub struct Schema {
    /// Columns in header order.
    pub columns: Vec<Column>,
    /// Number of data rows read (excluding the header).
    pub row_count: u64,
    /// Whether reading stopped at [`InferenceOptions::max_rows`] with rows left over, so the
    /// schema describes only a sample of the input.
    pub sampled: bool,
}

impl Schema {
    /// Returns the column with the given name, if any.
    pub fn column(&self, name: &str) -> Option<&Column> {
        self.columns.iter().find(|c| c.name == name)
    }

    /// The column that best fits as a primary key, if any.
    ///
    /// A candidate must be unique and never null (see [`Column::unique`]) and have an integer,
    /// UUID or string type. Among candidates, a column named `id` is preferred, then names
    /// ending in `id`, `uuid` or `key` (`order_id`, `OrderID`, `user_key`), then integer and UUID
    /// types over strings, then the leftmost column.
    pub fn suggested_primary_key(&self) -> Option<&Column> {
        if self.row_count == 0 {
            return None;
        }
        self.columns
            .iter()
            .enumerate()
            .filter(|(_, c)| {
                c.unique == Some(true)
                    && c.null_count == 0
                    && matches!(
                        c.sql_type,
                        SqlType::Integer
                            | SqlType::BigInt
                            | SqlType::Uuid
                            | SqlType::Char(_)
                            | SqlType::Varchar(_)
                    )
            })
            .min_by_key(|&(i, c)| {
                let words = name_words(&c.name);
                let name_rank = match words.as_slice() {
                    [only] if only == "id" => 0,
                    [.., last] if matches!(last.as_str(), "id" | "uuid" | "key") => 1,
                    _ => 2,
                };
                let type_rank =
                    u8::from(matches!(c.sql_type, SqlType::Char(_) | SqlType::Varchar(_)));
                (name_rank, type_rank, i)
            })
            .map(|(_, c)| c)
    }

    /// Validates `pk` against the columns and returns the existing column it names, if any.
    pub(crate) fn resolve_primary_key(&self, pk: &PkStrategy) -> Result<Option<&Column>> {
        match pk {
            PkStrategy::ExistingColumn(name) => {
                let col = self
                    .columns
                    .iter()
                    .find(|c| c.name == *name)
                    .or_else(|| {
                        self.columns
                            .iter()
                            .find(|c| c.name.eq_ignore_ascii_case(name))
                    })
                    .ok_or_else(|| Error::PrimaryKeyNotFound(name.clone()))?;
                if col.null_count > 0 {
                    return Err(Error::PrimaryKeyNullable(col.name.clone()));
                }
                Ok(Some(col))
            }
            PkStrategy::CreateColumn(name) => {
                if self
                    .columns
                    .iter()
                    .any(|c| c.name.eq_ignore_ascii_case(name))
                {
                    return Err(Error::PrimaryKeyCollision(name.clone()));
                }
                Ok(None)
            }
            PkStrategy::None => Ok(None),
        }
    }

    /// Column types in header order.
    pub fn types(&self) -> Vec<SqlType> {
        self.columns.iter().map(|c| c.sql_type).collect()
    }
}

/// Infers a schema from CSV data with a header row, using default [`InferenceOptions`].
///
/// # Errors
///
/// See [`infer_schema_with`].
pub fn infer_schema<R: Read>(reader: R) -> Result<Schema> {
    infer_schema_with(reader, &InferenceOptions::default())
}

/// Infers a schema from CSV data with a header row.
///
/// Input is streamed in batches, so memory use is bounded by the batch size rather than by
/// the size of the input. Each batch is processed in parallel.
///
/// # Errors
///
/// Returns [`Error::EmptyInput`] if there is no header row, [`Error::Csv`] if a record is
/// malformed (for example it has a different number of fields than the header, or is not
/// valid UTF-8), and [`Error::Io`] if reading fails.
pub fn infer_schema_with<R: Read>(reader: R, options: &InferenceOptions) -> Result<Schema> {
    let mut rdr = ReaderBuilder::new()
        .has_headers(true)
        .delimiter(options.delimiter)
        .quote(options.quote)
        .trim(if options.trim { Trim::All } else { Trim::None })
        .from_reader(reader);

    let headers = rdr.headers()?.clone();
    if headers.is_empty() {
        return Err(Error::EmptyInput);
    }

    let mut null_values: HashSet<&str> = options.null_values.iter().map(String::as_str).collect();
    if options.default_null_values {
        null_values.extend(DEFAULT_NULL_VALUES);
    }
    let is_null = |v: &str| v.is_empty() || null_values.contains(v);
    let new_inferrer = ColumnInferrer::new()
        .with_date_order(options.date_order)
        .with_decimal_mark(options.decimal_mark);

    let width = headers.len();
    let mut inferrers = vec![new_inferrer.clone(); width];
    // Grown on demand and reused between batches, so small inputs stay cheap.
    let mut batch: Vec<StringRecord> = Vec::new();
    let mut row_count = 0u64;
    let initial = if options.track_uniqueness {
        Uniqueness::new()
    } else {
        Uniqueness::Unknown
    };
    let mut uniqueness = vec![initial; width];

    let mut sampled = false;
    loop {
        let remaining = options.max_rows.map_or(u64::MAX, |max| max - row_count);
        if remaining == 0 {
            sampled = rdr.read_record(&mut StringRecord::new())?;
            break;
        }
        let limit = usize::try_from(remaining).map_or(BATCH_SIZE, |r| r.min(BATCH_SIZE));
        let mut filled = 0;
        while filled < limit {
            if filled == batch.len() {
                batch.push(StringRecord::new());
            }
            if !rdr.read_record(&mut batch[filled])? {
                break;
            }
            filled += 1;
        }
        if filled == 0 {
            break;
        }
        let first_row = row_count + 1;
        row_count += filled as u64;

        let partial = infer_batch(&batch[..filled], first_row, width, &new_inferrer, &is_null);
        inferrers = merge_all(inferrers, &partial);

        update_uniqueness(&mut uniqueness, &batch[..filled], &is_null);

        if filled < limit {
            break;
        }
    }

    let names = normalize_names(&headers);
    let columns = names
        .into_iter()
        .zip(inferrers.into_iter().zip(&uniqueness))
        .map(|(name, (inferrer, uniqueness))| {
            let inferrer = inferrer.with_numbers_as_text(options.name_hints && names_a_code(&name));
            let InferredType {
                mut sql_type,
                nullable,
                date_format,
                decimal_mark,
                ..
            } = inferrer.finish_with(options.mode);
            if options.prefer_float && matches!(sql_type, SqlType::Decimal { .. }) {
                sql_type = SqlType::Float;
            }
            Column {
                name,
                sql_type,
                nullable,
                null_count: inferrer.null_count(),
                unique: uniqueness.result(),
                date_format,
                decimal_mark,
                note: inferrer.explain(),
            }
        })
        .collect();

    Ok(Schema {
        columns,
        row_count,
        sampled,
    })
}

/// Whether a column name says it holds codes made of digits, such as ZIP or phone numbers,
/// rather than quantities. See [`InferenceOptions::name_hints`].
fn names_a_code(name: &str) -> bool {
    const CODES: &[&str] = &[
        "zip",
        "zipcode",
        "postcode",
        "postal",
        "postalcode",
        "phone",
        "phonenumber",
        "telephone",
        "fax",
        "ssn",
        "isbn",
        "ean",
        "upc",
        "barcode",
        "iban",
    ];
    const PHONES: &[&str] = &["tel", "mobile", "cell"];
    const NUMBER: &[&str] = &["number", "no", "num", "nr"];
    let words = name_words(name);
    if words.iter().any(|w| CODES.contains(&w.as_str())) {
        return true;
    }
    match words.as_slice() {
        [word] => PHONES.contains(&word.as_str()),
        [word, suffix] => PHONES.contains(&word.as_str()) && NUMBER.contains(&suffix.as_str()),
        _ => false,
    }
}

/// Infers each column of a batch of records in parallel; `first_row` is the data row number of
/// the first record.
fn infer_batch(
    records: &[StringRecord],
    first_row: u64,
    width: usize,
    new_inferrer: &ColumnInferrer,
    is_null: &(impl Fn(&str) -> bool + Sync),
) -> Vec<ColumnInferrer> {
    records
        .par_iter()
        // Each chunk starts with fresh inferrers; small chunks would repeat that set-up cost.
        .with_min_len(MIN_ROWS_PER_TASK)
        .enumerate()
        .fold(
            || vec![new_inferrer.clone(); width],
            |mut acc, (i, record)| {
                for (inferrer, value) in acc.iter_mut().zip(record.iter()) {
                    if is_null(value) {
                        inferrer.observe_null();
                    } else {
                        inferrer.observe_in_row(value, first_row + i as u64);
                    }
                }
                acc
            },
        )
        .reduce(
            || vec![new_inferrer.clone(); width],
            |a, b| merge_all(a, &b),
        )
}

/// Tracks whether every value in a column is non-null and distinct.
#[derive(Debug, Clone)]
enum Uniqueness {
    Tracking(HashSet<u64, BuildHasherDefault<IdentityHasher>>),
    NotUnique,
    Unknown,
}

impl Uniqueness {
    fn new() -> Self {
        Self::Tracking(HashSet::default())
    }

    fn is_tracking(&self) -> bool {
        matches!(self, Self::Tracking(_))
    }

    fn insert_all(&mut self, fingerprints: &[u64]) {
        let Self::Tracking(seen) = self else { return };
        if seen.len() + fingerprints.len() > MAX_UNIQUENESS_TRACKED {
            *self = Self::Unknown;
            return;
        }
        seen.reserve(fingerprints.len());
        if !fingerprints.iter().all(|&f| seen.insert(f)) {
            *self = Self::NotUnique;
        }
    }

    fn result(&self) -> Option<bool> {
        match self {
            Self::Tracking(_) => Some(true),
            Self::NotUnique => Some(false),
            Self::Unknown => None,
        }
    }
}

/// Updates each column's uniqueness tracker with a batch of rows. Hashing runs in parallel
/// across rows; only the set insertions are sequential.
fn update_uniqueness(
    uniqueness: &mut [Uniqueness],
    rows: &[StringRecord],
    is_null: &(impl Fn(&str) -> bool + Sync),
) {
    for (i, tracker) in uniqueness.iter_mut().enumerate() {
        if !tracker.is_tracking() {
            continue;
        }
        if rows.par_iter().any(|r| is_null(&r[i])) {
            *tracker = Uniqueness::NotUnique;
        } else if rows.par_iter().any(|r| r[i].len() > MAX_KEY_LEN) {
            *tracker = Uniqueness::Unknown;
        } else {
            let fingerprints: Vec<u64> = rows.par_iter().map(|r| fingerprint(&r[i])).collect();
            tracker.insert_all(&fingerprints);
        }
    }
}

/// A 64-bit fingerprint of a value. Collisions are vanishingly unlikely at the tracked sizes,
/// and could only make a unique column look non-unique, never the reverse.
fn fingerprint(value: &str) -> u64 {
    BuildHasherDefault::<DefaultHasher>::default().hash_one(value)
}

/// Fingerprints are already well-mixed hashes, so the set uses them directly instead of
/// hashing them a second time.
#[derive(Default)]
struct IdentityHasher(u64);

impl Hasher for IdentityHasher {
    fn finish(&self) -> u64 {
        self.0
    }

    fn write(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.0 = self.0.rotate_left(8) ^ u64::from(b);
        }
    }

    fn write_u64(&mut self, n: u64) {
        self.0 = n;
    }
}

/// Splits a column name into lowercase words at `_`, punctuation and camelCase boundaries.
fn name_words(name: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut current = String::new();
    let mut prev_lower = false;
    for ch in name.chars() {
        if !ch.is_alphanumeric() {
            if !current.is_empty() {
                words.push(std::mem::take(&mut current));
            }
            prev_lower = false;
            continue;
        }
        if ch.is_uppercase() && prev_lower && !current.is_empty() {
            words.push(std::mem::take(&mut current));
        }
        current.extend(ch.to_lowercase());
        prev_lower = ch.is_lowercase() || ch.is_numeric();
    }
    if !current.is_empty() {
        words.push(current);
    }
    words
}

fn merge_all(a: Vec<ColumnInferrer>, b: &[ColumnInferrer]) -> Vec<ColumnInferrer> {
    a.into_iter().zip(b).map(|(x, y)| x.merge(y)).collect()
}

/// Trims header names, fills in blank names and makes duplicates unique.
fn normalize_names(headers: &StringRecord) -> Vec<String> {
    let mut seen = HashSet::new();
    headers
        .iter()
        .enumerate()
        .map(|(i, raw)| {
            let base = match raw.trim() {
                "" => format!("column_{}", i + 1),
                name => name.to_owned(),
            };
            let mut candidate = base.clone();
            let mut suffix = 2;
            while !seen.insert(candidate.to_lowercase()) {
                candidate = format!("{base}_{suffix}");
                suffix += 1;
            }
            candidate
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn infer(csv: &str) -> Schema {
        infer_schema_with(
            csv.as_bytes(),
            &InferenceOptions::new().with_track_uniqueness(true),
        )
        .unwrap()
    }

    #[test]
    fn simple() {
        let schema = infer("name,age,city\nAlice,30,New York\nBob,24,London");
        assert_eq!(schema.row_count, 2);
        assert_eq!(
            schema.types(),
            [SqlType::Varchar(5), SqlType::Integer, SqlType::Varchar(8)]
        );
        assert!(schema.columns.iter().all(|c| !c.nullable));
    }

    #[test]
    fn empty_values_are_null() {
        let schema = infer("name,age,score\nAlice,,100\nBob,24,\nCharlie,30,90.5");
        assert_eq!(
            schema.types(),
            [
                SqlType::Varchar(7),
                SqlType::Integer,
                SqlType::Decimal {
                    precision: 4,
                    scale: 1
                }
            ]
        );
        let options = InferenceOptions {
            prefer_float: true,
            ..InferenceOptions::default()
        };
        let schema = infer_schema_with(
            &b"name,age,score\nAlice,,100\nBob,24,\nCharlie,30,90.5"[..],
            &options,
        )
        .unwrap();
        assert_eq!(
            schema.types(),
            [SqlType::Varchar(7), SqlType::Integer, SqlType::Float]
        );
        let nullable: Vec<bool> = schema.columns.iter().map(|c| c.nullable).collect();
        assert_eq!(nullable, [false, true, true]);
    }

    #[test]
    fn only_headers() {
        let schema = infer("col1,col2\n");
        assert_eq!(schema.row_count, 0);
        assert_eq!(schema.types(), [SqlType::Varchar(0), SqlType::Varchar(0)]);
        assert!(schema.columns.iter().all(|c| c.nullable));
    }

    #[test]
    fn empty_input_is_an_error() {
        assert!(matches!(infer_schema(&b""[..]), Err(Error::EmptyInput)));
    }

    #[test]
    fn ragged_rows_are_an_error() {
        let err = infer_schema(&b"a,b\n1\n"[..]).unwrap_err();
        assert!(matches!(err, Error::Csv(_)), "{err:?}");
    }

    #[test]
    fn invalid_utf8_is_an_error() {
        let err = infer_schema(&b"a\n\xff\xfe\n"[..]).unwrap_err();
        assert!(matches!(err, Error::Csv(_)), "{err:?}");
    }

    #[test]
    fn utf8_bom_is_stripped() {
        let schema = infer("\u{feff}id,name\n1,x\n");
        assert_eq!(schema.columns[0].name, "id");
    }

    #[test]
    fn header_names_are_normalized() {
        let schema = infer(" id ,,ID,id_2,\n1,2,3,4,5\n");
        let names: Vec<&str> = schema.columns.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, ["id", "column_2", "ID_2", "id_2_2", "column_5"]);
    }

    #[test]
    fn custom_null_values_and_trim() {
        let options = InferenceOptions {
            delimiter: b';',
            trim: true,
            null_values: vec!["missing".into(), "-".into()],
            ..InferenceOptions::default()
        };
        let schema = infer_schema_with(&b"a;b\n 1 ;missing\n-; x \n"[..], &options).unwrap();
        assert_eq!(schema.types(), [SqlType::Boolean, SqlType::Char(1)]);
        assert!(schema.columns.iter().all(|c| c.nullable));
    }

    #[test]
    fn default_null_values() {
        let csv = "n,s\n1,NULL\nN/A,x\nNaN,\n4,#N/A\n";
        let schema = infer(csv);
        assert_eq!(schema.types(), [SqlType::Integer, SqlType::Char(1)]);
        let nulls: Vec<u64> = schema.columns.iter().map(|c| c.null_count).collect();
        assert_eq!(nulls, [2, 3]);

        let options = InferenceOptions::new().with_default_null_values(false);
        let schema = infer_schema_with(csv.as_bytes(), &options).unwrap();
        assert_eq!(schema.types(), [SqlType::Varchar(3), SqlType::Varchar(4)]);

        // `NA` is a real value by default (Namibia), but can be added.
        let schema = infer("country\nNA\nUS\n");
        assert_eq!(schema.columns[0].null_count, 0);
        let options = InferenceOptions::new().with_null_value("NA");
        assert!(options.is_null("NA") && options.is_null("NULL") && options.is_null(""));
        assert!(!InferenceOptions::new().is_null("NA"));
    }

    #[test]
    fn date_order_option() {
        let csv = "d\n01/02/2024\n03/04/2024\n";
        let column = |options: InferenceOptions| {
            infer_schema_with(csv.as_bytes(), &options)
                .unwrap()
                .columns
                .remove(0)
        };
        let month_first = column(InferenceOptions::new());
        assert_eq!(month_first.sql_type, SqlType::Date);
        assert_eq!(month_first.date_format, Some(DateFormat::MonthFirst));
        assert!(
            month_first
                .note
                .unwrap()
                .ends_with("read as month/day/year")
        );
        let day_first = column(InferenceOptions::new().with_date_order(DateOrder::DayFirst));
        assert_eq!(day_first.date_format, Some(DateFormat::DayFirst));
    }

    #[test]
    fn name_hints_keep_codes_as_text() {
        let csv = "zip,shipping_zip_code,PhoneNumber,cell,cell_count,zipped,mobile_users\n\
                   10001,94105,5551234,5559876,3,1,7\n";
        let types = |options: InferenceOptions| {
            infer_schema_with(csv.as_bytes(), &options).unwrap().types()
        };
        assert_eq!(
            types(InferenceOptions::new()),
            [
                SqlType::Char(5),
                SqlType::Char(5),
                SqlType::Char(7),
                SqlType::Char(7),
                SqlType::Integer,
                SqlType::Boolean,
                SqlType::Integer,
            ]
        );
        assert_eq!(
            types(InferenceOptions::new().with_name_hints(false))[..4],
            [SqlType::Integer; 4]
        );
    }

    #[test]
    fn decimal_mark_option() {
        let csv = "amount,price\n\"1,234\",\"$1,234.50\"\n\"5,678\",$9.99\n";
        let schema = |mark| {
            infer_schema_with(
                csv.as_bytes(),
                &InferenceOptions::new().with_decimal_mark(mark),
            )
            .unwrap()
        };
        let point = schema(DecimalMark::Point);
        assert_eq!(point.columns[0].sql_type, SqlType::Integer);
        assert_eq!(point.columns[0].decimal_mark, Some(DecimalMark::Point));
        assert!(point.columns[0].note.is_some());
        let comma = schema(DecimalMark::Comma);
        assert_eq!(
            comma.columns[0].sql_type,
            SqlType::Decimal {
                precision: 4,
                scale: 3
            }
        );
        assert_eq!(comma.columns[0].decimal_mark, Some(DecimalMark::Comma));
        // Only a decimal point fits `$1,234.50`.
        assert_eq!(comma.columns[1].decimal_mark, Some(DecimalMark::Point));
        assert_eq!(comma.columns[1].note, None);
    }

    #[test]
    fn notes_name_rows_across_batches() {
        use std::fmt::Write;
        let mut csv = String::from("n\n");
        for i in 0..BATCH_SIZE * 2 {
            let value = if i == BATCH_SIZE + 6 {
                "oops".to_owned()
            } else {
                i.to_string()
            };
            writeln!(csv, "{value}").unwrap();
        }
        let schema = infer(&csv);
        let expected = format!(
            "\"oops\" (row {}) is not an integer; the other {} values are",
            BATCH_SIZE + 7,
            BATCH_SIZE * 2 - 1
        );
        assert_eq!(schema.columns[0].note.as_deref(), Some(expected.as_str()));
        assert_eq!(infer("a\n1\n2\n").columns[0].note, None);
    }

    #[test]
    fn smart_mode_option() {
        let options = InferenceOptions {
            mode: Mode::Smart,
            ..InferenceOptions::default()
        };
        let schema = infer_schema_with(&b"code,n\nUS,1\nDE,\n"[..], &options).unwrap();
        assert_eq!(schema.types(), [SqlType::Varchar(16), SqlType::Integer]);
        assert!(schema.columns.iter().all(|c| c.nullable));
        let nulls: Vec<u64> = schema.columns.iter().map(|c| c.null_count).collect();
        assert_eq!(nulls, [0, 1]);
    }

    #[test]
    fn uniqueness() {
        let schema = infer("id,dup,with_null,long\n1,a,x,short\n2,a,,short2\n3,b,y,short3\n");
        let unique: Vec<Option<bool>> = schema.columns.iter().map(|c| c.unique).collect();
        assert_eq!(unique, [Some(true), Some(false), Some(false), Some(true)]);

        let long = "x".repeat(MAX_KEY_LEN + 1);
        let schema = infer(&format!("v\n{long}\n"));
        assert_eq!(schema.columns[0].unique, None);
    }

    #[test]
    fn max_rows_samples() {
        let read = |csv: &str, max| {
            infer_schema_with(csv.as_bytes(), &InferenceOptions::new().with_max_rows(max)).unwrap()
        };
        let schema = read("n\n1\n2\nx\n", Some(2));
        assert_eq!(schema.row_count, 2);
        assert!(schema.sampled);
        assert_eq!(schema.columns[0].sql_type, SqlType::Integer);

        // Exactly at the limit is not a sample.
        let schema = read("n\n1\n2\n", Some(2));
        assert!(!schema.sampled);
        let schema = read("n\n1\n2\nx\n", None);
        assert!(!schema.sampled);
        assert_eq!(schema.row_count, 3);

        let schema = read("n\n1\n", Some(0));
        assert_eq!(schema.row_count, 0);
        assert!(schema.sampled);
    }

    #[test]
    fn max_rows_across_batches() {
        use std::fmt::Write;
        let mut csv = String::from("n\n");
        for i in 0..BATCH_SIZE * 2 {
            writeln!(csv, "{i}").unwrap();
        }
        let max = (BATCH_SIZE + 3) as u64;
        let schema = infer_schema_with(
            csv.as_bytes(),
            &InferenceOptions::new().with_max_rows(Some(max)),
        )
        .unwrap();
        assert_eq!(schema.row_count, max);
        assert!(schema.sampled);
    }

    #[test]
    fn uniqueness_off_by_default() {
        let schema = infer_schema("id\n1\n2\n".as_bytes()).unwrap();
        assert_eq!(schema.columns[0].unique, None);
        assert!(schema.suggested_primary_key().is_none());
    }

    #[test]
    fn uniqueness_spans_batches() {
        use std::fmt::Write;
        let mut csv = String::from("n,m\n");
        for i in 0..BATCH_SIZE + 10 {
            writeln!(csv, "{i},{}", i % (BATCH_SIZE + 5)).unwrap();
        }
        let schema = infer(&csv);
        assert_eq!(schema.columns[0].unique, Some(true));
        // `m` repeats only after the first batch boundary.
        assert_eq!(schema.columns[1].unique, Some(false));
    }

    #[test]
    fn suggested_primary_key() {
        let pk = |csv: &str| infer(csv).suggested_primary_key().map(|c| c.name.clone());
        assert_eq!(pk("name,id\nx,1\ny,2\n").as_deref(), Some("id"));
        assert_eq!(pk("name,OrderID\nx,1\ny,2\n").as_deref(), Some("OrderID"));
        assert_eq!(
            pk("code,user_key\nab,k1\ncd,k2\n").as_deref(),
            Some("user_key")
        );
        // Integers beat strings when no name hints at a key.
        assert_eq!(pk("name,n\nx,1\ny,2\n").as_deref(), Some("n"));
        assert_eq!(pk("name,score\nx,1.5\ny,2.5\n").as_deref(), Some("name"));
        // Duplicates or nulls disqualify a column.
        assert_eq!(pk("id,v\n1,a\n1,b\n").as_deref(), Some("v"));
        assert_eq!(pk("id\n1\n\n").as_deref(), None);
        assert_eq!(pk("paid\n1\n2\n").as_deref(), Some("paid"));
        assert_eq!(pk("id\n").as_deref(), None);
    }

    #[test]
    fn name_word_splitting() {
        assert_eq!(name_words("OrderID"), ["order", "id"]);
        assert_eq!(name_words("userKey"), ["user", "key"]);
        assert_eq!(name_words("ship-date 2"), ["ship", "date", "2"]);
        assert_eq!(name_words("paid"), ["paid"]);
    }

    #[test]
    fn spans_multiple_batches() {
        use std::fmt::Write;
        let mut csv = String::from("n,s\n");
        for i in 0..(BATCH_SIZE * 2 + 7) {
            writeln!(csv, "{},{}", i + 2, "x".repeat(i % 13 + 1)).unwrap();
        }
        let schema = infer(&csv);
        assert_eq!(schema.row_count, (BATCH_SIZE * 2 + 7) as u64);
        assert_eq!(schema.types(), [SqlType::Integer, SqlType::Varchar(13)]);
    }
}
