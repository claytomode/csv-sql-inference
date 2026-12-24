# Changelog

All notable changes to this project are documented here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/) and the project uses
[Semantic Versioning](https://semver.org/).

## [Unreleased]

### Added
- `sqlalchemy` extra for the Python package: `csv_sql_inference.sqlalchemy.load_csv()` infers
  the schema, creates the table and inserts every row in one transaction, converting values to
  `int`, `Decimal`, `date`, `datetime`, `uuid.UUID` and parsed JSON. Also `to_table()` and
  `sqlalchemy_type()`. Tested on SQLite and PostgreSQL.
- `Column.kind`, `length`, `precision` and `scale` in the Python package.

### Fixed
- MySQL DDL uses `DATETIME(6)` for timestamps; plain `DATETIME` rounded away fractional
  seconds.
- `load_csv` keeps microseconds on MySQL and SQL Server (it used `DATETIME`, which rounds to
  seconds and milliseconds), including through the `pymssql` driver, which rounds `datetime`
  parameters to milliseconds.
- `load_csv` on MySQL and SQLite stored offset-aware timestamps as their wall-clock time with
  the offset dropped, a different instant. They are now stored in UTC and read back as
  UTC-aware `datetime` values.
- A failed `load_csv` on MySQL left the new, empty table behind, because MySQL commits
  `CREATE TABLE` immediately. It is now dropped again.
- Generated SQLModel class and field names now follow Python's identifier rules exactly
  (Unicode `XID_Start`/`XID_Continue`). Names starting with a combining mark, or containing a
  letter whose case change is newer than Python's Unicode tables, used to produce code that
  Python rejected.
- Merging partial results is now exactly equivalent to a single pass when a column contains
  scientific notation (internal state only; inferred types were already correct).

### Changed
- Small files are faster: row buffers are allocated as rows arrive instead of 16,384 up front.

### Testing
- Property-based tests, snapshot tests of all generated output, and two fuzz targets that run
  in CI.
- The generated DDL for each dialect and the SQLAlchemy extra are tested against real
  PostgreSQL, MySQL and SQL Server servers in CI, loading every fixture row and reading it back.
- Coverage minimums: 90% of Rust lines and of Python branches. Python warnings fail the tests.

## [0.2.0] - 2026-12-24

First release on crates.io and PyPI.

### Added
- Python package `csv-sql-inference` on PyPI, built from the same Rust engine with PyO3:
  `infer_schema()` accepts a path, `bytes` or a binary file object, and `Schema.to_sql()` /
  `Schema.to_sqlmodel()` generate code. Ships type stubs; wheels for Linux (glibc and musl),
  macOS and Windows, Python 3.10+.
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
- SQL dialects: `generic`, `postgres`, `mysql`, `sqlite`, `sqlserver` (`--dialect`).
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
- CI (fmt, Clippy, cross-platform tests, MSRV, docs, `cargo audit`) and Dependabot.
- MIT license.
- Release workflow: tagging `vX.Y.Z` builds Linux, macOS and Windows binaries, creates a
  GitHub Release and publishes to crates.io via trusted publishing.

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
- Errors exit with a non-zero status and a message, without a debug dump.

## [0.1.0]

- Initial release.

[Unreleased]: https://github.com/claytomode/csv-sql-inference/compare/v0.2.0...HEAD
[0.2.0]: https://github.com/claytomode/csv-sql-inference/releases/tag/v0.2.0
