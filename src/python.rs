//! SQLModel (Python) class generation.

use std::collections::HashSet;
use std::fmt::Write;

use crate::error::Result;
use crate::inference::SqlType;
use crate::schema::Schema;

use unicode_ident::{is_xid_continue, is_xid_start};

/// How the primary key of the generated model is chosen.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[non_exhaustive]
pub enum PkStrategy {
    /// Use an existing CSV column (matched by name) as the primary key.
    ExistingColumn(String),
    /// Add a new auto-generated integer primary key with this name.
    CreateColumn(String),
    /// Do not define a primary key; a `TODO` comment is emitted instead.
    #[default]
    None,
}

/// Python keywords and soft keywords that cannot be used as attribute names.
const PYTHON_KEYWORDS: &[&str] = &[
    "False", "None", "True", "and", "as", "assert", "async", "await", "break", "class", "continue",
    "def", "del", "elif", "else", "except", "finally", "for", "from", "global", "if", "import",
    "in", "is", "lambda", "nonlocal", "not", "or", "pass", "raise", "return", "try", "while",
    "with", "yield",
];

/// Attribute names that would shadow SQLModel / Pydantic / SQLAlchemy members.
const RESERVED_ATTRIBUTES: &[&str] = &[
    "metadata",
    "registry",
    "model_config",
    "model_fields",
    "model_computed_fields",
    "dict",
    "json",
    "copy",
    "schema",
    "schema_json",
    "validate",
    "construct",
    "fields",
];

/// Names the generated module imports. A field with one of these names would replace it inside
/// the class body, breaking the annotations of later fields (and its own, since a default is
/// assigned before the annotation is evaluated).
const IMPORTED_NAMES: &[&str] = &[
    "date",
    "time",
    "Decimal",
    "UUID",
    "AwareDatetime",
    "NaiveDatetime",
    "JSON",
    "Field",
    "SQLModel",
];

/// Generates a SQLModel table class for `schema`.
///
/// Column names that are not valid Python identifiers are converted to `snake_case`
/// identifiers, and mapped back to the original column name with `sa_column_kwargs`.
/// Nullable columns are typed `T | None` with a `None` default.
///
/// # Errors
///
/// Returns [`Error::PrimaryKeyNotFound`](crate::Error::PrimaryKeyNotFound) if [`PkStrategy::ExistingColumn`] names a column that
/// does not exist, [`Error::PrimaryKeyNullable`](crate::Error::PrimaryKeyNullable) if that column has null values, and
/// [`Error::PrimaryKeyCollision`](crate::Error::PrimaryKeyCollision) if [`PkStrategy::CreateColumn`] names an existing column.
pub fn generate_sqlmodel(table_name: &str, schema: &Schema, pk: &PkStrategy) -> Result<String> {
    let pk_column = schema.resolve_primary_key(pk)?.map(|c| c.name.as_str());

    let mut used = HashSet::new();
    let mut fields = Vec::new();

    if let PkStrategy::CreateColumn(name) = pk {
        let ident = unique(&python_identifier(name, 0), &mut used);
        fields.push(field_line(
            &ident,
            name,
            "int",
            &["primary_key=True".into()],
        ));
    }

    for (i, col) in schema.columns.iter().enumerate() {
        let ident = unique(&python_identifier(&col.name, i), &mut used);
        let is_pk = pk_column == Some(col.name.as_str());
        let py_type = python_type(col.sql_type);

        let mut args = Vec::new();
        let annotation = if col.nullable && !is_pk {
            args.push("default=None".to_owned());
            format!("{py_type} | None")
        } else {
            py_type.to_owned()
        };
        if is_pk {
            args.push("primary_key=True".to_owned());
        }
        match col.sql_type {
            SqlType::Char(n) | SqlType::Varchar(n) => {
                args.push(format!("max_length={}", n.max(1)));
            }
            SqlType::Decimal { precision, scale } => {
                args.push(format!("max_digits={precision}, decimal_places={scale}"));
            }
            // SQLModel can't infer a column type from `dict | list`, so name it explicitly.
            SqlType::Json => args.push("sa_type=JSON".to_owned()),
            _ => {}
        }
        fields.push(field_line(&ident, &col.name, &annotation, &args));
    }

    let mut out = imports(schema);
    out.push_str("from sqlmodel import Field, SQLModel\n\n\n");

    writeln!(
        out,
        "class {}(SQLModel, table=True):",
        class_name(table_name)
    )
    .unwrap();
    writeln!(out, "    __tablename__ = {}", python_string(table_name)).unwrap();
    if !fields.is_empty() {
        out.push('\n');
    }
    for line in &fields {
        out.push_str(line);
    }
    if matches!(pk, PkStrategy::None) {
        out.push_str("\n    # TODO: SQLModel tables require a primary key; mark a field with primary_key=True.\n");
        if let Some(col) = schema.suggested_primary_key() {
            writeln!(
                out,
                "    # {:?} is unique and never empty, so it is a good candidate.",
                col.name
            )
            .unwrap();
        }
    }
    Ok(out)
}

/// The `import` lines for the standard-library and Pydantic types `schema` uses.
fn imports(schema: &Schema) -> String {
    let needs = |t: SqlType| schema.columns.iter().any(|c| c.sql_type == t);
    let needs_decimal = schema
        .columns
        .iter()
        .any(|c| matches!(c.sql_type, SqlType::Decimal { .. }));

    // Standard library, then third-party packages, as isort/ruff order them.
    let mut stdlib = Vec::new();
    match (needs(SqlType::Date), needs(SqlType::Time)) {
        (true, true) => stdlib.push("from datetime import date, time"),
        (true, false) => stdlib.push("from datetime import date"),
        (false, true) => stdlib.push("from datetime import time"),
        (false, false) => {}
    }
    if needs_decimal {
        stdlib.push("from decimal import Decimal");
    }
    if needs(SqlType::Uuid) {
        stdlib.push("from uuid import UUID");
    }

    let mut third_party = Vec::new();
    // SQLModel requires timestamps to declare whether they carry a time zone.
    match (needs(SqlType::DatetimeTz), needs(SqlType::Datetime)) {
        (true, true) => third_party.push("from pydantic import AwareDatetime, NaiveDatetime"),
        (true, false) => third_party.push("from pydantic import AwareDatetime"),
        (false, true) => third_party.push("from pydantic import NaiveDatetime"),
        (false, false) => {}
    }
    if needs(SqlType::Json) {
        third_party.push("from sqlalchemy import JSON");
    }

    let mut out = String::new();
    for line in &stdlib {
        writeln!(out, "{line}").unwrap();
    }
    if !stdlib.is_empty() {
        out.push('\n');
    }
    for line in &third_party {
        writeln!(out, "{line}").unwrap();
    }
    out
}

fn python_type(sql_type: SqlType) -> &'static str {
    match sql_type {
        SqlType::Integer | SqlType::BigInt => "int",
        SqlType::Float => "float",
        SqlType::Decimal { .. } => "Decimal",
        SqlType::Char(_) | SqlType::Varchar(_) => "str",
        SqlType::Date => "date",
        SqlType::Time => "time",
        SqlType::Datetime => "NaiveDatetime",
        SqlType::DatetimeTz => "AwareDatetime",
        SqlType::Boolean => "bool",
        SqlType::Uuid => "UUID",
        SqlType::Json => "dict | list",
    }
}

fn field_line(ident: &str, column: &str, annotation: &str, args: &[String]) -> String {
    let mut args = args.to_vec();
    if ident != column {
        args.push(format!(
            "sa_column_kwargs={{\"name\": {}}}",
            python_string(column)
        ));
    }
    if args.is_empty() {
        format!("    {ident}: {annotation}\n")
    } else {
        format!("    {ident}: {annotation} = Field({})\n", args.join(", "))
    }
}

/// Converts an arbitrary column name into a valid, non-reserved `snake_case` Python identifier.
fn python_identifier(name: &str, index: usize) -> String {
    let mut ident = String::with_capacity(name.len());
    let mut prev_lower_or_digit = false;
    for ch in name.chars() {
        if ch != '_' && is_xid_continue(ch) {
            if ch.is_uppercase() && prev_lower_or_digit {
                ident.push('_');
            }
            ident.push_str(&change_case(ch, char::to_lowercase));
            prev_lower_or_digit = ch.is_lowercase() || ch.is_numeric();
        } else {
            if !ident.ends_with('_') {
                ident.push('_');
            }
            prev_lower_or_digit = false;
        }
    }
    let ident = ident.trim_matches('_');
    let mut ident = if ident.is_empty() {
        format!("column_{}", index + 1)
    } else if !ident.starts_with(is_xid_start) {
        // Leading underscores make Pydantic treat a field as private, so prefix instead.
        format!("col_{ident}")
    } else {
        ident.to_owned()
    };
    if [PYTHON_KEYWORDS, RESERVED_ATTRIBUTES, IMPORTED_NAMES]
        .iter()
        .any(|names| names.contains(&ident.as_str()))
    {
        ident.push('_');
    }
    ident
}

fn unique(base: &str, used: &mut HashSet<String>) -> String {
    let mut candidate = base.to_owned();
    let mut suffix = 2;
    while !used.insert(candidate.clone()) {
        candidate = format!("{base}_{suffix}");
        suffix += 1;
    }
    candidate
}

/// Converts a table name into a `PascalCase` Python class name.
fn class_name(table_name: &str) -> String {
    let mut name: String = table_name
        .split(|c: char| c == '_' || !is_xid_continue(c))
        .filter(|word| !word.is_empty())
        .map(|word| {
            let mut chars = word.chars();
            chars.next().map_or_else(String::new, |first| {
                let mut out = change_case(first, char::to_uppercase);
                for ch in chars {
                    out.push_str(&change_case(ch, char::to_lowercase));
                }
                out
            })
        })
        .collect();
    if !name.starts_with(is_xid_start) {
        name.insert_str(0, "Table");
    }
    if PYTHON_KEYWORDS.contains(&name.as_str()) {
        name.push('_');
    }
    name
}

/// Changes the case of `ch`, keeping it unchanged when the result would not be valid in an
/// identifier (the standard library can know newer Unicode characters than Python does).
fn change_case<I: Iterator<Item = char>>(ch: char, case: impl FnOnce(char) -> I) -> String {
    let changed: String = case(ch).collect();
    if changed.chars().all(is_xid_continue) {
        changed
    } else {
        ch.to_string()
    }
}

/// Renders a Python string literal.
fn python_string(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for ch in s.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c.is_control() => write!(out, "\\u{:04x}", u32::from(c)).unwrap(),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::Error;
    use crate::schema::Column;

    fn schema(cols: &[(&str, SqlType, bool)]) -> Schema {
        Schema {
            columns: cols
                .iter()
                .map(|&(name, sql_type, nullable)| Column {
                    name: name.into(),
                    sql_type,
                    nullable,
                    null_count: u64::from(nullable),
                    unique: None,
                    date_format: None,
                    decimal_mark: None,
                    note: None,
                })
                .collect(),
            row_count: 0,
            sampled: false,
        }
    }

    #[test]
    fn simple_model_without_pk() {
        let s = schema(&[
            ("name", SqlType::Varchar(50), true),
            ("age", SqlType::Integer, false),
        ]);
        let expected = r#"from sqlmodel import Field, SQLModel


class SimpleUsers(SQLModel, table=True):
    __tablename__ = "simple_users"

    name: str | None = Field(default=None, max_length=50)
    age: int

    # TODO: SQLModel tables require a primary key; mark a field with primary_key=True.
"#;
        assert_eq!(
            generate_sqlmodel("simple_users", &s, &PkStrategy::None).unwrap(),
            expected
        );
    }

    #[test]
    fn existing_pk() {
        let s = schema(&[
            ("id", SqlType::Integer, false),
            ("price", SqlType::Float, true),
        ]);
        let out =
            generate_sqlmodel("products", &s, &PkStrategy::ExistingColumn("id".into())).unwrap();
        assert!(
            out.contains("    id: int = Field(primary_key=True)\n"),
            "{out}"
        );
        assert!(out.contains("    price: float | None = Field(default=None)\n"));
        assert!(!out.contains("TODO"));
    }

    #[test]
    fn pk_is_never_optional() {
        // Smart mode marks every column nullable, but a primary key without nulls in the data
        // is still emitted as required.
        let mut s = schema(&[("id", SqlType::Integer, true)]);
        s.columns[0].null_count = 0;
        let out = generate_sqlmodel("t", &s, &PkStrategy::ExistingColumn("id".into())).unwrap();
        assert!(
            out.contains("    id: int = Field(primary_key=True)\n"),
            "{out}"
        );
    }

    #[test]
    fn existing_pk_errors() {
        let s = schema(&[("id", SqlType::Integer, true)]);
        assert!(matches!(
            generate_sqlmodel("t", &s, &PkStrategy::ExistingColumn("missing".into())),
            Err(Error::PrimaryKeyNotFound(_))
        ));
        assert!(matches!(
            generate_sqlmodel("t", &s, &PkStrategy::ExistingColumn("id".into())),
            Err(Error::PrimaryKeyNullable(_))
        ));
    }

    #[test]
    fn created_pk() {
        let s = schema(&[("item_name", SqlType::Varchar(50), true)]);
        let out =
            generate_sqlmodel("items", &s, &PkStrategy::CreateColumn("item_id".into())).unwrap();
        assert!(
            out.contains("    item_id: int = Field(primary_key=True)\n    item_name: str | None")
        );
        assert!(matches!(
            generate_sqlmodel("items", &s, &PkStrategy::CreateColumn("Item_Name".into())),
            Err(Error::PrimaryKeyCollision(_))
        ));
    }

    #[test]
    fn imports_only_what_is_used() {
        let s = schema(&[
            ("d", SqlType::Date, true),
            ("ts", SqlType::Datetime, true),
            ("ok", SqlType::Boolean, true),
        ]);
        let out = generate_sqlmodel("t", &s, &PkStrategy::None).unwrap();
        assert!(out.starts_with(
            "from datetime import date\n\nfrom pydantic import NaiveDatetime\nfrom sqlmodel"
        ));
        assert!(out.contains("    d: date | None = Field(default=None)\n"));
        assert!(out.contains("    ts: NaiveDatetime | None = Field(default=None)\n"));
        assert!(out.contains("    ok: bool | None = Field(default=None)\n"));

        let s = schema(&[
            ("ts", SqlType::Datetime, true),
            ("tz", SqlType::DatetimeTz, false),
        ]);
        let out = generate_sqlmodel("t", &s, &PkStrategy::None).unwrap();
        assert!(out.starts_with("from pydantic import AwareDatetime, NaiveDatetime\n"));
        assert!(out.contains("    tz: AwareDatetime\n"));

        let s = schema(&[("ts", SqlType::Datetime, true)]);
        let out = generate_sqlmodel("t", &s, &PkStrategy::None).unwrap();
        assert!(out.starts_with("from pydantic import NaiveDatetime\nfrom sqlmodel"));
    }

    #[test]
    fn uuid_and_json_fields() {
        let s = schema(&[
            ("id", SqlType::Uuid, false),
            ("payload", SqlType::Json, true),
            ("ts", SqlType::Datetime, false),
        ]);
        let out = generate_sqlmodel("t", &s, &PkStrategy::ExistingColumn("id".into())).unwrap();
        assert!(
            out.starts_with(
                "from uuid import UUID\n\nfrom pydantic import NaiveDatetime\nfrom sqlalchemy import JSON\nfrom sqlmodel import Field, SQLModel\n"
            ),
            "{out}"
        );
        assert!(out.contains("    id: UUID = Field(primary_key=True)\n"));
        assert!(
            out.contains("    payload: dict | list | None = Field(default=None, sa_type=JSON)\n")
        );
    }

    #[test]
    fn decimal_fields() {
        let s = schema(&[
            ("d", SqlType::Date, false),
            (
                "price",
                SqlType::Decimal {
                    precision: 6,
                    scale: 2,
                },
                true,
            ),
        ]);
        let out = generate_sqlmodel("t", &s, &PkStrategy::None).unwrap();
        assert!(out.starts_with(
            "from datetime import date\nfrom decimal import Decimal\n\nfrom sqlmodel"
        ));
        assert!(out.contains(
            "    price: Decimal | None = Field(default=None, max_digits=6, decimal_places=2)\n"
        ));
    }

    #[test]
    fn awkward_column_names_are_mapped() {
        let s = schema(&[
            ("Order ID", SqlType::Integer, false),
            ("class", SqlType::Integer, false),
            ("2nd \"value\"", SqlType::Integer, false),
            ("metadata", SqlType::Integer, false),
            ("order_id", SqlType::Integer, false),
            ("date", SqlType::Date, true),
            ("time", SqlType::Time, true),
        ]);
        let out = generate_sqlmodel("t", &s, &PkStrategy::None).unwrap();
        assert!(
            out.contains(r#"    order_id: int = Field(sa_column_kwargs={"name": "Order ID"})"#)
        );
        assert!(out.contains(r#"    class_: int = Field(sa_column_kwargs={"name": "class"})"#));
        assert!(out.contains(
            r#"    col_2nd_value: int = Field(sa_column_kwargs={"name": "2nd \"value\""})"#
        ));
        assert!(
            out.contains(r#"    metadata_: int = Field(sa_column_kwargs={"name": "metadata"})"#)
        );
        assert!(
            out.contains(r#"    order_id_2: int = Field(sa_column_kwargs={"name": "order_id"})"#)
        );
        // Names of imported types are renamed so they don't shadow them.
        assert!(out.contains(
            r#"    date_: date | None = Field(default=None, sa_column_kwargs={"name": "date"})"#
        ));
        assert!(out.contains(
            r#"    time_: time | None = Field(default=None, sa_column_kwargs={"name": "time"})"#
        ));
    }

    #[test]
    fn identifiers() {
        assert_eq!(python_identifier("TransactionID", 0), "transaction_id");
        assert_eq!(python_identifier("ShipTimestamp", 0), "ship_timestamp");
        assert_eq!(python_identifier("  ", 3), "column_4");
        assert_eq!(python_identifier("café au lait", 0), "café_au_lait");
    }

    #[test]
    fn class_names() {
        assert_eq!(class_name("simple_users"), "SimpleUsers");
        assert_eq!(class_name("my-data.v2"), "MyDataV2");
        assert_eq!(class_name("2024_sales"), "Table2024Sales");
        assert_eq!(class_name("élan"), "Élan");
        assert_eq!(class_name("none"), "None_");
        assert_eq!(class_name(""), "Table");
        // A combining mark may continue an identifier but not start one.
        assert_eq!(class_name("\u{11100}"), "Table\u{11100}");
        assert_eq!(python_identifier("\u{11100}x", 0), "col_\u{11100}x");
    }
}
