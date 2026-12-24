"""Shared fixtures: a SQLAlchemy engine for SQLite and for every configured database server."""

from __future__ import annotations

import os
from collections.abc import Iterator
from typing import Any

import pytest


def database_urls() -> list[str]:
    """SQLite, plus the servers listed in ``CSI_TEST_DATABASE_URLS`` (space-separated).

    For example::

        CSI_TEST_DATABASE_URLS="postgresql+psycopg://postgres:postgres@localhost/postgres
            mysql+pymysql://root:mysql@localhost/test
            mssql+pymssql://sa:Passw0rd@localhost/master"

    ``CSI_TEST_DATABASE_URL`` (one URL) is also accepted. CI sets all three servers.
    """
    urls = ["sqlite://"]
    urls += os.environ.get("CSI_TEST_DATABASE_URLS", "").split()
    if url := os.environ.get("CSI_TEST_DATABASE_URL"):
        urls.append(url)
    return urls


@pytest.fixture(params=database_urls(), ids=lambda url: url.split(":")[0].split("+")[0])
def engine(request: pytest.FixtureRequest) -> Iterator[Any]:
    sa = pytest.importorskip("sqlalchemy")
    engine = sa.create_engine(request.param)
    if engine.dialect.name == "sqlite":
        # Python's sqlite3 driver commits before DDL on its own; this is SQLAlchemy's
        # documented recipe for real transactions, which database servers have.
        def _connect(dbapi_connection: Any, _record: Any) -> None:
            dbapi_connection.isolation_level = None

        def _begin(conn: Any) -> None:
            conn.exec_driver_sql("BEGIN")

        sa.event.listen(engine, "connect", _connect)
        sa.event.listen(engine, "begin", _begin)
    _drop_all(sa, engine)
    yield engine
    _drop_all(sa, engine)
    engine.dispose()


def _drop_all(sa: Any, engine: Any) -> None:
    """Drops every table, so a failed earlier run can't leak into the next test."""
    tables = sa.MetaData()
    tables.reflect(engine)
    tables.drop_all(engine)
