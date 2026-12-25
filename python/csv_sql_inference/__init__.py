"""Infer strict SQL column types from CSV files and generate DDL or SQLModel classes.

Example:
    >>> from csv_sql_inference import infer_schema
    >>> schema = infer_schema(b"id,price\\n1,9.99\\n2,19.50\\n")
    >>> schema["price"].sql_type
    'DECIMAL(4,2)'
    >>> print(schema.to_sql("products", "postgres", primary_key="id"), end="")
    CREATE TABLE "products" (
      "id" INTEGER NOT NULL,
      "price" NUMERIC(4,2) NOT NULL,
      PRIMARY KEY ("id")
    );
"""

from ._core import (
    DEFAULT_NULL_VALUES,
    DIALECTS,
    Column,
    CsvSqlInferenceError,
    PrimaryKeyError,
    Schema,
    __version__,
    infer_schema,
)

__all__ = [
    "DEFAULT_NULL_VALUES",
    "DIALECTS",
    "Column",
    "CsvSqlInferenceError",
    "PrimaryKeyError",
    "Schema",
    "__version__",
    "infer_schema",
]
