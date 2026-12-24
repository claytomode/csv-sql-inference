"""Create database tables from CSV files with SQLAlchemy.

Requires the ``sqlalchemy`` extra::

    pip install "csv-sql-inference[sqlalchemy]"

Example:
    >>> from sqlalchemy import create_engine, func, select
    >>> from csv_sql_inference.sqlalchemy import load_csv
    >>> engine = create_engine("sqlite://")
    >>> table = load_csv(engine, "products.csv", "products", primary_key="id")  # doctest: +SKIP
    >>> with engine.connect() as conn:  # doctest: +SKIP
    ...     conn.scalar(select(func.count()).select_from(table))
    4
"""

from __future__ import annotations

import csv
import json
import os
import re
import uuid
from collections.abc import Callable, Iterator, Sequence
from datetime import date, datetime, timedelta, timezone
from decimal import Decimal
from typing import Any, Literal

try:
    import sqlalchemy as sa
except ImportError as _err:  # pragma: no cover - exercised only without the extra
    raise ImportError(
        "csv_sql_inference.sqlalchemy needs SQLAlchemy 2.0 or newer: "
        'pip install "csv-sql-inference[sqlalchemy]"'
    ) from _err

from ._core import Column, CsvSqlInferenceError, PrimaryKeyError, Schema, infer_schema

__all__ = ["load_csv", "sqlalchemy_type", "to_table"]

_DATETIME = re.compile(
    r"(\d{4})-(\d{2})-(\d{2})[ T](\d{2}):(\d{2}):(\d{2})(?:\.(\d{1,9}))?"
    r"(?:([Zz])|([+-])(\d{2})(?::?(\d{2}))?)?"
)
_TRUE = frozenset({"true", "t", "1"})


def sqlalchemy_type(column: Column) -> sa.types.TypeEngine[Any]:
    """Returns the SQLAlchemy type for an inferred column."""
    match column.kind:
        case "integer":
            return sa.Integer()
        case "bigint":
            return sa.BigInteger()
        case "float":
            return sa.Double()
        case "decimal":
            return sa.Numeric(column.precision, column.scale, asdecimal=True)
        case "char":
            return sa.CHAR(column.length)
        case "varchar":
            return sa.String(column.length)
        case "date":
            return sa.Date()
        case "boolean":
            return sa.Boolean()
        case "datetime":
            return sa.DateTime()
        case "datetime_tz":
            return sa.DateTime(timezone=True)
        case "uuid":
            return sa.Uuid()
        case "json":
            return sa.JSON()
    raise CsvSqlInferenceError(f"unsupported column kind {column.kind!r}")  # pragma: no cover


def to_table(
    schema: Schema,
    table_name: str,
    metadata: sa.MetaData,
    *,
    primary_key: str | None = None,
    create_primary_key: str | None = None,
) -> sa.Table:
    """Builds a SQLAlchemy ``Table`` for an inferred schema, without creating it.

    ``primary_key`` makes an existing column the primary key; ``create_primary_key`` adds an
    auto-incrementing integer key with that name. They raise ``PrimaryKeyError`` for the same
    reasons as ``Schema.to_sql``.
    """
    _check_primary_key(schema, primary_key, create_primary_key)
    columns: list[sa.Column[Any]] = []
    if create_primary_key is not None:
        columns.append(
            sa.Column(
                create_primary_key,
                # SQLite only auto-increments a column declared exactly INTEGER.
                sa.BigInteger().with_variant(sa.Integer(), "sqlite"),
                primary_key=True,
                autoincrement=True,
            )
        )
    for column in schema:
        is_key = column.name == primary_key
        columns.append(
            sa.Column(
                column.name,
                sqlalchemy_type(column),
                primary_key=is_key,
                autoincrement=False,
                nullable=column.nullable and not is_key,
            )
        )
    return sa.Table(table_name, metadata, *columns)


def load_csv(
    engine: sa.Engine,
    source: str | os.PathLike[str],
    table_name: str,
    *,
    if_exists: Literal["fail", "append", "replace"] = "fail",
    primary_key: str | None = None,
    create_primary_key: str | None = None,
    batch_size: int = 10_000,
    encoding: str = "utf-8-sig",
    delimiter: str = ",",
    quote: str = '"',
    trim: bool = False,
    mode: str = "strict",
    prefer_float: bool = False,
    null_values: Sequence[str] | None = None,
) -> sa.Table:
    """Infers a schema from a CSV file, creates the table and inserts every row.

    Everything runs in one transaction, so on databases with transactional DDL, such as
    PostgreSQL, a failed load leaves no table behind. ``if_exists`` says what to do when the
    table is already there: ``"fail"`` raises ``ValueError``, ``"append"`` inserts into the
    existing table, and ``"replace"`` drops and recreates it. The inference options match
    ``infer_schema``; ``mode="smart"`` leaves room for rows added later.

    Returns the table as inferred from the CSV. When appending, rows are inserted by column
    name into the existing table, which must have every column the CSV has.
    """
    if if_exists not in ("fail", "append", "replace"):
        raise ValueError(f"if_exists must be 'fail', 'append' or 'replace', not {if_exists!r}")
    if batch_size < 1:
        raise ValueError("batch_size must be at least 1")
    nulls = frozenset(null_values or ())
    schema = infer_schema(
        source,
        delimiter=delimiter,
        quote=quote,
        trim=trim,
        mode=mode,
        prefer_float=prefer_float,
        null_values=list(nulls),
    )
    table = to_table(
        schema,
        table_name,
        sa.MetaData(),
        primary_key=primary_key,
        create_primary_key=create_primary_key,
    )

    with engine.begin() as conn:
        if sa.inspect(conn).has_table(table_name):
            if if_exists == "fail":
                raise ValueError(f"table {table_name!r} already exists")
            if if_exists == "replace":
                sa.Table(table_name, sa.MetaData(), autoload_with=conn).drop(conn)
                table.create(conn)
            else:
                existing = sa.Table(table_name, sa.MetaData(), autoload_with=conn)
                missing = [c.name for c in table.c if c.name not in existing.c]
                if missing:
                    raise ValueError(
                        f"cannot append to {table_name!r}: it has no column(s) {missing}"
                    )
        else:
            table.create(conn)

        rows = _read_rows(source, schema, encoding, delimiter, quote, trim, nulls)
        while batch := [row for _, row in zip(range(batch_size), rows, strict=False)]:
            conn.execute(table.insert(), batch)
    return table


def _check_primary_key(schema: Schema, existing: str | None, create: str | None) -> None:
    if existing is not None and create is not None:
        raise ValueError("pass either primary_key or create_primary_key, not both")
    if existing is not None:
        if existing not in schema:
            raise PrimaryKeyError(f"primary key column {existing!r} not found in the CSV header")
        if schema[existing].null_count > 0:
            raise PrimaryKeyError(f"primary key column {existing!r} contains null values")
    if create is not None and create in schema:
        raise PrimaryKeyError(
            f"cannot create primary key {create!r}: a column with that name already exists"
        )


def _read_rows(
    source: str | os.PathLike[str],
    schema: Schema,
    encoding: str,
    delimiter: str,
    quote: str,
    trim: bool,
    nulls: frozenset[str],
) -> Iterator[dict[str, Any]]:
    columns = schema.columns
    names = [c.name for c in columns]
    converters = [_converter(c) for c in columns]
    with open(source, encoding=encoding, newline="") as f:
        reader = csv.reader(f, delimiter=delimiter, quotechar=quote)
        next(reader, None)  # header; the schema already has the normalized names
        for record in reader:
            if not record:
                continue  # blank line; the Rust reader skips these too
            if trim:
                record = [value.strip() for value in record]
            if len(record) != len(columns):
                raise CsvSqlInferenceError(
                    f"line {reader.line_num}: expected {len(columns)} fields, found {len(record)}"
                )
            row: dict[str, Any] = {}
            for name, convert, value, column in zip(
                names, converters, record, columns, strict=True
            ):
                if value == "" or value in nulls:
                    row[name] = None
                    continue
                try:
                    row[name] = convert(value)
                except ValueError as err:
                    raise CsvSqlInferenceError(
                        f"line {reader.line_num}, column {name!r}: cannot convert {value!r} "
                        f"to {column.sql_type}"
                    ) from err
            yield row


def _converter(column: Column) -> Callable[[str], Any]:
    match column.kind:
        case "integer" | "bigint":
            return int
        case "float":
            return float
        case "decimal":
            return _decimal
        case "date":
            return date.fromisoformat
        case "boolean":
            return _boolean
        case "datetime" | "datetime_tz":
            return _datetime
        case "uuid":
            return uuid.UUID
        case "json":
            return json.loads
    return str


def _decimal(value: str) -> Decimal:
    result = Decimal(value)
    if not result.is_finite():
        raise ValueError("not a finite number")
    return result


def _boolean(value: str) -> bool:
    lowered = value.lower()
    if lowered in _TRUE:
        return True
    if lowered in ("false", "f", "0"):
        return False
    raise ValueError("not a boolean")


def _datetime(value: str) -> datetime:
    """Parses the timestamps the inference engine accepts.

    Unlike ``datetime.fromisoformat`` on Python 3.10, this takes 1 to 9 fractional digits (kept
    to microsecond precision) and the offsets ``Z``, ``±HH``, ``±HHMM`` and ``±HH:MM``.
    """
    match = _DATETIME.fullmatch(value)
    if match is None:
        raise ValueError("not a timestamp")
    year, month, day, hour, minute, second, fraction, utc, sign, off_h, off_m = match.groups()
    micros = int((fraction or "0")[:6].ljust(6, "0"))
    tz: timezone | None = None
    if utc:
        tz = timezone.utc
    elif sign:
        offset = timedelta(hours=int(off_h), minutes=int(off_m or 0))
        tz = timezone(-offset if sign == "-" else offset)
    return datetime(
        int(year), int(month), int(day), int(hour), int(minute), int(second), micros, tzinfo=tz
    )
