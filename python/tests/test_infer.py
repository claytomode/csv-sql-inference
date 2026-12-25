from __future__ import annotations

import io
import sys
import types
from decimal import Decimal
from pathlib import Path

import pytest
from csv_sql_inference import (
    DEFAULT_NULL_VALUES,
    DIALECTS,
    Column,
    CsvSqlInferenceError,
    PrimaryKeyError,
    Schema,
    __version__,
    infer_schema,
)

CSV = b"id,name,price,created\n1,apple,1.50,2024-01-01\n2,pear,,2024-02-30x\n"


@pytest.fixture
def schema() -> Schema:
    return infer_schema(CSV)


def test_columns(schema: Schema) -> None:
    assert [c.name for c in schema.columns] == ["id", "name", "price", "created"]
    assert [c.sql_type for c in schema] == ["INTEGER", "VARCHAR(5)", "DECIMAL(3,2)", "VARCHAR(11)"]
    assert schema.row_count == 2
    assert not schema.sampled
    price = schema["price"]
    assert price.nullable
    assert price.null_count == 1
    assert price.unique is None


def test_mapping_protocol(schema: Schema) -> None:
    assert len(schema) == 4
    assert "id" in schema
    assert "missing" not in schema
    with pytest.raises(KeyError, match="missing"):
        schema["missing"]


def test_repr(schema: Schema) -> None:
    assert repr(schema) == "Schema(columns=4, row_count=2)"
    assert repr(schema["id"]) == "Column(name='id', sql_type='INTEGER', nullable=False)"


def test_equality() -> None:
    assert infer_schema(CSV) == infer_schema(CSV)
    assert infer_schema(CSV)["id"] == infer_schema(CSV)["id"]
    assert infer_schema(CSV) != infer_schema(b"a\n1\n")


def test_path_sources(tmp_path: Path) -> None:
    path = tmp_path / "data.csv"
    path.write_bytes(CSV)
    expected = infer_schema(CSV)
    assert infer_schema(path) == expected
    assert infer_schema(str(path)) == expected


def test_binary_file_object(tmp_path: Path) -> None:
    assert infer_schema(io.BytesIO(CSV)) == infer_schema(CSV)
    path = tmp_path / "data.csv"
    path.write_bytes(CSV)
    with path.open("rb") as f:
        assert infer_schema(f) == infer_schema(CSV)


def test_text_file_object_rejected() -> None:
    with pytest.raises(TypeError, match="binary mode"):
        infer_schema(io.StringIO(CSV.decode()))  # type: ignore[arg-type]


def test_file_object_errors_propagate() -> None:
    class Broken:
        def read(self, size: int, /) -> bytes:
            raise RuntimeError("boom")

    with pytest.raises(RuntimeError, match="boom"):
        infer_schema(Broken())


def test_unsupported_source() -> None:
    with pytest.raises(TypeError, match="not int"):
        infer_schema(42)  # type: ignore[arg-type]


def test_missing_file(tmp_path: Path) -> None:
    with pytest.raises(FileNotFoundError):
        infer_schema(tmp_path / "nope.csv")


def test_empty_input() -> None:
    with pytest.raises(CsvSqlInferenceError):
        infer_schema(b"")


def test_malformed_csv() -> None:
    with pytest.raises(CsvSqlInferenceError):
        infer_schema(b"a,b\n1,2\n3\n")


def test_options() -> None:
    data = b"a;b\n NA ; x \n1;y\n5;z\n"
    schema = infer_schema(data, delimiter=";", trim=True, null_values=["NA"])
    assert schema["a"].sql_type == "INTEGER"
    assert schema["a"].nullable
    assert schema["b"].sql_type == "CHAR(1)"

    assert infer_schema(b"p\n1.5\n", prefer_float=True)["p"].sql_type == "FLOAT"
    assert infer_schema(b"s\nab\n", mode="smart")["s"].sql_type == "VARCHAR(16)"


def test_default_null_values() -> None:
    data = b"n\n1\nNULL\nN/A\n25\n"
    column = infer_schema(data)["n"]
    assert (column.sql_type, column.null_count) == ("INTEGER", 2)
    assert infer_schema(data, default_null_values=False)["n"].sql_type == "VARCHAR(4)"
    assert "NULL" in DEFAULT_NULL_VALUES
    assert "NA" not in DEFAULT_NULL_VALUES


def test_new_types_and_date_formats() -> None:
    data = b"us,eu,iso,ambiguous,at,ok\n12/31/2024,31.12.2024,2024-12-31,01/02/2024,9:30,yes\n"
    schema = infer_schema(data)
    assert [c.kind for c in schema] == ["date", "date", "date", "date", "time", "boolean"]
    assert [c.date_format for c in schema] == ["mdy", "dmy", "iso", "mdy", None, None]
    assert infer_schema(data, date_order="dmy")["ambiguous"].date_format == "dmy"
    assert schema["at"].sql_type_for("mysql") == "TIME(6)"


def test_formatted_numbers_and_decimal_marks() -> None:
    data = (
        'price,eu,share,amount,plain\n"$1,234.50","1.234,50 €",45%,"1,234",7\n'
        '$9.99,"-9,99 €",-3.5%,"5,678",8\n'
    ).encode()
    schema = infer_schema(data)
    assert [c.sql_type for c in schema] == [
        "DECIMAL(6,2)",
        "DECIMAL(6,2)",
        "DECIMAL(3,1)",
        "INTEGER",
        "INTEGER",
    ]
    assert [c.decimal_mark for c in schema] == [".", ",", ".", ".", None]
    assert schema["amount"].note is not None
    comma = infer_schema(data, decimal_mark=",")["amount"]
    assert (comma.sql_type, comma.decimal_mark) == ("DECIMAL(4,3)", ",")


def test_name_hints() -> None:
    data = b"zip,phone_number,cell_count\n10001,5551234,3\n"
    assert [c.kind for c in infer_schema(data)] == ["char", "char", "integer"]
    note = infer_schema(data)["zip"].note
    assert note is not None
    assert "its name suggests codes" in note
    assert [c.kind for c in infer_schema(data, name_hints=False)] == ["integer"] * 3


def test_notes() -> None:
    schema = infer_schema(b"day,n\n2024-01-01,1\n2024-01-02,2\noops,3\n2024-01-04,4\n")
    assert schema["day"].note == '"oops" (row 3) is not a date; the other 3 values are'
    assert schema["n"].note is None
    note = infer_schema(b"d\n01/02/2024\n")["d"].note
    assert note is not None
    assert note.endswith("read as month/day/year")


def test_invalid_options() -> None:
    with pytest.raises(ValueError, match="single ASCII character"):
        infer_schema(CSV, delimiter=";;")
    with pytest.raises(ValueError, match="unknown mode"):
        infer_schema(CSV, mode="loose")
    with pytest.raises(ValueError, match="unknown date order"):
        infer_schema(CSV, date_order="ymd")
    with pytest.raises(ValueError, match="unknown decimal mark"):
        infer_schema(CSV, decimal_mark=" ")


def test_max_rows() -> None:
    schema = infer_schema(b"n\n1\n2\nx\n", max_rows=2)
    assert schema.sampled
    assert schema.row_count == 2
    assert schema["n"].sql_type == "INTEGER"


def test_uniqueness_and_suggested_key() -> None:
    data = b"name,user_id\na,1\na,2\n"
    assert infer_schema(data).suggested_primary_key is None
    schema = infer_schema(data, track_uniqueness=True)
    assert schema["user_id"].unique is True
    assert schema["name"].unique is False
    key = schema.suggested_primary_key
    assert isinstance(key, Column)
    assert key.name == "user_id"


def test_sql_type_for(schema: Schema) -> None:
    assert schema["price"].sql_type_for("postgres") == "NUMERIC(3,2)"
    with pytest.raises(ValueError, match="dialect"):
        schema["price"].sql_type_for("oracle")


@pytest.mark.parametrize("dialect", DIALECTS)
def test_to_sql_every_dialect(schema: Schema, dialect: str) -> None:
    sql = schema.to_sql("fruit", dialect, primary_key="id")
    assert sql.startswith("CREATE TABLE")
    assert "PRIMARY KEY" in sql


def test_to_sql_default_dialect(schema: Schema) -> None:
    assert schema.to_sql("fruit") == schema.to_sql("fruit", "generic")


def test_primary_key_errors(schema: Schema) -> None:
    with pytest.raises(PrimaryKeyError, match="nope"):
        schema.to_sql("t", primary_key="nope")
    with pytest.raises(PrimaryKeyError):
        schema.to_sqlmodel("t", primary_key="price")  # has a null
    with pytest.raises(PrimaryKeyError):
        schema.to_sql("t", create_primary_key="id")
    with pytest.raises(ValueError, match="not both"):
        schema.to_sql("t", primary_key="id", create_primary_key="row_id")
    assert issubclass(PrimaryKeyError, CsvSqlInferenceError)


def test_to_sqlmodel(schema: Schema) -> None:
    code = schema.to_sqlmodel("fruit", create_primary_key="row_id")
    assert "class Fruit(SQLModel, table=True):" in code
    assert "row_id: int = Field(primary_key=True)" in code
    compile(code, "<generated>", "exec")


def test_version() -> None:
    assert __version__.count(".") == 2


def test_classes_are_not_constructible() -> None:
    with pytest.raises(TypeError):
        Schema()


def test_generated_sqlmodel_runs(monkeypatch: pytest.MonkeyPatch) -> None:
    sqlmodel = pytest.importorskip("sqlmodel")
    schema = infer_schema(b"id,name,price\n1,apple,1.50\n2,pear,\n")
    # SQLModel resolves annotations through the defining module, so run the code in a real one.
    module = types.ModuleType("generated_fruit")
    monkeypatch.setitem(sys.modules, module.__name__, module)
    exec(schema.to_sqlmodel("fruit", primary_key="id"), module.__dict__)

    engine = sqlmodel.create_engine("sqlite://")
    module.SQLModel.metadata.create_all(engine)
    with sqlmodel.Session(engine) as session:
        session.add(module.Fruit(id=1, name="apple", price=Decimal("1.50")))
        session.commit()
        assert session.get(module.Fruit, 1).name == "apple"
    engine.dispose()
