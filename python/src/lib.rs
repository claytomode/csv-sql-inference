//! Python bindings for `csv-sql-inference`, exposed as `csv_sql_inference._core`.
//!
//! The public Python API lives in `python/csv_sql_inference/__init__.py`, which re-exports
//! these items; their type stubs are in `_core.pyi`.

use std::fs::File;
use std::io::{self, BufReader, Read};
use std::path::PathBuf;

use csv_sql_inference::{
    self as core, DEFAULT_NULL_VALUES, DateFormat, DateOrder, DecimalMark, Dialect, Error,
    InferenceOptions, Mode, PkStrategy, SqlType, generate_sql_with, generate_sqlmodel,
    infer_schema_with,
};
use pyo3::create_exception;
use pyo3::exceptions::{PyException, PyKeyError, PyTypeError, PyValueError};
use pyo3::prelude::*;
use pyo3::types::{PyBytes, PyString};

create_exception!(
    csv_sql_inference,
    CsvSqlInferenceError,
    PyException,
    "Base class for errors raised while inferring a schema or generating code."
);
create_exception!(
    csv_sql_inference,
    PrimaryKeyError,
    CsvSqlInferenceError,
    "The requested primary key cannot be used: the column is missing, has empty values, or \
     clashes with an existing column."
);

fn to_py_err(err: Error) -> PyErr {
    match err {
        // Keeps Python's OSError subclasses, such as FileNotFoundError.
        Error::Io(err) => err.into(),
        err @ (Error::PrimaryKeyNotFound(_)
        | Error::PrimaryKeyNullable(_)
        | Error::PrimaryKeyCollision(_)) => PrimaryKeyError::new_err(err.to_string()),
        err => CsvSqlInferenceError::new_err(err.to_string()),
    }
}

/// One column of an inferred schema.
#[pyclass(module = "csv_sql_inference", frozen, eq)]
#[derive(Clone, PartialEq)]
struct Column {
    inner: core::Column,
}

#[pymethods]
impl Column {
    /// The column name, as written in the CSV header.
    #[getter]
    fn name(&self) -> &str {
        &self.inner.name
    }

    /// The inferred type in generic SQL, such as `"INTEGER"` or `"DECIMAL(6,2)"`.
    #[getter]
    fn sql_type(&self) -> String {
        self.inner.sql_type.to_string()
    }

    /// The type's kind: `"integer"`, `"bigint"`, `"float"`, `"decimal"`, `"char"`, `"varchar"`,
    /// `"date"`, `"boolean"`, `"datetime"`, `"datetime_tz"`, `"time"`, `"uuid"` or `"json"`.
    #[getter]
    fn kind(&self) -> &'static str {
        match self.inner.sql_type {
            SqlType::Integer => "integer",
            SqlType::BigInt => "bigint",
            SqlType::Float => "float",
            SqlType::Decimal { .. } => "decimal",
            SqlType::Char(_) => "char",
            SqlType::Varchar(_) => "varchar",
            SqlType::Date => "date",
            SqlType::Boolean => "boolean",
            SqlType::Datetime => "datetime",
            SqlType::DatetimeTz => "datetime_tz",
            SqlType::Time => "time",
            SqlType::Uuid => "uuid",
            SqlType::Json => "json",
            // `SqlType` is non-exhaustive; a new kind needs a name here before release.
            _ => "unknown",
        }
    }

    /// Maximum length in characters for `"char"` and `"varchar"`, otherwise `None`.
    #[getter]
    fn length(&self) -> Option<usize> {
        match self.inner.sql_type {
            SqlType::Char(n) | SqlType::Varchar(n) => Some(n),
            _ => None,
        }
    }

    /// Total significant digits for `"decimal"`, otherwise `None`.
    #[getter]
    fn precision(&self) -> Option<u8> {
        match self.inner.sql_type {
            SqlType::Decimal { precision, .. } => Some(precision),
            _ => None,
        }
    }

    /// Digits after the decimal point for `"decimal"`, otherwise `None`.
    #[getter]
    fn scale(&self) -> Option<u8> {
        match self.inner.sql_type {
            SqlType::Decimal { scale, .. } => Some(scale),
            _ => None,
        }
    }

    /// Whether the column needs to accept `NULL`.
    #[getter]
    fn nullable(&self) -> bool {
        self.inner.nullable
    }

    /// Number of null values read.
    #[getter]
    fn null_count(&self) -> u64 {
        self.inner.null_count
    }

    /// Whether every value is present and distinct, or `None` if that was not checked.
    #[getter]
    fn unique(&self) -> Option<bool> {
        self.inner.unique
    }

    /// For a `"date"` column, how its values are written: `"iso"` (`2024-12-31`), `"mdy"`
    /// (`12/31/2024`) or `"dmy"` (`31/12/2024`); otherwise `None`.
    #[getter]
    fn date_format(&self) -> Option<&'static str> {
        self.inner.date_format.map(|f| match f {
            DateFormat::Iso => "iso",
            DateFormat::MonthFirst => "mdy",
            DateFormat::DayFirst => "dmy",
            // `DateFormat` is non-exhaustive; a new format needs a name here before release.
            _ => "unknown",
        })
    }

    /// For a numeric column whose values have thousands separators, a currency symbol or a
    /// percent sign (`$1,234.50`, `1.234,50 €`, `45%`), their decimal mark: `"."` or `","`;
    /// otherwise `None`.
    #[getter]
    fn decimal_mark(&self) -> Option<&'static str> {
        self.inner.decimal_mark.map(|m| match m {
            DecimalMark::Point => ".",
            DecimalMark::Comma => ",",
            // `DecimalMark` is non-exhaustive; a new mark needs a name here before release.
            _ => "unknown",
        })
    }

    /// Why the column got a type that may be unexpected, such as the few values that kept it
    /// from being a date, or `None`.
    #[getter]
    fn note(&self) -> Option<&str> {
        self.inner.note.as_deref()
    }

    /// The inferred type as spelled in `dialect`.
    fn sql_type_for(&self, dialect: &str) -> PyResult<String> {
        Ok(parse_dialect(dialect)?.type_name(self.inner.sql_type))
    }

    fn __repr__(&self, py: Python<'_>) -> PyResult<String> {
        let c = &self.inner;
        let py_repr =
            |s: &str| -> PyResult<String> { Ok(PyString::new(py, s).repr()?.to_str()?.to_owned()) };
        Ok(format!(
            "Column(name={}, sql_type={}, nullable={})",
            py_repr(&c.name)?,
            py_repr(&c.sql_type.to_string())?,
            if c.nullable { "True" } else { "False" }
        ))
    }
}

/// The inferred schema of a CSV file.
#[pyclass(module = "csv_sql_inference", frozen, eq)]
#[derive(PartialEq)]
struct Schema {
    inner: core::Schema,
}

#[pymethods]
impl Schema {
    /// Columns in header order.
    #[getter]
    fn columns(&self) -> Vec<Column> {
        self.inner
            .columns
            .iter()
            .map(|c| Column { inner: c.clone() })
            .collect()
    }

    /// Number of data rows read, excluding the header.
    #[getter]
    fn row_count(&self) -> u64 {
        self.inner.row_count
    }

    /// Whether reading stopped at `max_rows` with rows left over.
    #[getter]
    fn sampled(&self) -> bool {
        self.inner.sampled
    }

    /// A column that is unique and never empty, the best primary key candidate, if any.
    /// Requires `track_uniqueness=True`.
    #[getter]
    fn suggested_primary_key(&self) -> Option<Column> {
        self.inner
            .suggested_primary_key()
            .map(|c| Column { inner: c.clone() })
    }

    /// Generates a `CREATE TABLE` statement.
    #[pyo3(signature = (table_name, dialect = "generic", *, primary_key = None, create_primary_key = None))]
    fn to_sql(
        &self,
        table_name: &str,
        dialect: &str,
        primary_key: Option<String>,
        create_primary_key: Option<String>,
    ) -> PyResult<String> {
        let dialect = parse_dialect(dialect)?;
        let pk = pk_strategy(primary_key, create_primary_key)?;
        generate_sql_with(table_name, &self.inner, dialect, &pk).map_err(to_py_err)
    }

    /// Generates a SQLModel class.
    #[pyo3(signature = (table_name, *, primary_key = None, create_primary_key = None))]
    fn to_sqlmodel(
        &self,
        table_name: &str,
        primary_key: Option<String>,
        create_primary_key: Option<String>,
    ) -> PyResult<String> {
        let pk = pk_strategy(primary_key, create_primary_key)?;
        generate_sqlmodel(table_name, &self.inner, &pk).map_err(to_py_err)
    }

    fn __len__(&self) -> usize {
        self.inner.columns.len()
    }

    fn __getitem__(&self, name: &str) -> PyResult<Column> {
        self.inner
            .column(name)
            .map(|c| Column { inner: c.clone() })
            .ok_or_else(|| PyKeyError::new_err(name.to_owned()))
    }

    fn __contains__(&self, name: &str) -> bool {
        self.inner.column(name).is_some()
    }

    fn __iter__<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyAny>> {
        self.columns()
            .into_pyobject(py)?
            .try_iter()
            .map(Bound::into_any)
    }

    fn __repr__(&self) -> String {
        format!(
            "Schema(columns={}, row_count={}{})",
            self.inner.columns.len(),
            self.inner.row_count,
            if self.inner.sampled {
                ", sampled=True"
            } else {
                ""
            }
        )
    }
}

fn parse_dialect(name: &str) -> PyResult<Dialect> {
    name.parse()
        .map_err(|err: core::ParseDialectError| PyValueError::new_err(err.to_string()))
}

fn parse_mode(name: &str) -> PyResult<Mode> {
    match name.to_ascii_lowercase().as_str() {
        "strict" => Ok(Mode::Strict),
        "smart" => Ok(Mode::Smart),
        _ => Err(PyValueError::new_err(format!(
            "unknown mode {name:?}; expected \"strict\" or \"smart\""
        ))),
    }
}

fn parse_date_order(name: &str) -> PyResult<DateOrder> {
    match name.to_ascii_lowercase().as_str() {
        "mdy" => Ok(DateOrder::MonthFirst),
        "dmy" => Ok(DateOrder::DayFirst),
        _ => Err(PyValueError::new_err(format!(
            "unknown date order {name:?}; expected \"mdy\" or \"dmy\""
        ))),
    }
}

fn parse_decimal_mark(mark: &str) -> PyResult<DecimalMark> {
    match mark {
        "." => Ok(DecimalMark::Point),
        "," => Ok(DecimalMark::Comma),
        _ => Err(PyValueError::new_err(format!(
            "unknown decimal mark {mark:?}; expected \".\" or \",\""
        ))),
    }
}

fn pk_strategy(primary_key: Option<String>, create: Option<String>) -> PyResult<PkStrategy> {
    match (primary_key, create) {
        (Some(_), Some(_)) => Err(PyValueError::new_err(
            "pass either primary_key or create_primary_key, not both",
        )),
        (Some(column), None) => Ok(PkStrategy::ExistingColumn(column)),
        (None, Some(column)) => Ok(PkStrategy::CreateColumn(column)),
        (None, None) => Ok(PkStrategy::None),
    }
}

fn single_byte(name: &str, value: &str) -> PyResult<u8> {
    match value.as_bytes() {
        [b] if b.is_ascii() => Ok(*b),
        _ => Err(PyValueError::new_err(format!(
            "{name} must be a single ASCII character, got {value:?}"
        ))),
    }
}

/// Reads from a Python binary file object by calling its `read` method.
///
/// The CSV parser wraps read errors in its own error type, so the Python exception raised by
/// `read` is kept here and re-raised as-is once parsing stops.
struct PyFileReader<'py> {
    file: Bound<'py, PyAny>,
    error: Option<PyErr>,
}

impl PyFileReader<'_> {
    fn fail(&mut self, err: PyErr) -> io::Error {
        let message = err.to_string();
        self.error = Some(err);
        io::Error::other(message)
    }
}

impl Read for PyFileReader<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let chunk = match self.file.call_method1("read", (buf.len(),)) {
            Ok(chunk) => chunk,
            Err(err) => return Err(self.fail(err)),
        };
        let Ok(bytes) = chunk.cast_into::<PyBytes>() else {
            return Err(self.fail(PyTypeError::new_err(
                "the file must be opened in binary mode (read() returned str, not bytes)",
            )));
        };
        let data = bytes.as_bytes();
        let n = data.len().min(buf.len());
        buf[..n].copy_from_slice(&data[..n]);
        Ok(n)
    }
}

/// Infers a schema from a CSV file path, `bytes`, or a binary file object.
#[pyfunction]
#[pyo3(signature = (
    source,
    *,
    delimiter = ",",
    quote = "\"",
    trim = false,
    mode = "strict",
    prefer_float = false,
    null_values = None,
    default_null_values = true,
    date_order = "mdy",
    decimal_mark = ".",
    name_hints = true,
    max_rows = None,
    track_uniqueness = false,
))]
// These mirror Python keyword arguments.
#[allow(clippy::too_many_arguments, clippy::fn_params_excessive_bools)]
fn infer_schema(
    py: Python<'_>,
    source: &Bound<'_, PyAny>,
    delimiter: &str,
    quote: &str,
    trim: bool,
    mode: &str,
    prefer_float: bool,
    null_values: Option<Vec<String>>,
    default_null_values: bool,
    date_order: &str,
    decimal_mark: &str,
    name_hints: bool,
    max_rows: Option<u64>,
    track_uniqueness: bool,
) -> PyResult<Schema> {
    let options = InferenceOptions::new()
        .with_delimiter(single_byte("delimiter", delimiter)?)
        .with_quote(single_byte("quote", quote)?)
        .with_trim(trim)
        .with_mode(parse_mode(mode)?)
        .with_prefer_float(prefer_float)
        .with_null_values(null_values.unwrap_or_default())
        .with_default_null_values(default_null_values)
        .with_date_order(parse_date_order(date_order)?)
        .with_decimal_mark(parse_decimal_mark(decimal_mark)?)
        .with_name_hints(name_hints)
        .with_max_rows(max_rows)
        .with_track_uniqueness(track_uniqueness);

    let inner = if let Ok(bytes) = source.cast::<PyBytes>() {
        let data = bytes.as_bytes().to_vec();
        py.detach(|| infer_schema_with(data.as_slice(), &options))
            .map_err(to_py_err)?
    } else if source.is_instance_of::<PyString>() || source.hasattr("__fspath__")? {
        let path: PathBuf = source.extract()?;
        py.detach(|| {
            let file = File::open(&path)?;
            infer_schema_with(BufReader::with_capacity(1 << 16, file), &options)
        })
        .map_err(to_py_err)?
    } else if source.hasattr("read")? {
        let mut reader = PyFileReader {
            file: source.clone(),
            error: None,
        };
        let result = infer_schema_with(BufReader::with_capacity(1 << 16, &mut reader), &options);
        if let Some(err) = reader.error {
            return Err(err);
        }
        result.map_err(to_py_err)?
    } else {
        return Err(PyTypeError::new_err(format!(
            "source must be a path, bytes, or a binary file object, not {}",
            source.get_type().name()?
        )));
    };
    Ok(Schema { inner })
}

/// Runs the command-line tool with `argv` (program name first) and returns its exit status.
///
/// The GIL is released while it runs; it reads and writes the process's standard streams.
#[pyfunction(name = "_cli")]
fn cli(py: Python<'_>, argv: Vec<String>) -> u8 {
    py.detach(|| core::cli::run(argv))
}

/// Python bindings for `csv-sql-inference`.
#[pymodule(name = "_core")]
fn core_module(m: &Bound<'_, PyModule>) -> PyResult<()> {
    m.add_function(wrap_pyfunction!(infer_schema, m)?)?;
    m.add_function(wrap_pyfunction!(cli, m)?)?;
    m.add_class::<Schema>()?;
    m.add_class::<Column>()?;
    m.add(
        "CsvSqlInferenceError",
        m.py().get_type::<CsvSqlInferenceError>(),
    )?;
    m.add("PrimaryKeyError", m.py().get_type::<PrimaryKeyError>())?;
    m.add("DIALECTS", Dialect::ALL.map(Dialect::name).to_vec())?;
    m.add("DEFAULT_NULL_VALUES", DEFAULT_NULL_VALUES.to_vec())?;
    m.add("__version__", env!("CARGO_PKG_VERSION"))?;
    Ok(())
}
