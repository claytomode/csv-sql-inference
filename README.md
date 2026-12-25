# csv-sql-inference

[![CI](https://github.com/claytomode/csv-sql-inference/actions/workflows/ci.yml/badge.svg)](https://github.com/claytomode/csv-sql-inference/actions/workflows/ci.yml)

Turn a CSV file into a [SQLModel](https://sqlmodel.tiangolo.com/) class or a `CREATE TABLE`
statement for PostgreSQL, MySQL, SQLite or SQL Server, with the strictest SQL type for every
column. Available as a command-line tool, a Python package and a Rust library.

```python
from csv_sql_inference import infer_schema

schema = infer_schema("products.csv")
print(schema.to_sqlmodel("products", primary_key="id"))  # a ready-to-use SQLModel class
print(schema.to_sql("products", "postgres"))             # or CREATE TABLE DDL
```

- **CSV to SQLModel:** generates a typed SQLModel table class, ready for FastAPI, with field
  names that are valid Python and map back to the original column names.
- **Streaming:** input is read in bounded batches, so memory stays flat however large the file is.
  Each batch is processed in parallel on all cores.
- **Strict types:** each column gets the narrowest type that fits every value, and nullability is
  inferred too.
- **Several dialects:** generic SQL, PostgreSQL, MySQL/MariaDB, SQLite and SQL Server.
- **Safe output:** identifiers are always quoted and escaped.

## Installation

**Try it without installing anything** (needs [uv](https://docs.astral.sh/uv/)):

```bash
uvx csv-sql-inference data.csv
```

**Install the command-line tool** with whichever you have; none of them needs Rust:

```bash
uv tool install csv-sql-inference
pipx install csv-sql-inference
```

**Prebuilt binaries** for Linux (x86_64, ARM64; statically linked), macOS (Intel, Apple Silicon)
and Windows are attached to each [GitHub Release](https://github.com/claytomode/csv-sql-inference/releases),
along with SHA-256 checksums.

**Python package** (Python 3.10 or newer; prebuilt wheels for Linux, macOS and Windows):

```bash
pip install csv-sql-inference
```

Or with [uv](https://docs.astral.sh/uv/):

```bash
uv add csv-sql-inference          # in a uv project
uv pip install csv-sql-inference  # into the current virtual environment
```

Add the `sqlalchemy` extra (`csv-sql-inference[sqlalchemy]`) to
[load CSV files straight into a database](#loading-into-a-database-with-sqlalchemy).
See [Python usage](#python-usage). The package also installs the `csv-sql-inference` command
(`python -m csv_sql_inference` works too).

**From crates.io** (requires Rust 1.85 or newer):

```bash
cargo install csv-sql-inference
```

**From source:**

```bash
git clone https://github.com/claytomode/csv-sql-inference
cd csv-sql-inference
cargo build --release   # binary at target/release/csv-sql-inference
```

## Usage

```text
csv-sql-inference [OPTIONS] <FILE>

Arguments:
  <FILE>  Path to the CSV file, or `-` to read from standard input

Options:
  -f, --format <FORMAT>          sql (default) | python
  -d, --dialect <DIALECT>        generic (default) | postgres | mysql | sqlite | sqlserver
  -m, --mode <MODE>              strict (default) | smart; see "Strict and smart modes"
  -t, --table-name <NAME>        Table name (default: file name without extension)
      --delimiter <CHAR>         Field delimiter; `\t` for tab (default: tab for .tsv, else `,`)
      --null <VALUE>             Extra value to treat as NULL; repeatable (empty is always NULL)
      --no-default-nulls         Don't treat NULL, N/A, NaN, ... as NULL; see "Nulls" below
      --date-order <ORDER>       mdy (default) | dmy: how to read dates like 01/02/2024
      --decimal-comma            Read numbers like 1,234 as 1.234 when every number fits both
      --no-name-hints            Don't keep zip, phone, ... columns as text; see "Name hints"
      --trim                     Trim whitespace around fields before inference
      --float                    Infer FLOAT instead of exact DECIMAL(p,s) for fractional numbers
      --max-rows <N>             Read only the first N data rows (faster; later rows may not fit)
      --pk-column <COLUMN>       Use an existing column as the primary key (`auto` picks one)
      --pk-create <NAME>         Add an auto-generated integer primary key
  -o, --output <PATH>            Write to a file instead of stdout
  -q, --quiet                    Don't print notes (unexpected types, sampling, picked key)
```

The tool exits with a non-zero status and prints the reason to stderr when something is wrong:
the file is missing, the CSV is malformed (the message gives the line), the primary key is
invalid, and so on.

When a few values keep a column from getting a type, a note on stderr names them, so you can fix
the data or mark them as null instead of guessing why a column became text:

```text
note: column "entry_date" is VARCHAR(12): "invalid-date" (row 3) is not a date; the other 3 values are
```

### Example

`products.csv`:

```csv
id,product_name,quantity,price,entry_date,last_updated
1,apple,10,0.50,2023-01-01,2024-05-01 10:00:00
2,banana,,1.20,2023-01-02,2024-05-02 11:30:15
3,orange,5,0.75,invalid-date,2024-05-03 09:00:00
4,grape,20000000000,0.05,2023-03-10,2024-05-04 14:20:05
```

```bash
csv-sql-inference products.csv
```

```sql
CREATE TABLE "products" (
  "id" INTEGER NOT NULL,
  "product_name" VARCHAR(6) NOT NULL,
  "quantity" BIGINT,
  "price" DECIMAL(3,2) NOT NULL,
  "entry_date" VARCHAR(12) NOT NULL,
  "last_updated" DATETIME NOT NULL
);
```

- `quantity` has an empty value, so it is nullable. `20000000000` does not fit in 32 bits, so the
  column is `BIGINT`.
- `price` holds exact decimals, so it gets `DECIMAL(3,2)`: three digits, two after the point.
  Pass `--float` to get `FLOAT` instead.
- `entry_date` contains `invalid-date`, so it falls back to `VARCHAR`.

With a dialect:

```bash
csv-sql-inference products.csv --dialect postgres --table-name inventory
```

```sql
CREATE TABLE "inventory" (
  "id" INTEGER NOT NULL,
  ...
  "price" NUMERIC(3,2) NOT NULL,
  ...
  "last_updated" TIMESTAMP NOT NULL
);
```

### Primary keys

`--pk-column id` makes an existing column the primary key, and `--pk-create row_id` adds an
auto-generated one (`GENERATED ALWAYS AS IDENTITY`, `AUTO_INCREMENT`, `AUTOINCREMENT` or
`IDENTITY(1,1)`, depending on the dialect). Both work for SQL and Python output.

`--pk-column auto` picks a column for you: one whose values are all present and distinct,
with an integer, UUID or short text type, preferring names like `id`, `OrderID` or
`user_key`. It prints which column it chose to stderr, or a warning if none qualifies.
Uniqueness is checked for up to about a million rows and values up to 64 bytes.

As a SQLModel class:

```bash
csv-sql-inference products.csv --format python --pk-column id
```

```python
from decimal import Decimal

from pydantic import NaiveDatetime
from sqlmodel import Field, SQLModel


class Products(SQLModel, table=True):
    __tablename__ = "products"

    id: int = Field(primary_key=True)
    product_name: str = Field(max_length=6)
    quantity: int | None = Field(default=None)
    price: Decimal = Field(max_digits=3, decimal_places=2)
    entry_date: str = Field(max_length=12)
    last_updated: NaiveDatetime
```

## Compared with other tools

Several tools can turn a CSV file into a table. csv-sql-inference is built for when you want the
schema itself, exact and portable, as DDL or a SQLModel class, before loading anything.

| | csv-sql-inference | pandas `to_sql` | csvkit `csvsql` | DuckDB `read_csv` | sqlite-utils |
| --- | --- | --- | --- | --- | --- |
| Output | DDL for 5 dialects, SQLModel class | Table via SQLAlchemy | DDL via SQLAlchemy | DuckDB table | SQLite table |
| Money like `19.99` | `NUMERIC(9,2)` | `REAL` | `DECIMAL` (no precision) | `DOUBLE` | `REAL` |
| ZIP codes like `02134` | `CHAR(5)` | `INTEGER` (drops zeros) | `DECIMAL` (drops zeros) | `VARCHAR` | `INTEGER` (drops zeros) |
| Integer size | `INTEGER` or `BIGINT`, as needed | `INTEGER` | `DECIMAL` | `BIGINT` | `INTEGER` |
| `2024-01-15T10:30:00+02:00` | `TIMESTAMPTZ` | text | `TIMESTAMP` (offset lost) | `TIMESTAMPTZ` | text |
| UUIDs | `UUID` | text | text | `VARCHAR` | text |
| `NOT NULL` inferred | yes | no | yes | no | no |
| Types decided from | every row, streamed | every row, all in memory | every row, all in memory | a sample of rows | every row |

Behaviour observed with pandas 3.1, csvkit 2.2, DuckDB 2.0 and sqlite-utils 4.4, each with default
options and PostgreSQL types where the tool supports them (pandas without a database connection and
sqlite-utils produce SQLite types).

### Speed and memory

![Bar charts of time and peak memory to infer a schema from a 2-million-row CSV. Reading every row: csv-sql-inference 0.31 s and 13 MiB, qsv 0.49 s, Polars 0.77 s, pandas 0.86 s, DuckDB 2.19 s, sqlite-utils 33 s, csvkit 405 s and 3.3 GiB. Sampling: csv-sql-inference 0.01 s on 20,480 rows, Polars 0.08 s on 100 rows, DuckDB 0.11 s, pandas 0.16 s, qsv sniff 0.17 s.](https://raw.githubusercontent.com/claytomode/csv-sql-inference/main/benchmarks/benchmark.svg)

Reading every row, csv-sql-inference infers the schema of a 2-million-row, 241 MB CSV in 0.31 s
with 13 MiB of memory: faster than qsv, Polars, pandas and DuckDB, and with less memory than any of
them, because it streams the file instead of loading it. DuckDB and Polars sample by default
(20,480 and 100 rows); they are compared both ways, and `--max-rows` samples here too.

The file is synthetic orders data with 11 columns: integers, a column of integers that is half
blank, decimals with 2 and 4 places, `true`/`false`, dates, timestamps with blanks, ZIP codes with
leading zeros, UUIDs with and without dashes, and free text with blanks and quoted commas. To
reproduce the numbers on your machine:

```bash
cargo build --release
python benchmarks/generate.py 2000000 orders.csv
pip install duckdb polars pandas sqlite-utils csvkit   # and qsv on PATH
rm benchmarks/results.csv                              # run.py appends to it
python benchmarks/run.py orders.csv --runs 10 --slow-runs 1
python benchmarks/chart.py                             # redraws benchmarks/benchmark.svg
```

`--slow-runs 1` times sqlite-utils and csvkit once each, since they take about 30 s and 7 minutes a
run; the chart above used 10 runs of sqlite-utils.

## Type inference rules

Every non-null value in a column must match a type for the column to get it. Types are tried from
strictest to most general:

| Type          | Matches                                                                   |
| ------------- | ------------------------------------------------------------------------- |
| `BOOLEAN`     | `true`, `false`, `t`, `f`, `yes`, `no`, `y`, `n`, `1`, `0` (case-insensitive) |
| `INTEGER`     | integers that fit in 32 bits                                              |
| `BIGINT`      | integers that fit in 64 bits                                              |
| `DECIMAL(p,s)` | numbers in plain decimal notation, up to 38 significant digits; `p` and `s` are the smallest that hold every value exactly |
| `FLOAT`       | finite numbers in scientific notation, or with over 38 digits (`NaN` and `inf` excluded) |
| formatted numbers | `1,234`, `$1,234.50`, `(1,234.50)`, `1.234,50 €`, `45%`: `INTEGER` or `BIGINT` for whole numbers without a symbol, otherwise `DECIMAL(p,s)`; see "Formatted numbers" below |
| `DATETIME`    | `YYYY-MM-DD HH:MM:SS[.fff]`, with a space or `T` separator                |
| `TIMESTAMP WITH TIME ZONE` | a `DATETIME` followed by `Z`, `±HH`, `±HHMM` or `±HH:MM`     |
| `DATE`        | `YYYY-MM-DD`; or month, day and 4-digit year (`12/31/2024`); or day, month and year (`31.12.2024`), separated by `/`, `-` or `.` |
| `TIME`        | `H:MM` or `HH:MM`, optionally with `:SS[.fff]`                            |
| `UUID`        | `8-4-4-4-12` hexadecimal UUIDs (case-insensitive)                          |
| `JSON`        | valid JSON objects or arrays                                               |
| `CHAR(n)`     | strings that all have exactly `n` characters                              |
| `VARCHAR(n)`  | anything else; `n` is the longest value                                   |

Notes:

- **Nulls:** empty fields, `NULL`, `null`, `Null`, `N/A`, `n/a`, `#N/A`, `NaN` and `nan`, plus any
  `--null` values, are NULL. They don't affect the type but make the column nullable. Columns
  without nulls are `NOT NULL`. `NA` and `None` are left out because they are also real values (`NA`
  is Namibia's country code); add them with `--null NA`. `--no-default-nulls` makes only empty
  fields and `--null` values NULL.
- **Date order:** every date in a column must use the same order. When both orders fit every
  value (`01/02/2024`, `03/04/2024`), dates are read month-first; `--date-order dmy` reads them
  day-first, and a note says which order was used.
- **Formatted numbers:** digits may be grouped in threes by `,` (or `.` with a decimal comma),
  `'` or a no-break space, with an optional currency symbol (`$`, `€`, `£`, `¥`, `₹`) before or
  after, or `%` after. Negative numbers have a `-` or parentheses. A column may mix plain and
  formatted numbers, but not two currencies, or currencies and percentages; a note says so when
  that makes a column text. Percentages are stored as written: `45%` is 45. When every number
  could have either decimal mark (`1,234`, `5,678`), it is read with a decimal point and a note
  says so; `--decimal-comma` reads it with a decimal comma. Numbers that fit only one mark, such
  as `1.234,50`, are read that way regardless. Loaders must remove the symbols and separators;
  the SQLAlchemy loader does, and `Column::decimal_mark` says which mark a column uses.
- **Name hints:** columns whose names suggest codes rather than quantities are kept as text even
  when every value is a number: names containing `zip`, `postcode`, `postal`, `phone`, `fax`,
  `ssn`, `isbn`, `ean`, `upc`, `barcode` or `iban` (as a word, so `shipping_zip` and `PhoneNumber`
  count but `zipped` does not), and names that are just `tel`, `mobile` or `cell`, optionally
  followed by `number` or `no`. A note says why. `--no-name-hints` turns this off.
- **Notes:** when at most three values keep a column from getting a type, and at least twice as
  many values have it, a note names those values and their rows (counting data rows from 1).
- **Leading zeros:** values such as `007` or ZIP code `02134` are kept as text, because a numeric
  type would drop the zeros.
- **Lengths** count characters, not bytes, so `café` is 4.
- **Empty columns** (no non-null values) become `VARCHAR(1)`.
- **Headers** are trimmed. Blank headers become `column_<n>`, and duplicate names get a numeric
  suffix such as `id_2`.

### Strict and smart modes

`--mode strict` (the default) gives the tightest type that fits the sample exactly. That's ideal
when the file is the whole dataset. When more rows will arrive later, a type that fits the sample
exactly is often too tight for the next row. `--mode smart` leaves headroom:

| Strict result                              | Smart result                                                    |
| ------------------------------------------ | --------------------------------------------------------------- |
| `CHAR(n)` / `VARCHAR(n)`                   | `VARCHAR(m)`: at least 1.5 × `n`, rounded up to a power of two, minimum 16 |
| empty column (`VARCHAR(0)`)                | `VARCHAR(256)`                                                   |
| `DECIMAL(p,s)`                             | `DECIMAL(max(18, p + 4), s)`, capped at 38 digits               |
| `INTEGER` with values above 214,748,364    | `BIGINT` (within 10× of the 32-bit limit)                       |
| `BOOLEAN` from only `1`/`0`                | `INTEGER` (the next row might be `2`); columns with `true`/`false` words stay `BOOLEAN` |
| `NOT NULL`                                 | nullable (a `--pk-column` primary key stays required)           |

Other types are unchanged. For example, `products.csv` above with `--mode smart --dialect postgres`:

```sql
CREATE TABLE "products" (
  "id" INTEGER,
  "product_name" VARCHAR(16),
  "quantity" BIGINT,
  "price" NUMERIC(18,2),
  "entry_date" VARCHAR(32),
  "last_updated" TIMESTAMP
);
```

### Dialect type mapping

| Inferred     | generic      | postgres           | mysql                   | sqlite    | sqlserver                    |
| ------------ | ------------ | ------------------ | ----------------------- | --------- | ---------------------------- |
| `INTEGER`    | `INTEGER`    | `INTEGER`          | `INT`                   | `INTEGER` | `INT`                        |
| `BIGINT`     | `BIGINT`     | `BIGINT`           | `BIGINT`                | `INTEGER` | `BIGINT`                     |
| `DECIMAL(p,s)` | `DECIMAL(p,s)` | `NUMERIC(p,s)`   | `DECIMAL(p,s)`          | `NUMERIC` | `DECIMAL(p,s)`               |
| `FLOAT`      | `FLOAT`      | `DOUBLE PRECISION` | `DOUBLE`                | `REAL`    | `FLOAT`                      |
| `CHAR(n)`    | `CHAR(n)`    | `CHAR(n)`          | `CHAR(n)`¹              | `TEXT`    | `NCHAR(n)`²                  |
| `VARCHAR(n)` | `VARCHAR(n)` | `VARCHAR(n)`       | `VARCHAR(n)`¹           | `TEXT`    | `NVARCHAR(n)`²               |
| `DATE`       | `DATE`       | `DATE`             | `DATE`                  | `TEXT`    | `DATE`                       |
| `UUID`       | `UUID`       | `UUID`             | `CHAR(36)`              | `TEXT`    | `UNIQUEIDENTIFIER`           |
| `JSON`       | `JSON`       | `JSONB`            | `JSON`                  | `TEXT`    | `NVARCHAR(MAX)`              |
| `TIME`       | `TIME`       | `TIME`             | `TIME(6)`               | `TEXT`    | `TIME`                       |
| `DATETIME`   | `DATETIME`   | `TIMESTAMP`        | `DATETIME(6)`           | `TEXT`    | `DATETIME2`                  |
| `TIMESTAMP WITH TIME ZONE` | `TIMESTAMP WITH TIME ZONE` | `TIMESTAMPTZ` | `DATETIME(6)`³ | `TEXT` | `DATETIMEOFFSET` |
| `BOOLEAN`    | `BOOLEAN`    | `BOOLEAN`          | `BOOLEAN`               | `INTEGER` | `BIT`                        |

¹ `CHAR` over 255 characters becomes `VARCHAR`. Strings over 16,383 characters become `LONGTEXT`.
² Strings over 4,000 characters become `NVARCHAR(MAX)`.
³ MySQL has no offset-aware type; convert values to UTC when loading them (the `sqlalchemy`
extra does this for you).

The generated `CREATE TABLE` for each dialect is tested in CI against real PostgreSQL, MySQL,
SQL Server and SQLite servers: every fixture row is loaded and read back unchanged, including
fractional seconds and time zones.

Every value must use the same style: a column mixing timestamps with and without an offset falls
back to `VARCHAR`. In SQLModel output, timestamps are typed `NaiveDatetime` or `AwareDatetime` from
Pydantic, as SQLModel requires.

## Python usage

The Python package wraps the same Rust engine, so it is just as fast and gives the same results.
It has no required Python dependencies, and the code generators need nothing else installed:
SQLModel output is plain text until you run it. The optional `sqlalchemy` extra adds loading
CSV files straight into a database.

```python
from csv_sql_inference import infer_schema

schema = infer_schema("products.csv", mode="smart", null_values=["NULL"])
for column in schema:
    print(column.name, column.sql_type, column.nullable)

print(schema["price"].sql_type_for("postgres"))   # NUMERIC(18,2)
print(schema.to_sql("products", "postgres", primary_key="id"))
print(schema.to_sqlmodel("products", create_primary_key="row_id"))
```

- `infer_schema(source, ...)` takes a path (`str` or `pathlib.Path`), `bytes`, or a file opened
  in binary mode. Keyword options mirror the CLI: `delimiter`, `quote`, `trim`, `mode`
  (`"strict"` or `"smart"`), `prefer_float`, `null_values`, `max_rows` and `track_uniqueness`.
  `default_null_values` (default `True`; the values are in `DEFAULT_NULL_VALUES`) and
  `date_order` (`"mdy"` or `"dmy"`) match `--no-default-nulls` and `--date-order`;
  `decimal_mark` (`"."` or `","`) and `name_hints` (default `True`) match `--decimal-comma`
  and `--no-name-hints`.
  Files and `bytes` are read without holding the GIL.
- `Schema` has `columns`, `row_count`, `sampled` and `suggested_primary_key` (needs
  `track_uniqueness=True`), supports `len()`, iteration and `schema["column"]`, and generates
  code with `to_sql(table, dialect, primary_key=..., create_primary_key=...)` and
  `to_sqlmodel(table, ...)`.
- `Column` has `name`, `sql_type` (generic SQL), `nullable`, `null_count`, `unique`,
  `sql_type_for(dialect)`, `note` (why the column got an unexpected type, or `None`),
  `date_format` (`"iso"`, `"mdy"` or `"dmy"` for date columns) and `decimal_mark` (`"."` or
  `","` for columns of formatted numbers such as `$1,234.50`, else `None`).
- Errors raise `CsvSqlInferenceError` (malformed or empty CSV), its subclass `PrimaryKeyError`,
  `OSError` subclasses such as `FileNotFoundError`, or `ValueError` for invalid options.
- Fully typed: the package ships type stubs and a `py.typed` marker.
- `Column` also has `kind` (`"integer"`, `"decimal"`, `"varchar"`, ...), `length`,
  `precision` and `scale`, for building types in other libraries.

### Loading into a database with SQLAlchemy

With the `sqlalchemy` extra, one call infers the schema, creates the table and inserts every
row, in a single transaction:

```bash
pip install "csv-sql-inference[sqlalchemy]"
```

```python
from sqlalchemy import create_engine
from csv_sql_inference.sqlalchemy import load_csv

engine = create_engine("postgresql+psycopg://user:password@localhost/shop")
table = load_csv(engine, "products.csv", "products", primary_key="id", mode="smart")
```

- Values are converted to proper Python objects (`int`, `Decimal`, `date`, `time`,
  time-zone-aware `datetime`, `uuid.UUID`, parsed JSON, ...) with the same rules the inference
  used, including null values, each column's date order, and formatted numbers (`$1,234.50`
  is stored as 1234.50, `(5.00)` as -5.00 and `45%` as 45).
- Timestamps keep microseconds on every database. Offset-aware timestamps keep their instant:
  PostgreSQL and SQL Server store the offset, while MySQL and SQLite store UTC and read it back
  as a UTC-aware `datetime`.
- `if_exists` is `"fail"` (the default), `"append"` or `"replace"`. `primary_key` and
  `create_primary_key` work as in `to_sql`, and the inference options match `infer_schema`.
- Works with any database SQLAlchemy supports. It is tested on SQLite, PostgreSQL, MySQL and
  SQL Server. A failed load leaves no new table behind, including on MySQL, where
  `CREATE TABLE` commits immediately.
- `to_table(schema, name, metadata)` builds the `sqlalchemy.Table` without creating it, and
  `sqlalchemy_type(column)` gives the type for one column.

## Rust library usage

Add `csv-sql-inference` to your dependencies; in Rust code the crate is imported as
`csv_sql_inference`. The default `cli` feature builds the command-line tool; turn it off to skip
its dependencies (`anyhow`, `clap`):

```bash
cargo add csv-sql-inference --no-default-features
```

```rust
use csv_sql_inference::{generate_sql, infer_schema_with, Dialect, InferenceOptions, Mode};

let options = InferenceOptions::new()
    .with_null_value("NULL")
    .with_mode(Mode::Smart);
let file = std::fs::File::open("products.csv")?;
let schema = infer_schema_with(std::io::BufReader::new(file), &options)?;
for column in &schema.columns {
    println!("{}: {} (nullable: {})", column.name, column.sql_type, column.nullable);
}
println!("{}", generate_sql("products", &schema, Dialect::Postgres));
```

`ColumnInferrer` is also public if you want to feed values from another source.

## Development

```bash
cargo test                                   # unit, CLI, property, snapshot and doc tests
cargo clippy --all-targets -- -D warnings    # lints (pedantic)
cargo fmt --check
cargo bench                                  # throughput benchmark
cargo deny check                             # advisories, licenses, sources (cargo install cargo-deny)
```

The test suite has three layers beyond ordinary unit tests:

- **Property tests** (`tests/properties.rs`, [proptest](https://docs.rs/proptest)) generate
  random columns and check invariants: the inferred type can store every value it came from,
  the result does not depend on row order or on how rows are split between threads, and odd
  headers always become valid Python identifiers. `PROPTEST_CASES=20000 cargo test` searches
  harder; the weekly CI run does that.
- **Snapshot tests** (`tests/snapshots.rs`, [insta](https://insta.rs)) pin the generated SQL
  for every dialect and mode, and the generated SQLModel classes, in `tests/snapshots/`. An
  intended output change fails the test until you accept it with `cargo insta review` (or
  `INSTA_UPDATE=always cargo test`), so the diff shows up in review.
- **Fuzzing** (`fuzz/`, [cargo-fuzz](https://rust-fuzz.github.io/book/cargo-fuzz.html), needs
  nightly) feeds arbitrary bytes through parsing, inference and every generator:
  ```bash
  cargo install cargo-fuzz
  cargo +nightly fuzz run infer_csv      # or column_merge
  ```
  CI fuzzes each target for a minute on every change and for 15 minutes weekly.

The Python bindings live in `python/` and build with [maturin](https://www.maturin.rs/):

```bash
python -m venv .venv && source .venv/bin/activate
pip install --group dev        # maturin, pytest, mypy, ruff, sqlalchemy, sqlmodel, drivers
maturin develop                # build the extension into the virtualenv
pytest                         # Python tests (SQLite); warnings fail the run
pytest --cov                   # with a coverage report
```

To also test against real servers, list their URLs (space-separated) in
`CSI_TEST_DATABASE_URLS`. With Docker:

```bash
docker run -d --name csi-pg -e POSTGRES_PASSWORD=postgres -p 5432:5432 postgres:17
docker run -d --name csi-mysql -e MYSQL_ROOT_PASSWORD=mysql -e MYSQL_DATABASE=test -p 3306:3306 mysql:8.4
docker run -d --name csi-mssql -e ACCEPT_EULA=Y -e MSSQL_SA_PASSWORD=Csi-test-Passw0rd -p 1433:1433 mcr.microsoft.com/mssql/server:2022-latest
export CSI_TEST_DATABASE_URLS="postgresql+psycopg://postgres:postgres@localhost/postgres mysql+pymysql://root:mysql@127.0.0.1/test mssql+pymssql://sa:Csi-test-Passw0rd@127.0.0.1/master"
pytest
```

```bash
mypy python/csv_sql_inference python/tests
python -m mypy.stubtest csv_sql_inference --allowlist python/stubtest-allowlist.txt
```

### Releasing

1. Update `version` under `[workspace.package]` in `Cargo.toml` (the Rust crate and the Python
   package share it) and move the changelog entries under a dated heading for that
   version (for example `## [0.3.0] - 2027-01-15`). Merge that to `main`.
2. Tag the release commit and push the tag:
   ```bash
   git tag v0.3.0 && git push origin v0.3.0
   ```
3. The release workflow checks that the tag matches `Cargo.toml`, builds binaries for every
   platform, creates a GitHub Release using the changelog section as release notes, publishes
   to crates.io, and builds and publishes Python wheels and a source distribution to PyPI.

Publishing uses crates.io
[trusted publishing](https://crates.io/docs/trusted-publishing), so no API token is stored in the
repository. One-time setup:

1. Publish the first version by hand with `cargo publish`, since trusted publishing can only be
   enabled for a crate that already exists.
2. On crates.io, open the crate's **Settings → Trusted Publishing** and add this repository with
   workflow `release.yml` and environment `crates-io`.
3. In the GitHub repository settings, create an environment named `crates-io` (optionally
   requiring your approval before each publish).

PyPI also uses [trusted publishing](https://docs.pypi.org/trusted-publishers/). One-time setup:

1. On PyPI, go to **Your projects → Publishing → Add a new pending publisher** and enter project
   name `csv-sql-inference`, owner `claytomode`, repository `csv-sql-inference`, workflow
   `release.yml` and environment `pypi`. A pending publisher lets the first release create the
   project, so no manual upload is needed.
2. In the GitHub repository settings, create an environment named `pypi`.

### Continuous integration

Every push and pull request runs, and a weekly scheduled run repeats so new advisories and
toolchain changes surface even without commits:

| Job | What it checks |
| --- | --- |
| Format, Clippy, Docs | `rustfmt`, pedantic Clippy on both crates, and rustdoc, all with warnings as errors |
| Test | Unit, CLI, property, snapshot and doc tests on Linux and Windows (plus macOS on `main`) |
| Python | Ruff, mypy `--strict`, stub verification, pytest and doctests on Python 3.10 to 3.14 (plus Windows), against the built wheel |
| Databases | The generated DDL and the SQLAlchemy extra against real PostgreSQL, MySQL and SQL Server servers (plus SQLite), loading every fixture row and reading it back |
| Coverage | Line coverage of the Rust crate (`cargo llvm-cov`) and branch coverage of the Python package (`pytest-cov`), with minimums, summarized on the run page |
| Fuzz | Each `cargo-fuzz` target for a minute (15 minutes weekly); crashing inputs are uploaded |
| MSRV, Minimal dependency versions | Builds on Rust 1.85, including with every dependency at the lowest version `Cargo.toml` allows |
| Dependencies | `cargo deny`: RustSec advisories, yanked crates, licenses and package sources ([`deny.toml`](https://github.com/claytomode/csv-sql-inference/blob/main/deny.toml)) |
| Workflow lint | `actionlint`, and `zizmor` for workflow security (unpinned actions, leaked credentials, injection) |
| CI passed | Succeeds only when every job above did: the one check to require in branch protection |

Workflows pin every action to a commit SHA, use read-only tokens unless a job needs more, and
set timeouts. The release workflow also runs as a build-only dry run on pull requests that touch
packaging, and attaches signed build provenance to release archives
(`gh attestation verify <file> --repo claytomode/csv-sql-inference`).

To block merges on CI, add a branch protection rule (or ruleset) for `main` that requires the
**CI passed** status check.

## License

[MIT](https://github.com/claytomode/csv-sql-inference/blob/main/LICENSE)
