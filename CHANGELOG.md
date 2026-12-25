# Changelog

All notable changes to this project are documented here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and the project uses
[Semantic Versioning](https://semver.org/).

## [Unreleased]

## [0.4.0] - 2026-12-25

### Added
- **Formatted numbers:** values with thousands separators, currency symbols, percent signs or
  parentheses for negatives, such as `1,234`, `$1,234.50`, `(1,234.50)`, `1.234,50 €` and `45%`,
  are now numbers instead of text: `INTEGER` or `BIGINT` for whole numbers without a symbol,
  `DECIMAL(p,s)` otherwise, with percentages stored as written. When every number could have
  either decimal mark (`1,234`), a decimal point is assumed and a note says so; `--decimal-comma`
  (`InferenceOptions::decimal_mark`, `decimal_mark=","` in Python) assumes a decimal comma.
  `Column::decimal_mark` says which mark a column uses, and the SQLAlchemy loader strips the
  symbols and separators before inserting.
- **Name hints:** numeric columns whose names suggest codes, such as `zip`, `postal_code`,
  `phone_number` or `iban`, are kept as text, with a note saying why. `--no-name-hints`
  (`InferenceOptions::name_hints`, `name_hints=False`) turns this off.
- A note explains when a column of numbers is text because it mixes currencies, or currencies
  and percentages.

### Changed
- `--quiet` also hides the notes about reading only the first `--max-rows` rows and about the
  primary key `--pk-column auto` picked. Warnings still print.

## [0.3.0] - 2026-12-25

### Changed
- **`NULL`, `null`, `Null`, `N/A`, `n/a`, `#N/A`, `NaN` and `nan` are now null by default**, as
  empty fields are. `--no-default-nulls` (`InferenceOptions::default_null_values`,
  `default_null_values=False` in Python) turns this off. `NA` and `None` stay values, since `NA`
  is also a country code; add them with `--null`.
- `yes`/`no` and `y`/`n` (case-insensitive) are now booleans.
- The SQLAlchemy loader reads nulls, dates, times and booleans exactly as inference did.

### Added
- Dates written as month, day and year (`12/31/2024`) or day, month and year (`31.12.2024`),
  with `/`, `-` or `.` separators, are now `DATE`. When both orders fit every value, dates are read
  month-first; `--date-order dmy` (`InferenceOptions::date_order`, `date_order="dmy"`) reads them
  day-first. `Column::date_format` says how a date column is written.
- `TIME` columns for times of day (`9:30`, `17:45:10.25`): `TIME` in every dialect except MySQL
  (`TIME(6)`) and SQLite (`TEXT`), `time` in SQLModel and the SQLAlchemy loader.
- Notes explaining unexpected types: when at most three values keep a column from getting a
  type, a note names them and their rows, for example `"invalid-date" (row 3) is not a date; the
  other 3 values are`. The CLI prints notes to stderr (`--quiet` hides them); the library has
  `Column::note` and `ColumnInferrer::explain`, Python `Column.note`.
- The Python package now includes the command-line tool, so `uvx csv-sql-inference data.csv`,
  `uv tool install csv-sql-inference` and `pipx install csv-sql-inference` work without Rust.
  `python -m csv_sql_inference` runs it too.
- The command-line tool is now the library's `cli` module, behind a `cli` feature that is on by
  default; library users can drop `anyhow` and `clap` with `default-features = false`.
- `DEFAULT_NULL_VALUES`, `InferenceOptions::is_null` and `ColumnInferrer::observe_in_row` in the
  library; `DEFAULT_NULL_VALUES` in Python.

### Fixed
- SQLModel output for a column named like a type it imports, such as `date`, no longer breaks the
  class: the field is renamed (`date_`) and mapped to the column, as `metadata` already was.

## [0.2.0] - 2026-12-24

First release on crates.io and PyPI.

### Added
- Python package `csv-sql-inference` on PyPI, built from the same Rust engine with PyO3:
  `infer_schema()` accepts a path, `bytes` or a binary file object, and `Schema.to_sql()` /
  `Schema.to_sqlmodel()` generate code. Ships type stubs; wheels for Linux (glibc and musl),
  macOS and Windows, Python 3.10+. `Column.kind`, `length`, `precision` and `scale` give the
  inferred type in structured form.
- `sqlalchemy` extra for the Python package: `csv_sql_inference.sqlalchemy.load_csv()` infers
  the schema, creates the table and inserts every row in one transaction, converting values to
  `int`, `Decimal`, `date`, `datetime`, `uuid.UUID` and parsed JSON. Timestamps keep
  microseconds on every database; offset-aware timestamps keep their instant (stored as UTC on
  MySQL and SQLite). A failed load leaves no new table behind, MySQL included. Also
  `to_table()` and `sqlalchemy_type()`. Tested on SQLite, PostgreSQL, MySQL and SQL Server.
- UUID columns (`SqlType::Uuid`): `UUID` in PostgreSQL, `UNIQUEIDENTIFIER` in SQL Server,
  `CHAR(36)` in MySQL, `uuid.UUID` in SQLModel.
- JSON columns (`SqlType::Json`) for values that are JSON objects or arrays: `JSONB` in
  PostgreSQL, `JSON` in MySQL, and `dict | list` with `sa_type=JSON` in SQLModel.
- `--pk-column auto` picks a primary key: a column that is unique and never empty, preferring
  names like `id`. Python output without a primary key suggests one in its TODO comment.
- `--pk-column` and `--pk-create` now work for SQL output too, adding `PRIMARY KEY` or an
  identity column for each dialect.
- `--max-rows N` infers from only the first N rows, for huge files, and notes on stderr when
  rows were left unread (`InferenceOptions::max_rows`, `Schema::sampled`).
- `InferenceOptions::track_uniqueness`, `Column::unique`, `Schema::suggested_primary_key` and
  `generate_sql_with` in the library.
- SQL dialects: `generic`, `postgres`, `mysql`, `sqlite`, `sqlserver` (`--dialect`). The
  generated `CREATE TABLE` is tested on real PostgreSQL, MySQL, SQL Server and SQLite servers.
- Nullability inference: columns without nulls are emitted as `NOT NULL` / non-optional fields.
- CLI options `--format`, `--table-name`, `--delimiter`, `--null`, `--trim`, `--output`, and
  reading from stdin with `-`. `.tsv` files default to tab-delimited.
- DATETIME accepts the ISO-8601 `T` separator and fractional seconds.
- Time-zone-aware timestamps (`Z`, `±HH`, `±HHMM`, `±HH:MM` offsets) are inferred as
  `SqlType::DatetimeTz`: `TIMESTAMPTZ` in PostgreSQL, `DATETIMEOFFSET` in SQL Server, and
  `AwareDatetime` in SQLModel output.
- Exact `DECIMAL(p,s)` inference for numbers in plain decimal notation, with the smallest
  precision and scale that hold every value (`NUMERIC(p,s)` in PostgreSQL, `Decimal` with
  `max_digits`/`decimal_places` in SQLModel). Scientific notation and values over 38 digits stay
  `FLOAT`. `--float` (`InferenceOptions::prefer_float`) restores `FLOAT` for all of them.
- `--mode smart` (`Mode::Smart`) widens inferred types so future rows still fit: longer
  `VARCHAR`s, wider `DECIMAL`s, `BIGINT` near the 32-bit limit, `INTEGER` for `1`/`0`-only
  columns, and nullable columns. `--mode strict` remains the default.
- `Column::null_count` reports the number of nulls in each column.
- `SqlType` is `#[non_exhaustive]`, so new types can be added without a breaking change.
- Public `Schema`, `Column`, `InferenceOptions`, `ColumnInferrer` and `Error` types.
  `InferenceOptions` is built with `InferenceOptions::new().with_*(...)` methods. The public
  structs and enums are `#[non_exhaustive]`, so later releases can add fields and variants
  without breaking changes.
- CI: fmt, Clippy, tests on Linux, macOS and Windows, property-based and snapshot tests,
  fuzzing, tests against real databases, coverage minimums, MSRV and minimal-versions builds,
  docs, `cargo deny` and workflow security linting, with every action pinned to a commit.
  Dependabot keeps dependencies and actions current.
- MIT license.
- Release workflow: tagging `vX.Y.Z` builds Linux, macOS and Windows binaries with signed
  build provenance, creates a GitHub Release, and publishes to crates.io and PyPI via trusted
  publishing.

### Changed
- The package and binary are renamed to `csv-sql-inference` (kebab-case). The library is
  still imported as `csv_sql_inference`.
- Input is streamed in bounded, parallel batches instead of being loaded into memory.
- String lengths are measured in characters instead of bytes.
- Values with leading zeros (such as ZIP codes) are inferred as text, not numbers.
- `NaN`, `inf` and overflowing numbers are no longer inferred as `FLOAT`.
- Header names are trimmed; blank and duplicate names are made unique.
- Generated SQL ends with a trailing newline, and identifiers have embedded quotes escaped.
- SQLModel output: valid Python identifiers mapped to the original column names, explicit
  `__tablename__`, only the imports needed, and `pydantic.NaiveDatetime` for timestamps.
- `--pk-column` naming a missing or nullable column is now an error, as is a `--pk-create` name
  that collides with an existing column (previously that column was silently dropped).
- `infer_schema` returns `Result<Schema, Error>`; `generate_sql` takes a `Schema` and a `Dialect`;
  `generate_sqlmodel_python` is renamed to `generate_sqlmodel` and returns a `Result`.

### Removed
- The `chrono` dependency (flagged unmaintained by RustSec, RUSTSEC-2026-0543), replaced by a
  small strict ISO-8601 parser. Dates must now be zero-padded (`2024-01-05`).

### Fixed
- Panic when converting table names that start with a non-ASCII character.
- Generated SQLModel class and field names follow Python's identifier rules exactly; some
  Unicode names used to produce code that Python rejected.
- Errors exit with a non-zero status and a message, without a debug dump.

## [0.1.0]

- Initial release.

[Unreleased]: https://github.com/claytomode/csv-sql-inference/compare/v0.4.0...HEAD
[0.4.0]: https://github.com/claytomode/csv-sql-inference/compare/v0.3.0...v0.4.0
[0.3.0]: https://github.com/claytomode/csv-sql-inference/compare/v0.2.0...v0.3.0
[0.2.0]: https://github.com/claytomode/csv-sql-inference/releases/tag/v0.2.0
