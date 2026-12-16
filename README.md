# csv-sql-inference

[![CI](https://github.com/claytomode/csv-sql-inference/actions/workflows/ci.yml/badge.svg)](https://github.com/claytomode/csv-sql-inference/actions/workflows/ci.yml)

A fast command-line tool and Rust library that infers the strictest SQL type for every column of a
CSV file and generates a `CREATE TABLE` statement for your database, or a Python
[SQLModel](https://sqlmodel.tiangolo.com/) class.

- **Streaming:** input is read in bounded batches, so memory stays flat however large the file is.
  Each batch is processed in parallel on all cores.
- **Strict types:** each column gets the narrowest type that fits every value, and nullability is
  inferred too.
- **Several dialects:** generic SQL, PostgreSQL, MySQL/MariaDB, SQLite and SQL Server.
- **Safe output:** identifiers are always quoted and escaped. Python field names are always valid
  identifiers and map back to the original column names.

## Installation

**Prebuilt binaries** for Linux (x86_64, ARM64; statically linked), macOS (Intel, Apple Silicon)
and Windows are attached to each [GitHub Release](https://github.com/claytomode/csv-sql-inference/releases),
along with SHA-256 checksums.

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
  -t, --table-name <NAME>        Table name (default: file name without extension)
      --delimiter <CHAR>         Field delimiter; `\t` for tab (default: tab for .tsv, else `,`)
      --null <VALUE>             Extra value to treat as NULL; repeatable (empty is always NULL)
      --trim                     Trim whitespace around fields before inference
      --pk-column <COLUMN>       Python only: use an existing column as the primary key
      --pk-create <NAME>         Python only: add an auto-generated integer primary key
  -o, --output <PATH>            Write to a file instead of stdout
```

The tool exits with a non-zero status and prints the reason to stderr when something is wrong:
the file is missing, the CSV is malformed (the message gives the line), the primary key is
invalid, and so on.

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
  "price" FLOAT NOT NULL,
  "entry_date" VARCHAR(12) NOT NULL,
  "last_updated" DATETIME NOT NULL
);
```

- `quantity` has an empty value, so it is nullable. `20000000000` does not fit in 32 bits, so the
  column is `BIGINT`.
- `entry_date` contains `invalid-date`, so it falls back to `VARCHAR`.

With a dialect:

```bash
csv-sql-inference products.csv --dialect postgres --table-name inventory
```

```sql
CREATE TABLE "inventory" (
  "id" INTEGER NOT NULL,
  ...
  "price" DOUBLE PRECISION NOT NULL,
  ...
  "last_updated" TIMESTAMP NOT NULL
);
```

As a SQLModel class:

```bash
csv-sql-inference products.csv --format python --pk-column id
```

```python
from pydantic import NaiveDatetime
from sqlmodel import Field, SQLModel


class Products(SQLModel, table=True):
    __tablename__ = "products"

    id: int = Field(primary_key=True)
    product_name: str = Field(max_length=6)
    quantity: int | None = Field(default=None)
    price: float
    entry_date: str = Field(max_length=12)
    last_updated: NaiveDatetime
```

## Type inference rules

Every non-null value in a column must match a type for the column to get it. Types are tried from
strictest to most general:

| Type          | Matches                                                                   |
| ------------- | ------------------------------------------------------------------------- |
| `BOOLEAN`     | `true`, `false`, `t`, `f`, `1`, `0` (case-insensitive)                    |
| `INTEGER`     | integers that fit in 32 bits                                              |
| `BIGINT`      | integers that fit in 64 bits                                              |
| `FLOAT`       | finite decimal or scientific-notation numbers (`NaN` and `inf` excluded)  |
| `DATETIME`    | `YYYY-MM-DD HH:MM:SS[.fff]`, with a space or `T` separator                |
| `DATE`        | `YYYY-MM-DD`                                                              |
| `CHAR(n)`     | strings that all have exactly `n` characters                              |
| `VARCHAR(n)`  | anything else; `n` is the longest value                                   |

Notes:

- **Nulls:** empty fields, plus any `--null` values, are NULL. They don't affect the type but make
  the column nullable. Columns without nulls are `NOT NULL`.
- **Leading zeros:** values such as `007` or ZIP code `02134` are kept as text, because a numeric
  type would drop the zeros.
- **Lengths** count characters, not bytes, so `café` is 4.
- **Empty columns** (no non-null values) become `VARCHAR(1)`.
- **Headers** are trimmed. Blank headers become `column_<n>`, and duplicate names get a numeric
  suffix such as `id_2`.

### Dialect type mapping

| Inferred     | generic      | postgres           | mysql                   | sqlite    | sqlserver                    |
| ------------ | ------------ | ------------------ | ----------------------- | --------- | ---------------------------- |
| `INTEGER`    | `INTEGER`    | `INTEGER`          | `INT`                   | `INTEGER` | `INT`                        |
| `BIGINT`     | `BIGINT`     | `BIGINT`           | `BIGINT`                | `INTEGER` | `BIGINT`                     |
| `FLOAT`      | `FLOAT`      | `DOUBLE PRECISION` | `DOUBLE`                | `REAL`    | `FLOAT`                      |
| `CHAR(n)`    | `CHAR(n)`    | `CHAR(n)`          | `CHAR(n)`¹              | `TEXT`    | `NCHAR(n)`²                  |
| `VARCHAR(n)` | `VARCHAR(n)` | `VARCHAR(n)`       | `VARCHAR(n)`¹           | `TEXT`    | `NVARCHAR(n)`²               |
| `DATE`       | `DATE`       | `DATE`             | `DATE`                  | `TEXT`    | `DATE`                       |
| `DATETIME`   | `DATETIME`   | `TIMESTAMP`        | `DATETIME`              | `TEXT`    | `DATETIME2`                  |
| `BOOLEAN`    | `BOOLEAN`    | `BOOLEAN`          | `BOOLEAN`               | `INTEGER` | `BIT`                        |

¹ `CHAR` over 255 characters becomes `VARCHAR`. Strings over 16,383 characters become `LONGTEXT`.
² Strings over 4,000 characters become `NVARCHAR(MAX)`.

## Library usage

Add `csv-sql-inference` to your dependencies; in Rust code the crate is imported as
`csv_sql_inference`.

```rust
use csv_sql_inference::{generate_sql, infer_schema_with, Dialect, InferenceOptions};

let options = InferenceOptions {
    null_values: vec!["NULL".into()],
    ..InferenceOptions::default()
};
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
cargo test                                   # unit, CLI and doc tests
cargo clippy --all-targets -- -D warnings    # lints (pedantic)
cargo fmt --check
cargo bench                                  # throughput benchmark
```

### Releasing

1. Update `version` in `Cargo.toml` and move the changelog entries under a dated heading for that
   version (for example `## [0.3.0] - 2027-01-15`). Merge that to `main`.
2. Tag the release commit and push the tag:
   ```bash
   git tag v0.3.0 && git push origin v0.3.0
   ```
3. The release workflow checks that the tag matches `Cargo.toml`, builds binaries for every
   platform, creates a GitHub Release using the changelog section as release notes, and publishes
   to crates.io.

Publishing uses crates.io
[trusted publishing](https://crates.io/docs/trusted-publishing), so no API token is stored in the
repository. One-time setup:

1. Publish the first version by hand with `cargo publish`, since trusted publishing can only be
   enabled for a crate that already exists.
2. On crates.io, open the crate's **Settings → Trusted Publishing** and add this repository with
   workflow `release.yml` and environment `crates-io`.
3. In the GitHub repository settings, create an environment named `crates-io` (optionally
   requiring your approval before each publish).

CI runs formatting, Clippy, tests on Linux/macOS/Windows, an MSRV check, docs and a dependency
security audit on every push and pull request.

## License

[MIT](LICENSE)
