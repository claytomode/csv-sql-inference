import os
from collections.abc import Iterator, Sequence
from typing import Literal, Protocol, TypeAlias, final

__version__: str
DIALECTS: list[str]
DEFAULT_NULL_VALUES: list[str]

_Dialect: TypeAlias = Literal["generic", "postgres", "mysql", "sqlite", "sqlserver"]
_Mode: TypeAlias = Literal["strict", "smart"]
_DateOrder: TypeAlias = Literal["mdy", "dmy"]
_DecimalMark: TypeAlias = Literal[".", ","]
_Kind: TypeAlias = Literal[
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
    "time",
    "uuid",
    "json",
]

class _BinaryReader(Protocol):
    def read(self, size: int, /) -> bytes: ...

class CsvSqlInferenceError(Exception): ...
class PrimaryKeyError(CsvSqlInferenceError): ...

@final
class Column:
    @property
    def name(self) -> str: ...
    @property
    def sql_type(self) -> str: ...
    @property
    def kind(self) -> _Kind: ...
    @property
    def length(self) -> int | None: ...
    @property
    def precision(self) -> int | None: ...
    @property
    def scale(self) -> int | None: ...
    @property
    def nullable(self) -> bool: ...
    @property
    def null_count(self) -> int: ...
    @property
    def unique(self) -> bool | None: ...
    @property
    def date_format(self) -> Literal["iso", "mdy", "dmy"] | None: ...
    @property
    def decimal_mark(self) -> _DecimalMark | None: ...
    @property
    def note(self) -> str | None: ...
    def sql_type_for(self, dialect: _Dialect | str) -> str: ...

@final
class Schema:
    @property
    def columns(self) -> list[Column]: ...
    @property
    def row_count(self) -> int: ...
    @property
    def sampled(self) -> bool: ...
    @property
    def suggested_primary_key(self) -> Column | None: ...
    def to_sql(
        self,
        table_name: str,
        dialect: _Dialect | str = "generic",
        *,
        primary_key: str | None = None,
        create_primary_key: str | None = None,
    ) -> str: ...
    def to_sqlmodel(
        self,
        table_name: str,
        *,
        primary_key: str | None = None,
        create_primary_key: str | None = None,
    ) -> str: ...
    def __len__(self) -> int: ...
    def __getitem__(self, key: str, /) -> Column: ...
    def __contains__(self, key: object, /) -> bool: ...
    def __iter__(self) -> Iterator[Column]: ...

def _cli(argv: list[str]) -> int: ...
def infer_schema(
    source: str | os.PathLike[str] | bytes | _BinaryReader,
    *,
    delimiter: str = ",",
    quote: str = '"',
    trim: bool = False,
    mode: _Mode | str = "strict",
    prefer_float: bool = False,
    null_values: Sequence[str] | None = None,
    default_null_values: bool = True,
    date_order: _DateOrder | str = "mdy",
    decimal_mark: _DecimalMark | str = ".",
    name_hints: bool = True,
    max_rows: int | None = None,
    track_uniqueness: bool = False,
) -> Schema: ...
