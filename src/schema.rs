//! Reading CSV input and inferring a table schema from it.

use std::collections::HashSet;
use std::io::Read;

use csv::{ReaderBuilder, StringRecord, Trim};
use rayon::prelude::*;

use crate::error::{Error, Result};
use crate::inference::{ColumnInferrer, InferredType, Mode, SqlType};

/// Number of records buffered before they are inferred in parallel.
const BATCH_SIZE: usize = 16 * 1024;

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
    /// Values that represent SQL `NULL` in addition to the empty string. Compared exactly.
    pub null_values: Vec<String>,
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
        }
    }
}

impl InferenceOptions {
    /// Default options: comma-delimited, `"` quotes, no trimming, only empty fields are null,
    /// [`Mode::Strict`], and `DECIMAL` for fractional numbers.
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
}

/// The inferred schema of a CSV file.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[non_exhaustive]
pub struct Schema {
    /// Columns in header order.
    pub columns: Vec<Column>,
    /// Number of data rows read (excluding the header).
    pub row_count: u64,
}

impl Schema {
    /// Returns the column with the given name, if any.
    pub fn column(&self, name: &str) -> Option<&Column> {
        self.columns.iter().find(|c| c.name == name)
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

    let null_values: HashSet<&str> = options.null_values.iter().map(String::as_str).collect();
    let is_null = |v: &str| v.is_empty() || null_values.contains(v);

    let width = headers.len();
    let mut inferrers = vec![ColumnInferrer::new(); width];
    let mut batch: Vec<StringRecord> = vec![StringRecord::new(); BATCH_SIZE];
    let mut row_count = 0u64;

    loop {
        let mut filled = 0;
        while filled < BATCH_SIZE && rdr.read_record(&mut batch[filled])? {
            filled += 1;
        }
        if filled == 0 {
            break;
        }
        row_count += filled as u64;

        let partial = batch[..filled]
            .par_iter()
            .fold(
                || vec![ColumnInferrer::new(); width],
                |mut acc, record| {
                    for (inferrer, value) in acc.iter_mut().zip(record.iter()) {
                        if is_null(value) {
                            inferrer.observe_null();
                        } else {
                            inferrer.observe(value);
                        }
                    }
                    acc
                },
            )
            .reduce(
                || vec![ColumnInferrer::new(); width],
                |a, b| merge_all(a, &b),
            );
        inferrers = merge_all(inferrers, &partial);

        if filled < BATCH_SIZE {
            break;
        }
    }

    let names = normalize_names(&headers);
    let columns = names
        .into_iter()
        .zip(&inferrers)
        .map(|(name, inferrer)| {
            let InferredType {
                mut sql_type,
                nullable,
            } = inferrer.finish_with(options.mode);
            if options.prefer_float && matches!(sql_type, SqlType::Decimal { .. }) {
                sql_type = SqlType::Float;
            }
            Column {
                name,
                sql_type,
                nullable,
                null_count: inferrer.null_count(),
            }
        })
        .collect();

    Ok(Schema { columns, row_count })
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
        infer_schema(csv.as_bytes()).unwrap()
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
            null_values: vec!["NULL".into(), "N/A".into()],
            ..InferenceOptions::default()
        };
        let schema = infer_schema_with(&b"a;b\n 1 ;NULL\nN/A; x \n"[..], &options).unwrap();
        assert_eq!(schema.types(), [SqlType::Boolean, SqlType::Char(1)]);
        assert!(schema.columns.iter().all(|c| c.nullable));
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
