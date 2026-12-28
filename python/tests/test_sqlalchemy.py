from __future__ import annotations

import uuid
from datetime import date, datetime, time, timedelta, timezone
from decimal import Decimal
from pathlib import Path

import pytest

pytest.importorskip("sqlalchemy")

import sqlalchemy as sa
from csv_sql_inference import (
    CsvSqlInferenceError,
    PrimaryKeyError,
    infer_schema,
)
from csv_sql_inference.sqlalchemy import (
    _boolean,
    _date_parser,
    _datetime,
    _decimal,
    _read_rows,
    _time,
    _unformatter,
    load_csv,
    sqlalchemy_type,
    to_table,
)

ALL_TYPES = (
    "id,big,ratio,price,code,name,day,flag,stamp,stamp_tz,key,payload,maybe\n"
    "1,9000000000,1.5e3,9.99,AB,apple,2024-02-29,true,2024-01-02 03:04:05.5,"
    '2024-01-02T03:04:05Z,123e4567-e89b-12d3-a456-426614174000,"{""a"": [1, 2]}",\n'
    "2,-1,2.25,10.50,CD,kiwi,2023-12-31,F,2024-01-02T03:04:05.123456789,"
    "2024-01-02 03:04:05-05:30,00000000-0000-0000-0000-000000000000,[1],x\n"
)


@pytest.fixture
def csv_file(tmp_path: Path) -> Path:
    path = tmp_path / "data.csv"
    path.write_text(ALL_TYPES, encoding="utf-8")
    return path


def test_every_kind_maps_and_converts(csv_file: Path, engine: sa.Engine) -> None:
    schema = infer_schema(csv_file)
    assert [c.kind for c in schema] == [
        "integer",
        "bigint",
        "float",
        "decimal",
        "char",
        "varchar",
        "date",
        "boolean",
        "datetime",
        "datetime_tz",
        "uuid",
        "json",
        "char",
    ]

    table = load_csv(engine, csv_file, "data", primary_key="id")
    with engine.connect() as conn:
        rows = conn.execute(sa.select(table).order_by(table.c.id)).mappings().all()
    first, second = rows
    assert first["big"] == 9_000_000_000
    assert first["ratio"] == 1500.0
    assert first["price"] == Decimal("9.99")
    assert first["code"] == "AB"
    assert first["day"] == date(2024, 2, 29)
    assert first["flag"] is True
    assert second["flag"] is False
    assert first["stamp"] == datetime(2024, 1, 2, 3, 4, 5, 500_000)
    assert second["stamp"] == datetime(2024, 1, 2, 3, 4, 5, 123_456)
    assert first["key"] == uuid.UUID("123e4567-e89b-12d3-a456-426614174000")
    assert first["payload"] == {"a": [1, 2]}
    assert second["payload"] == [1]
    assert first["maybe"] is None
    assert second["maybe"] == "x"
    # The same instant everywhere; MySQL and SQLite store it as UTC.
    assert first["stamp_tz"] == datetime(2024, 1, 2, 3, 4, 5, tzinfo=timezone.utc)
    assert second["stamp_tz"] == datetime(
        2024, 1, 2, 3, 4, 5, tzinfo=timezone(-timedelta(hours=5, minutes=30))
    )
    assert second["stamp_tz"].tzinfo is not None


def test_types(csv_file: Path) -> None:
    schema = infer_schema(csv_file)
    types = {c.name: sqlalchemy_type(c) for c in schema}
    assert isinstance(types["big"], sa.BigInteger)
    price_type = types["price"]
    assert isinstance(price_type, sa.Numeric)
    assert (price_type.precision, price_type.scale) == (4, 2)
    name_type = types["name"]
    assert isinstance(name_type, sa.String)
    assert name_type.length == 5
    stamp_type = types["stamp_tz"]
    assert isinstance(stamp_type, sa.types.TypeDecorator)
    assert isinstance(stamp_type.impl, sa.DateTime)
    assert stamp_type.impl.timezone
    naive_type = types["stamp"]
    assert isinstance(naive_type, sa.types.TypeDecorator)
    assert isinstance(naive_type.impl, sa.DateTime)
    assert not naive_type.impl.timezone
    assert isinstance(types["key"], sa.Uuid)
    assert isinstance(types["payload"], sa.JSON)


def test_to_table_ddl_for_postgres(csv_file: Path) -> None:
    from sqlalchemy.dialects import postgresql
    from sqlalchemy.schema import CreateTable

    table = to_table(infer_schema(csv_file), "data", sa.MetaData(), primary_key="id")
    ddl = str(CreateTable(table).compile(dialect=postgresql.dialect()))  # type: ignore[no-untyped-call]
    assert "price NUMERIC(4, 2) NOT NULL" in ddl
    assert "stamp_tz TIMESTAMP WITH TIME ZONE NOT NULL" in ddl
    assert "maybe CHAR(1)" in ddl
    assert "maybe CHAR(1) NOT NULL" not in ddl
    assert "PRIMARY KEY (id)" in ddl


def test_created_primary_key(csv_file: Path, engine: sa.Engine) -> None:
    table = load_csv(engine, csv_file, "data", create_primary_key="row_id")
    with engine.connect() as conn:
        ids = conn.scalars(sa.select(table.c.row_id).order_by(table.c.row_id)).all()
    assert ids == [1, 2]


def test_primary_key_errors(csv_file: Path) -> None:
    schema = infer_schema(csv_file)
    with pytest.raises(PrimaryKeyError):
        to_table(schema, "t", sa.MetaData(), primary_key="nope")
    with pytest.raises(PrimaryKeyError):
        to_table(schema, "t", sa.MetaData(), primary_key="maybe")
    with pytest.raises(PrimaryKeyError):
        to_table(schema, "t", sa.MetaData(), create_primary_key="id")
    with pytest.raises(ValueError, match="not both"):
        to_table(schema, "t", sa.MetaData(), primary_key="id", create_primary_key="x")


def test_if_exists(csv_file: Path, engine: sa.Engine) -> None:
    load_csv(engine, csv_file, "data")
    with pytest.raises(ValueError, match="already exists"):
        load_csv(engine, csv_file, "data")

    table = load_csv(engine, csv_file, "data", if_exists="append")
    with engine.connect() as conn:
        assert conn.scalar(sa.select(sa.func.count()).select_from(table)) == 4

    table = load_csv(engine, csv_file, "data", if_exists="replace")
    with engine.connect() as conn:
        assert conn.scalar(sa.select(sa.func.count()).select_from(table)) == 2

    with engine.begin() as conn:
        conn.exec_driver_sql("CREATE TABLE other (id INTEGER)")
    with pytest.raises(ValueError, match="no column"):
        load_csv(engine, csv_file, "other", if_exists="append")

    with pytest.raises(ValueError, match="if_exists"):
        load_csv(engine, csv_file, "data", if_exists="upsert")  # type: ignore[arg-type]


def test_failed_load_rolls_back(tmp_path: Path, engine: sa.Engine) -> None:
    path = tmp_path / "dupes.csv"
    path.write_text("id\n1\n1\n", encoding="utf-8")
    with pytest.raises(sa.exc.IntegrityError):
        load_csv(engine, path, "dupes", primary_key="id")
    assert not sa.inspect(engine).has_table("dupes")


def test_batches_and_options(tmp_path: Path, engine: sa.Engine) -> None:
    path = tmp_path / "data.tsv"
    lines = ["n\tlabel"] + [f"{i}\t NA " if i % 2 else f"{i}\tv{i}" for i in range(25)]
    path.write_text("\n".join(lines) + "\n\n", encoding="utf-8")
    table = load_csv(engine, path, "t", batch_size=7, delimiter="\t", trim=True, null_values=["NA"])
    with engine.connect() as conn:
        labels = conn.scalars(sa.select(table.c.label).order_by(table.c.n)).all()
    assert len(labels) == 25
    assert labels[:3] == ["v0", None, "v2"]
    with pytest.raises(ValueError, match="batch_size"):
        load_csv(engine, path, "t2", batch_size=0)


def test_smart_mode_widens(csv_file: Path, engine: sa.Engine) -> None:
    table = load_csv(engine, csv_file, "data", mode="smart", primary_key="id")
    assert not table.c.id.nullable
    assert table.c.id.primary_key
    name_type = table.c.name.type
    assert isinstance(name_type, sa.String)
    assert name_type.length == 16
    assert all(c.nullable for c in table.c if c.name != "id")


def test_header_names_are_normalized(tmp_path: Path, engine: sa.Engine) -> None:
    path = tmp_path / "data.csv"
    path.write_text("\ufeff a ,,a\n1,2,3\n", encoding="utf-8")
    table = load_csv(engine, path, "t")
    assert [c.name for c in table.c] == [c.name for c in infer_schema(path)]


@pytest.mark.parametrize(
    ("text", "expected"),
    [
        ("2024-01-02 03:04:05", datetime(2024, 1, 2, 3, 4, 5)),
        ("2024-01-02T03:04:05.1", datetime(2024, 1, 2, 3, 4, 5, 100_000)),
        ("2024-01-02 03:04:05z", datetime(2024, 1, 2, 3, 4, 5, tzinfo=timezone.utc)),
        (
            "2024-01-02 03:04:05+02",
            datetime(2024, 1, 2, 3, 4, 5, tzinfo=timezone(timedelta(hours=2))),
        ),
        (
            "2024-01-02 03:04:05-0130",
            datetime(2024, 1, 2, 3, 4, 5, tzinfo=timezone(-timedelta(hours=1, minutes=30))),
        ),
    ],
)
def test_datetime_parser(text: str, expected: datetime) -> None:
    assert _datetime(text) == expected


@pytest.mark.parametrize(
    "text",
    [
        "2024-01-02 03:04:05",
        "2024-01-02T03:04:05.123456789",
        "2024-01-02 03:04:05Z",
        "2024-01-02 03:04:05+02",
        "2024-01-02 03:04:05-0130",
        "2024-01-02 03:04:05+05:45",
    ],
)
def test_datetime_parser_accepts_what_rust_infers(text: str) -> None:
    kind = infer_schema(f"t\n{text}\n".encode())["t"].kind
    assert kind in ("datetime", "datetime_tz")
    assert (_datetime(text).tzinfo is not None) == (kind == "datetime_tz")


def test_loads_times_dates_in_any_order_yes_no_and_null_tokens(
    tmp_path: Path, engine: sa.Engine
) -> None:
    path = tmp_path / "events.csv"
    path.write_text(
        "id,us,eu,at,ok,score\n"
        "1,12/31/2024,31.12.2024,9:30,yes,NULL\n"
        "2,1/5/2024,5.1.2024,17:45:10.25,No,7\n"
        "3,2/29/2024,29.2.2024,23:59,y,N/A\n",
        encoding="utf-8",
    )
    table = load_csv(engine, path, "events", primary_key="id")
    with engine.connect() as conn:
        rows = conn.execute(sa.select(table).order_by(table.c.id)).mappings().all()
    assert [r["us"] for r in rows] == [date(2024, 12, 31), date(2024, 1, 5), date(2024, 2, 29)]
    assert [r["eu"] for r in rows] == [r["us"] for r in rows]
    assert [r["at"] for r in rows] == [time(9, 30), time(17, 45, 10, 250_000), time(23, 59)]
    assert [r["ok"] for r in rows] == [True, False, True]
    assert [r["score"] for r in rows] == [None, 7, None]


def test_loading_follows_inference_options(tmp_path: Path, engine: sa.Engine) -> None:
    path = tmp_path / "opts.csv"
    path.write_text("d,v\n01/02/2024,NULL\n03/04/2024,x\n", encoding="utf-8")
    table = load_csv(engine, path, "opts", date_order="dmy", default_null_values=False)
    with engine.connect() as conn:
        rows = conn.execute(sa.select(table).order_by(table.c.d)).all()
    assert [tuple(row) for row in rows] == [(date(2024, 2, 1), "NULL"), (date(2024, 4, 3), "x")]


def test_loads_formatted_numbers(tmp_path: Path, engine: sa.Engine) -> None:
    path = tmp_path / "money.csv"
    path.write_text(
        "id,usd,eur,share,people,zip\n"
        '1,"$1,234.50","1.234,50 €",45%,"1,234,567",02134\n'
        '2,($9.99),"-9,99\u00a0€",-3.5 %,12,10001\n'
        '3,$-0.50,"12.000,00 €",0%,NULL,94105\n',
        encoding="utf-8",
    )
    table = load_csv(engine, path, "money", primary_key="id")
    with engine.connect() as conn:
        rows = conn.execute(sa.select(table).order_by(table.c.id)).all()
    assert [tuple(row) for row in rows] == [
        (1, Decimal("1234.50"), Decimal("1234.50"), Decimal("45.0"), 1234567, "02134"),
        (2, Decimal("-9.99"), Decimal("-9.99"), Decimal("-3.5"), 12, "10001"),
        (3, Decimal("-0.50"), Decimal("12000.00"), Decimal("0.0"), None, "94105"),
    ]


def test_unformatter_rejects_what_is_not_a_number() -> None:
    unformat = _unformatter(".")
    assert unformat("(1,234.5)") == "-1234.5"
    assert unformat("£ 12") == "12"
    for text in ["abc", "$", "1-2", "12 kg"]:
        with pytest.raises(ValueError, match="not a number"):
            unformat(text)


def test_delimiter_and_quote_reach_both_parsers(tmp_path: Path, engine: sa.Engine) -> None:
    path = tmp_path / "quoted.csv"
    path.write_text("id;label\n1;'x;y'\n2;'it''s'\n", encoding="utf-8")
    table = load_csv(engine, path, "quoted", primary_key="id", delimiter=";", quote="'")
    with engine.connect() as conn:
        labels = conn.scalars(sa.select(table.c.label).order_by(table.c.id)).all()
    assert labels == ["x;y", "it's"]


@pytest.mark.parametrize(
    ("contents", "message"),
    [
        ("n,d\n1,2024-01-01\noops,2024-01-02\n", r"line 3, column 'n': cannot convert 'oops'"),
        ("n,d\n1,2024-13-01\n", r"line 2, column 'd': cannot convert '2024-13-01' to DATE"),
        ("n,d\n1\n", r"line 2: expected 2 fields, found 1"),
    ],
)
def test_rows_that_no_longer_match_the_schema_are_reported(
    tmp_path: Path, contents: str, message: str
) -> None:
    """The file is read twice, so it can change between inference and loading."""
    schema = infer_schema(b"n,d\n5,2024-01-01\n")
    path = tmp_path / "changed.csv"
    path.write_text(contents, encoding="utf-8")
    rows = _read_rows(path, schema, "utf-8", ",", '"', False, frozenset())
    with pytest.raises(CsvSqlInferenceError, match=message):
        list(rows)


def test_parsers_reject_other_values() -> None:
    with pytest.raises(ValueError, match="not a finite number"):
        _decimal("NaN")
    with pytest.raises(ValueError, match="not a boolean"):
        _boolean("maybe")
    with pytest.raises(ValueError, match="not a timestamp"):
        _datetime("2024-01-02")
    parse_date = _date_parser("dmy")
    assert parse_date("31.12.2024") == date(2024, 12, 31)
    for text in ["2024-12-31", "31/12-2024"]:
        with pytest.raises(ValueError, match="not a date"):
            parse_date(text)


def test_time_parser() -> None:
    assert _time("7:05") == time(7, 5)
    assert _time("07:05:09.123456789") == time(7, 5, 9, 123_456)
    with pytest.raises(ValueError, match="not a time"):
        _time("7h05")
