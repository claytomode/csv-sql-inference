"""The generated ``CREATE TABLE`` runs on each real database and holds the CSV it came from.

Runs against SQLite always, and against PostgreSQL, MySQL and SQL Server when they are listed
in ``CSI_TEST_DATABASE_URLS`` (see ``conftest.py``).
"""

from __future__ import annotations

from pathlib import Path
from typing import Any, Literal

import pytest

pytest.importorskip("sqlalchemy")

import sqlalchemy as sa
from csv_sql_inference import infer_schema
from csv_sql_inference.sqlalchemy import _read_rows, load_csv

ROOT = Path(__file__).resolve().parents[2]
FIXTURES = [ROOT / "sample_data.csv", ROOT / "tests" / "fixtures" / "every_type.csv"]

DIALECTS = {"postgresql": "postgres", "mysql": "mysql", "mssql": "sqlserver", "sqlite": "sqlite"}


@pytest.mark.parametrize("fixture", FIXTURES, ids=lambda p: p.stem)
@pytest.mark.parametrize("mode", ["strict", "smart"])
@pytest.mark.parametrize("key", ["none", "existing", "created"])
def test_generated_ddl_holds_the_data(
    engine: sa.Engine,
    fixture: Path,
    mode: Literal["strict", "smart"],
    key: str,
) -> None:
    schema = infer_schema(fixture, mode=mode)
    table = f"ddl_{fixture.stem}"
    first = schema.columns[0].name
    options: dict[str, Any] = {
        "none": {},
        "existing": {"primary_key": first},
        "created": {"create_primary_key": "row_id"},
    }[key]
    sql = schema.to_sql(table, DIALECTS[engine.dialect.name], **options)

    with engine.begin() as conn:
        conn.exec_driver_sql(sql)
    # Every row of the CSV must fit the generated types: lengths, precisions, time zones, ...
    inferred = load_csv(engine, fixture, table, if_exists="append", mode=mode)

    # ... and come back unchanged, including fractional seconds and the instant in time.
    with engine.connect() as conn:
        stored = conn.execute(sa.select(inferred).order_by(inferred.c[first])).mappings().all()
    expected = sorted(
        _read_rows(fixture, schema, "utf-8-sig", ",", '"', False, frozenset()),
        key=lambda row: row[first],
    )
    assert [dict(row) for row in stored] == expected

    reflected = sa.Table(table, sa.MetaData(), autoload_with=engine)
    with engine.connect() as conn:
        count = conn.execute(sa.select(sa.func.count()).select_from(reflected)).scalar_one()
    assert count == schema.row_count

    expected_columns = [c.name for c in schema.columns]
    if key == "created":
        expected_columns.insert(0, "row_id")
    assert [c.name for c in reflected.columns] == expected_columns

    for column in schema.columns:
        is_key = key == "existing" and column.name == first
        assert reflected.columns[column.name].nullable == (column.nullable and not is_key), (
            column.name
        )
    primary_key = [c.name for c in reflected.primary_key]
    assert primary_key == {"none": [], "existing": [first], "created": ["row_id"]}[key]
