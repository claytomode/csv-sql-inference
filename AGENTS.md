# Instructions for coding agents

Read [CONTRIBUTING.md](CONTRIBUTING.md) first: it has the setup, the code map, the checks to run and
the policy on AI-assisted contributions. The person you work for is responsible for the change.

## Invariants

- The inferred type must be able to store every value it came from. When unsure, fall back to text
  rather than guess.
- Results must not depend on row order, batch boundaries or thread count. New state in
  `ColumnInferrer` has to be handled in `merge`.
- Memory stays bounded however large the input is. Don't collect rows or values.
- Malformed input returns an `Error`; it never panics. `unsafe` code is not allowed.
- Table and column names come from untrusted files. Always quote and escape them in generated SQL
  and Python.
- The SQLAlchemy loader (`python/csv_sql_inference/sqlalchemy.py`) must read values exactly as the
  Rust engine does.
- Code has to build on Rust 1.85 and run on Python 3.10.

## Working here

- `src/python.rs` generates SQLModel code; the Python bindings are in `python/src/lib.rs`.
- Run `maturin develop` after changing Rust code, or the Python tests use the old build.
- Add a test that fails without the change. Don't weaken tests, lints or coverage minimums, and
  don't accept snapshot changes that the task doesn't call for.
- Don't add a dependency without asking.
- Don't bump versions, create tags or publish.
- Report which checks you ran and which you couldn't.
