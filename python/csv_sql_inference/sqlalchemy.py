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
from datetime import date, datetime, time, timedelta, timezone
from decimal import Decimal
from typing import Any, Literal

try:
    import sqlalchemy as sa
except ImportError as _err:  # pragma: no cover - exercised only without the extra
    raise ImportError(
        "csv_sql_inference.sqlalchemy needs SQLAlchemy 2.0 or newer: "
        'pip install "csv-sql-inference[sqlalchemy]"'
    ) from _err

from sqlalchemy.dialects import mssql, mysql

from ._core import (
    DEFAULT_NULL_VALUES,
    Column,
    CsvSqlInferenceError,
    PrimaryKeyError,
    Schema,
    infer_schema,
)

__all__ = ["load_csv", "sqlalchemy_type", "to_table"]

_DATETIME = re.compile(
    r"(\d{4})-(\d{2})-(\d{2})[ T](\d{2}):(\d{2}):(\d{2})(?:\.(\d{1,9}))?"
    r"(?:([Zz])|([+-])(\d{2})(?::?(\d{2}))?)?"
)
_TIME = re.compile(r"(\d{1,2}):(\d{2})(?::(\d{2})(?:\.(\d{1,9}))?)?")
_DAY_MONTH_YEAR = re.compile(r"(\d{1,2})([/.-])(\d{1,2})\2(\d{4})")
_GROUP_SEPARATORS = frozenset({",", ".", "'", "\u00a0", "\u202f"})
_NUMBER_DECORATIONS = frozenset({"$", "€", "£", "¥", "₹", "%", "+", " ", "\u00a0", "\u202f"})
_TRUE = frozenset({"true", "t", "yes", "y", "1"})
_FALSE = frozenset({"false", "f", "no", "n", "0"})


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
            return _Timestamp(timezone=False)
        case "datetime_tz":
            return _Timestamp(timezone=True)
        case "time":
            return _Time()
        case "uuid":
            return sa.Uuid()
        case "json":
            return sa.JSON()
    raise CsvSqlInferenceError(f"unsupported column kind {column.kind!r}")  # pragma: no cover


class _Timestamp(sa.types.TypeDecorator[datetime]):
    """A timestamp that keeps microseconds and, when offset-aware, the instant on every database.

    - Plain ``DATETIME`` drops fractional seconds on MySQL and keeps only milliseconds on SQL
      Server, so those get ``DATETIME(6)`` and ``DATETIME2``/``DATETIMEOFFSET``.
    - PostgreSQL and SQL Server store offsets. On databases without an offset-aware type (MySQL,
      SQLite) aware values are stored converted to UTC and read back as aware ``datetime`` values in
      UTC, instead of keeping the wall-clock time and silently dropping the offset.
    - The ``pymssql`` driver rounds ``datetime`` parameters to milliseconds, so values are sent
      to it as ISO 8601 text, which SQL Server parses at full precision.
    """

    impl = sa.DateTime
    cache_ok = True

    def __init__(self, *, timezone: bool) -> None:
        super().__init__(timezone=timezone)
        self.timezone = timezone

    def load_dialect_impl(self, dialect: sa.Dialect) -> sa.types.TypeEngine[Any]:
        if dialect.name in ("mysql", "mariadb"):
            return dialect.type_descriptor(mysql.DATETIME(fsp=6))
        if dialect.name == "mssql":
            mssql_type = mssql.DATETIMEOFFSET if self.timezone else mssql.DATETIME2
            return dialect.type_descriptor(mssql_type())
        return dialect.type_descriptor(sa.DateTime(timezone=self.timezone))

    def process_bind_param(self, value: datetime | None, dialect: sa.Dialect) -> Any:
        if value is None:
            return None
        if value.tzinfo is not None and not _stores_offsets(dialect):
            value = value.astimezone(timezone.utc).replace(tzinfo=None)
        if dialect.driver == "pymssql":
            return value.isoformat(sep=" ")
        return value

    def process_result_value(
        self, value: datetime | str | None, dialect: sa.Dialect
    ) -> datetime | None:
        if isinstance(value, str):  # some drivers return DATETIMEOFFSET as text
            value = datetime.fromisoformat(value)
        if (
            self.timezone
            and value is not None
            and value.tzinfo is None
            and not _stores_offsets(dialect)
        ):
            return value.replace(tzinfo=timezone.utc)
        return value


class _Time(sa.types.TypeDecorator[time]):
    """A time of day that keeps microseconds on every database.

    Plain ``TIME`` drops fractional seconds on MySQL, so it gets ``TIME(6)``. The ``pymssql``
    driver is sent ISO 8601 text, as for timestamps, and drivers that return text get it parsed.
    """

    impl = sa.Time
    cache_ok = True

    def load_dialect_impl(self, dialect: sa.Dialect) -> sa.types.TypeEngine[Any]:
        if dialect.name in ("mysql", "mariadb"):
            return dialect.type_descriptor(mysql.TIME(fsp=6))
        return dialect.type_descriptor(sa.Time())

    def process_bind_param(self, value: time | None, dialect: sa.Dialect) -> Any:
        if value is not None and dialect.driver == "pymssql":
            return value.isoformat()
        return value

    def process_result_value(self, value: time | str | None, dialect: sa.Dialect) -> time | None:
        if isinstance(value, str):
            return _time(value)
        return value


def _stores_offsets(dialect: sa.Dialect) -> bool:
    return dialect.name in ("postgresql", "mssql", "oracle")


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
    default_null_values: bool = True,
    date_order: Literal["mdy", "dmy"] = "mdy",
    decimal_mark: Literal[".", ","] = ".",
    name_hints: bool = True,
) -> sa.Table:
    """Infers a schema from a CSV file, creates the table and inserts every row.

    Everything runs in one transaction, and a failed load leaves no new table behind (on
    databases without transactional DDL, such as MySQL, the table is dropped again). With
    ``if_exists="replace"`` on such databases, the old table is already gone by then.
    ``if_exists`` says what to do when the
    table is already there: ``"fail"`` raises ``ValueError``, ``"append"`` inserts into the
    existing table, and ``"replace"`` drops and recreates it. The inference options match
    ``infer_schema``; ``mode="smart"`` leaves room for rows added later.

    Returns the table as inferred from the CSV. When appending, rows are inserted by column
    name into the existing table, which must have every column the CSV has.

    Values are read as inference read them: empty fields, ``null_values`` and, unless
    ``default_null_values=False``, ``DEFAULT_NULL_VALUES`` are ``NULL``; dates follow each
    column's ``date_format``; and formatted numbers such as ``$1,234.50`` or ``45%`` lose their
    symbols and separators (``45%`` is stored as 45) following each column's ``decimal_mark``.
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
        default_null_values=default_null_values,
        date_order=date_order,
        decimal_mark=decimal_mark,
        name_hints=name_hints,
    )
    if default_null_values:
        nulls |= frozenset(DEFAULT_NULL_VALUES)
    table = to_table(
        schema,
        table_name,
        sa.MetaData(),
        primary_key=primary_key,
        create_primary_key=create_primary_key,
    )

    created = False
    try:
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
                created = True

            rows = _read_rows(source, schema, encoding, delimiter, quote, trim, nulls)
            while batch := [row for _, row in zip(range(batch_size), rows, strict=False)]:
                conn.execute(table.insert(), batch)
    except BaseException:
        # Databases such as MySQL commit CREATE TABLE immediately, so the rollback above
        # does not remove a table this call created.
        if created:
            with engine.begin() as conn:
                table.drop(conn, checkfirst=True)
        raise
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
    convert = _plain_converter(column)
    if column.decimal_mark is None:
        return convert
    unformat = _unformatter(column.decimal_mark)
    return lambda value: convert(unformat(value))


def _plain_converter(column: Column) -> Callable[[str], Any]:
    match column.kind:
        case "integer" | "bigint":
            return int
        case "float":
            return float
        case "decimal":
            return _decimal
        case "date":
            return _date_parser(column.date_format)
        case "time":
            return _time
        case "boolean":
            return _boolean
        case "datetime" | "datetime_tz":
            return _datetime
        case "uuid":
            return uuid.UUID
        case "json":
            return json.loads
    return str


def _unformatter(decimal_mark: str) -> Callable[[str], str]:
    """Returns a function turning ``$1,234.50``, ``(1.234,50 €)`` or ``45%`` into plain
    numbers (``1234.50``, ``-1234.50``, ``45``), for columns whose ``decimal_mark`` is set."""
    separators = _GROUP_SEPARATORS - {decimal_mark}

    def unformat(value: str) -> str:
        text = value
        negative = len(text) > 2 and text[0] == "(" and text[-1] == ")"
        if negative:
            text = text[1:-1]
        digits = []
        for ch in text:
            if "0" <= ch <= "9":
                digits.append(ch)
            elif ch == decimal_mark:
                digits.append(".")
            elif ch == "-" and not digits:
                negative = not negative
            elif ch not in separators and ch not in _NUMBER_DECORATIONS:
                raise ValueError("not a number")
        if not digits:
            raise ValueError("not a number")
        return ("-" if negative else "") + "".join(digits)

    return unformat


def _decimal(value: str) -> Decimal:
    result = Decimal(value)
    if not result.is_finite():
        raise ValueError("not a finite number")
    return result


def _boolean(value: str) -> bool:
    lowered = value.lower()
    if lowered in _TRUE:
        return True
    if lowered in _FALSE:
        return False
    raise ValueError("not a boolean")


def _date_parser(date_format: str | None) -> Callable[[str], date]:
    """Returns a parser for dates written the way ``Column.date_format`` says."""
    if date_format in (None, "iso"):
        return date.fromisoformat
    month_first = date_format == "mdy"

    def parse(value: str) -> date:
        match = _DAY_MONTH_YEAR.fullmatch(value)
        if match is None:
            raise ValueError("not a date")
        first, _, second, year = match.groups()
        month, day = (first, second) if month_first else (second, first)
        return date(int(year), int(month), int(day))

    return parse


def _time(value: str) -> time:
    """Parses ``H:MM`` or ``HH:MM``, optionally with ``:SS`` and 1 to 9 fractional digits."""
    match = _TIME.fullmatch(value)
    if match is None:
        raise ValueError("not a time")
    hour, minute, second, fraction = match.groups()
    micros = int((fraction or "0")[:6].ljust(6, "0"))
    return time(int(hour), int(minute), int(second or 0), micros)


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
