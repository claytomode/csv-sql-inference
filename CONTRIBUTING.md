# Contributing

Thanks for helping! Bug reports, CSV files that get the wrong type, documentation fixes and code
are all welcome, and you don't need to know both Rust and Python to contribute.

- **Found a bug or a wrong type?** [Open an issue](https://github.com/claytomode/csv-sql-inference/issues/new/choose)
  with a few rows of CSV that show it. Remove anything private first.
- **Small fix?** Go straight to a pull request.
- **New type, option, dialect or changed default?** Please open an issue first, so we can agree on
  the behaviour before you spend time on it.
- **Security problem?** Follow [SECURITY.md](SECURITY.md) instead of opening an issue.

Be kind and assume good intent; maintainers may remove comments or block people who aren't.
Contributions are released under the project's [MIT license](LICENSE).

## Making a change

1. Fork the repository and create a branch from `main`.
2. Make the change, with a test that fails without it.
3. Run the [checks](#checks) for the parts you touched.
4. If users will notice the change, add a line under `## [Unreleased]` in
   [CHANGELOG.md](CHANGELOG.md), and update the README if it describes that behaviour.
5. Open a pull request saying what changed and why. Keep it to one topic.

`main` is protected: changes land through pull requests, once the **CI passed** check is green and
review conversations are resolved. If you can't run everything locally (the database tests, for
example), say so in the pull request and let CI do it.

## Using AI tools

AI assistants are fine to use here; parts of this project were written with them. The same
standard applies however the code was written:

- **You are the author.** Read and understand every line you submit, and be ready to explain it in
  review in your own words.
- **Say so.** If AI wrote a substantial part of the change, mention it in the pull request.
  Autocomplete, spelling and grammar help don't need a mention.
- **Run it.** Run the checks yourself, and make sure new tests fail without your change. Don't
  accept snapshot updates or loosen a test just to make it pass.
- **Verify reports.** Reproduce a bug or vulnerability with a real input before reporting it.
- **Keep a person in the loop.** Pull requests and issues opened by unattended agents may be closed
  without review.

[AGENTS.md](AGENTS.md) has instructions for coding agents working in this repository.

## Setup

### Rust

Install [Rust](https://rustup.rs/) (stable), then:

```bash
git clone https://github.com/claytomode/csv-sql-inference
cd csv-sql-inference
cargo test
```

That is all you need for the engine, the generators and the command-line tool.

### Python

The bindings are built with [maturin](https://www.maturin.rs/), so they need Rust too. With
[uv](https://docs.astral.sh/uv/):

```bash
uv venv
source .venv/bin/activate      # Windows PowerShell: .venv\Scripts\Activate.ps1
uv pip install --group dev     # maturin, pytest, mypy, ruff, sqlalchemy, sqlmodel, drivers
maturin develop                # build the extension; repeat after changing Rust code
pytest
```

Without uv, use `python -m venv .venv` and `pip install --group dev` (pip 25.1 or newer).

## Where things are

| Path | What it does |
| --- | --- |
| `src/inference.rs` | Decides the type of one column (`ColumnInferrer`, `SqlType`) |
| `src/number.rs`, `src/temporal.rs` | Recognize formatted numbers, and dates and times |
| `src/schema.rs` | Reads the CSV in parallel batches; options, headers, name hints, uniqueness |
| `src/sql.rs` | `CREATE TABLE` output and the type names of each dialect |
| `src/python.rs` | SQLModel output (this is not the Python bindings) |
| `src/cli.rs` | The command-line tool |
| `python/src/lib.rs` | Python bindings (PyO3) |
| `python/csv_sql_inference/` | The Python package: type stubs and the SQLAlchemy loader |
| `tests/`, `python/tests/` | Rust and Python tests |
| `fuzz/`, `benches/`, `benchmarks/` | Fuzz targets, throughput benchmark, comparison with other tools |

Some changes have to be made in several places:

- **A new SQL type:** `src/inference.rs`, `src/sql.rs`, `src/python.rs`, `python/src/lib.rs`,
  `python/csv_sql_inference/sqlalchemy.py`, a column in `tests/fixtures/every_type.csv`, and the
  type tables in the README.
- **A new inference option:** `InferenceOptions` in `src/schema.rs`, `src/cli.rs`,
  `python/src/lib.rs`, `python/csv_sql_inference/_core.pyi`, `load_csv` in `sqlalchemy.py`, and the
  README.
- **A new accepted format:** the loader in `sqlalchemy.py` must be able to parse every value that
  inference accepts.

## Checks

For Rust changes:

```bash
cargo fmt --all
cargo clippy --all-targets --all-features -- -D warnings
cargo test
```

For Python changes, or Rust changes that affect the bindings:

```bash
cargo clippy -p csv-sql-inference-python --all-targets -- -D warnings
maturin develop
ruff check python
ruff format python
mypy python/csv_sql_inference python/tests
python -m mypy.stubtest csv_sql_inference --allowlist python/stubtest-allowlist.txt
pytest                         # SQLite only; add --cov for a coverage report
```

### Kinds of tests

Put a test next to similar ones: unit tests at the bottom of each file in `src/`, command-line
behaviour in `tests/cli.rs`, and Python behaviour in `python/tests/`. Beyond those:

- **Property tests** (`tests/properties.rs`, [proptest](https://docs.rs/proptest)) generate random
  columns and check invariants: the inferred type can store every value it came from, the result
  does not depend on row order or on how rows are split between threads, and odd headers always
  become valid Python identifiers. Set `PROPTEST_CASES=20000` to search harder.
- **Snapshot tests** (`tests/snapshots.rs`, [insta](https://insta.rs)) pin the generated SQL for
  every dialect and mode, and the generated SQLModel classes, in `tests/snapshots/`. When you
  change output on purpose, accept it with `cargo insta review` (`cargo install cargo-insta`) or by
  running the tests with `INSTA_UPDATE=always`. Read the diff before committing it.
- **Fuzzing** (`fuzz/`, [cargo-fuzz](https://rust-fuzz.github.io/book/cargo-fuzz.html)) feeds
  arbitrary bytes through parsing, inference and every generator. It needs nightly Rust, and is
  easiest on Linux or macOS:
  ```bash
  cargo install cargo-fuzz
  cargo +nightly fuzz run infer_csv      # or column_merge
  ```

### Testing against real databases

The Python tests use SQLite unless `CSI_TEST_DATABASE_URLS` lists other servers, separated by
spaces. You only need this when working on DDL or the loader, and CI always runs it. With Docker:

```bash
docker run -d --name csi-pg -e POSTGRES_PASSWORD=postgres -p 5432:5432 postgres:17
docker run -d --name csi-mysql -e MYSQL_ROOT_PASSWORD=mysql -e MYSQL_DATABASE=test -p 3306:3306 mysql:8.4
docker run -d --name csi-mssql -e ACCEPT_EULA=Y -e MSSQL_SA_PASSWORD=Csi-test-Passw0rd -p 1433:1433 mcr.microsoft.com/mssql/server:2022-latest
export CSI_TEST_DATABASE_URLS="postgresql+psycopg://postgres:postgres@localhost/postgres mysql+pymysql://root:mysql@127.0.0.1/test mssql+pymssql://sa:Csi-test-Passw0rd@127.0.0.1/master"
pytest
```

The tests drop every table in these databases, so never point them at one you care about.

## Continuous integration

These run on every pull request and push to `main`, and weekly so that new advisories and toolchain
changes surface even without commits:

| Job | What it checks |
| --- | --- |
| Format, Clippy, Docs | `rustfmt`, pedantic Clippy on both crates, and rustdoc, all with warnings as errors |
| Test | Unit, CLI, property, snapshot and doc tests on Linux and Windows (plus macOS on `main`) |
| Python | Ruff, mypy `--strict`, stub verification, pytest and doctests on Python 3.10 to 3.14 (plus Windows), against the built wheel |
| Databases | The generated DDL and the SQLAlchemy extra against real PostgreSQL, MySQL and SQL Server servers (plus SQLite), loading every fixture row and reading it back |
| Coverage | Line coverage of the Rust crate and branch coverage of the Python package, both at least 90%, summarized on the run page |
| Fuzz | Each fuzz target for a minute (15 minutes weekly); crashing inputs are uploaded |
| MSRV, Minimal dependency versions | Builds on Rust 1.85, including with every direct dependency at the lowest version `Cargo.toml` allows |
| Dependencies | `cargo deny`: RustSec advisories, yanked crates, licenses and package sources ([`deny.toml`](deny.toml)) |
| Workflow lint | `actionlint`, and `zizmor` for workflow security |
| CI passed | Succeeds only when every job above did; required to merge |

If you edit a workflow, pin actions to a full commit SHA, keep tokens read-only unless a job needs
more, and set a timeout. Pull requests that touch packaging also run the release workflow as a
build-only dry run.

Maintainers: see [RELEASING.md](RELEASING.md) for publishing a new version.
