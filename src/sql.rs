//! `CREATE TABLE` generation.

use std::fmt;
use std::str::FromStr;

use crate::error::Result;
use crate::inference::SqlType;
use crate::python::PkStrategy;
use crate::schema::Schema;

/// Target SQL dialect for DDL generation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[non_exhaustive]
pub enum Dialect {
    /// ANSI-style types (`INTEGER`, `FLOAT`, `DATETIME`, ...) and double-quoted identifiers.
    #[default]
    Generic,
    /// PostgreSQL.
    Postgres,
    /// MySQL / MariaDB.
    MySql,
    /// SQLite.
    Sqlite,
    /// Microsoft SQL Server.
    SqlServer,
}

impl Dialect {
    /// All supported dialects.
    pub const ALL: [Self; 5] = [
        Self::Generic,
        Self::Postgres,
        Self::MySql,
        Self::Sqlite,
        Self::SqlServer,
    ];

    /// The name accepted by [`FromStr`].
    pub const fn name(self) -> &'static str {
        match self {
            Self::Generic => "generic",
            Self::Postgres => "postgres",
            Self::MySql => "mysql",
            Self::Sqlite => "sqlite",
            Self::SqlServer => "sqlserver",
        }
    }

    /// Quotes an identifier, escaping any embedded quote characters.
    pub fn quote_identifier(self, ident: &str) -> String {
        match self {
            Self::MySql => format!("`{}`", ident.replace('`', "``")),
            Self::SqlServer => format!("[{}]", ident.replace(']', "]]")),
            Self::Generic | Self::Postgres | Self::Sqlite => {
                format!("\"{}\"", ident.replace('"', "\"\""))
            }
        }
    }

    /// An auto-incrementing integer primary key column definition (without the column name).
    pub fn identity_primary_key(self) -> &'static str {
        match self {
            Self::Generic | Self::Postgres => "BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY",
            Self::MySql => "BIGINT NOT NULL AUTO_INCREMENT PRIMARY KEY",
            // SQLite only auto-increments a column declared exactly `INTEGER PRIMARY KEY`.
            Self::Sqlite => "INTEGER PRIMARY KEY AUTOINCREMENT",
            Self::SqlServer => "BIGINT IDENTITY(1,1) PRIMARY KEY",
        }
    }

    /// Renders a column type in this dialect.
    // Arms are grouped by SQL type for readability, so some bodies repeat.
    #[allow(clippy::match_same_arms)]
    pub fn type_name(self, sql_type: SqlType) -> String {
        use SqlType as T;
        // Zero-length strings are not valid in most databases.
        let len = |n: usize| n.max(1);
        match (self, sql_type) {
            (Self::Generic | Self::Postgres | Self::Sqlite, T::Integer) => "INTEGER".into(),
            (Self::MySql | Self::SqlServer, T::Integer) => "INT".into(),
            (Self::Sqlite, T::BigInt | T::Boolean) => "INTEGER".into(),
            (_, T::BigInt) => "BIGINT".into(),

            (Self::Generic | Self::SqlServer, T::Float) => "FLOAT".into(),
            (Self::Postgres, T::Float) => "DOUBLE PRECISION".into(),
            (Self::MySql, T::Float) => "DOUBLE".into(),
            (Self::Sqlite, T::Float) => "REAL".into(),

            (Self::Postgres, T::Decimal { precision, scale }) => {
                format!("NUMERIC({precision},{scale})")
            }
            (Self::Sqlite, T::Decimal { .. }) => "NUMERIC".into(),
            (_, T::Decimal { precision, scale }) => format!("DECIMAL({precision},{scale})"),

            (
                Self::Sqlite,
                T::Char(_)
                | T::Varchar(_)
                | T::Date
                | T::Datetime
                | T::DatetimeTz
                | T::Time
                | T::Uuid
                | T::Json,
            ) => "TEXT".into(),

            // MySQL: CHAR is limited to 255 characters; VARCHAR rows to 65,535 bytes
            // (16,383 characters with utf8mb4).
            (Self::MySql, T::Char(n)) if n <= 255 => format!("CHAR({})", len(n)),
            (Self::MySql, T::Char(n) | T::Varchar(n)) if n <= 16_383 => {
                format!("VARCHAR({})", len(n))
            }
            (Self::MySql, T::Char(_) | T::Varchar(_)) => "LONGTEXT".into(),

            // SQL Server: Unicode types, limited to 4,000 characters before MAX.
            (Self::SqlServer, T::Char(n)) if n <= 4_000 => format!("NCHAR({})", len(n)),
            (Self::SqlServer, T::Char(n) | T::Varchar(n)) if n <= 4_000 => {
                format!("NVARCHAR({})", len(n))
            }
            (Self::SqlServer, T::Char(_) | T::Varchar(_)) => "NVARCHAR(MAX)".into(),

            (_, T::Char(n)) => format!("CHAR({})", len(n)),
            (_, T::Varchar(n)) => format!("VARCHAR({})", len(n)),

            (_, T::Date) => "DATE".into(),
            (Self::SqlServer, T::Boolean) => "BIT".into(),
            (_, T::Boolean) => "BOOLEAN".into(),
            (Self::Postgres, T::Datetime) => "TIMESTAMP".into(),
            (Self::SqlServer, T::Datetime) => "DATETIME2".into(),
            // Plain DATETIME drops fractional seconds in MySQL.
            (Self::MySql, T::Datetime) => "DATETIME(6)".into(),
            (_, T::Datetime) => "DATETIME".into(),

            (Self::Generic, T::DatetimeTz) => "TIMESTAMP WITH TIME ZONE".into(),
            (Self::Postgres, T::DatetimeTz) => "TIMESTAMPTZ".into(),
            // MySQL has no offset-aware type: values must be converted to UTC when loading.
            (Self::MySql, T::DatetimeTz) => "DATETIME(6)".into(),
            (Self::SqlServer, T::DatetimeTz) => "DATETIMEOFFSET".into(),

            // Plain TIME drops fractional seconds in MySQL.
            (Self::MySql, T::Time) => "TIME(6)".into(),
            (_, T::Time) => "TIME".into(),

            (Self::Generic | Self::Postgres, T::Uuid) => "UUID".into(),
            (Self::MySql, T::Uuid) => "CHAR(36)".into(),
            (Self::SqlServer, T::Uuid) => "UNIQUEIDENTIFIER".into(),

            (Self::Generic | Self::MySql, T::Json) => "JSON".into(),
            (Self::Postgres, T::Json) => "JSONB".into(),
            (Self::SqlServer, T::Json) => "NVARCHAR(MAX)".into(),
        }
    }
}

impl fmt::Display for Dialect {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

/// Error returned when parsing an unknown dialect name.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("unknown SQL dialect {0:?} (expected one of: generic, postgres, mysql, sqlite, sqlserver)")]
pub struct ParseDialectError(String);

impl FromStr for Dialect {
    type Err = ParseDialectError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.to_ascii_lowercase().as_str() {
            "generic" | "ansi" => Ok(Self::Generic),
            "postgres" | "postgresql" | "pg" => Ok(Self::Postgres),
            "mysql" | "mariadb" => Ok(Self::MySql),
            "sqlite" | "sqlite3" => Ok(Self::Sqlite),
            "sqlserver" | "mssql" | "tsql" => Ok(Self::SqlServer),
            _ => Err(ParseDialectError(s.to_owned())),
        }
    }
}

/// Generates a `CREATE TABLE` statement for `schema`, without a primary key.
///
/// Identifiers are always quoted and escaped, so any table or column name is safe to use.
/// Columns without null values are declared `NOT NULL`.
pub fn generate_sql(table_name: &str, schema: &Schema, dialect: Dialect) -> String {
    render(table_name, schema, dialect, None, None)
}

/// Generates a `CREATE TABLE` statement for `schema` with the primary key `pk` asks for.
///
/// [`PkStrategy::ExistingColumn`] adds a `PRIMARY KEY` constraint (and makes that column
/// `NOT NULL`); [`PkStrategy::CreateColumn`] adds an auto-incrementing integer key column first,
/// in this dialect's syntax.
///
/// # Errors
///
/// The same as [`generate_sqlmodel`](crate::generate_sqlmodel): the primary key column must
/// exist and contain no nulls, and a created key must not collide with an existing column.
pub fn generate_sql_with(
    table_name: &str,
    schema: &Schema,
    dialect: Dialect,
    pk: &PkStrategy,
) -> Result<String> {
    let pk_column = schema.resolve_primary_key(pk)?.map(|c| c.name.as_str());
    let created = match pk {
        PkStrategy::CreateColumn(name) => Some(name.as_str()),
        _ => None,
    };
    Ok(render(table_name, schema, dialect, pk_column, created))
}

fn render(
    table_name: &str,
    schema: &Schema,
    dialect: Dialect,
    pk_column: Option<&str>,
    created_pk: Option<&str>,
) -> String {
    let mut lines = Vec::new();
    if let Some(name) = created_pk {
        lines.push(format!(
            "  {} {}",
            dialect.quote_identifier(name),
            dialect.identity_primary_key()
        ));
    }
    for col in &schema.columns {
        let not_null = !col.nullable || pk_column == Some(col.name.as_str());
        lines.push(format!(
            "  {} {}{}",
            dialect.quote_identifier(&col.name),
            dialect.type_name(col.sql_type),
            if not_null { " NOT NULL" } else { "" }
        ));
    }
    if let Some(name) = pk_column {
        lines.push(format!(
            "  PRIMARY KEY ({})",
            dialect.quote_identifier(name)
        ));
    }
    format!(
        "CREATE TABLE {} (\n{}\n);\n",
        dialect.quote_identifier(table_name),
        lines.join(",\n")
    )
}

#[cfg(test)]
mod tests {
    use super::*;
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
    fn generic() {
        let s = schema(&[
            ("id", SqlType::Integer, false),
            ("name", SqlType::Varchar(5), true),
            ("empty", SqlType::Varchar(0), true),
        ]);
        assert_eq!(
            generate_sql("people", &s, Dialect::Generic),
            "CREATE TABLE \"people\" (\n  \"id\" INTEGER NOT NULL,\n  \"name\" VARCHAR(5),\n  \"empty\" VARCHAR(1)\n);\n"
        );
    }

    #[test]
    fn existing_primary_key() {
        // Smart mode marks columns nullable; the key column is still NOT NULL.
        let mut s = schema(&[
            ("id", SqlType::Integer, true),
            ("v", SqlType::Boolean, true),
        ]);
        s.columns[0].null_count = 0;
        let sql = generate_sql_with(
            "t",
            &s,
            Dialect::Postgres,
            &PkStrategy::ExistingColumn("id".into()),
        )
        .unwrap();
        assert_eq!(
            sql,
            "CREATE TABLE \"t\" (\n  \"id\" INTEGER NOT NULL,\n  \"v\" BOOLEAN,\n  PRIMARY KEY (\"id\")\n);\n"
        );
    }

    #[test]
    fn created_primary_key() {
        let s = schema(&[("v", SqlType::Boolean, false)]);
        for (dialect, expected) in [
            (
                Dialect::Postgres,
                "\"id\" BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY",
            ),
            (
                Dialect::MySql,
                "`id` BIGINT NOT NULL AUTO_INCREMENT PRIMARY KEY",
            ),
            (Dialect::Sqlite, "\"id\" INTEGER PRIMARY KEY AUTOINCREMENT"),
            (Dialect::SqlServer, "[id] BIGINT IDENTITY(1,1) PRIMARY KEY"),
        ] {
            let sql = generate_sql_with("t", &s, dialect, &PkStrategy::CreateColumn("id".into()))
                .unwrap();
            assert!(
                sql.contains(&format!("(\n  {expected},\n")),
                "{dialect}: {sql}"
            );
        }
    }

    #[test]
    fn primary_key_errors() {
        let s = schema(&[("id", SqlType::Integer, true)]);
        let pk = |p| generate_sql_with("t", &s, Dialect::Generic, &p).unwrap_err();
        assert!(matches!(
            pk(PkStrategy::ExistingColumn("nope".into())),
            crate::Error::PrimaryKeyNotFound(_)
        ));
        assert!(matches!(
            pk(PkStrategy::ExistingColumn("id".into())),
            crate::Error::PrimaryKeyNullable(_)
        ));
        assert!(matches!(
            pk(PkStrategy::CreateColumn("ID".into())),
            crate::Error::PrimaryKeyCollision(_)
        ));
    }

    #[test]
    fn identifiers_are_escaped() {
        assert_eq!(Dialect::Generic.quote_identifier("a\"b"), "\"a\"\"b\"");
        assert_eq!(Dialect::MySql.quote_identifier("a`b"), "`a``b`");
        assert_eq!(Dialect::SqlServer.quote_identifier("a]b"), "[a]]b]");
    }

    #[test]
    fn dialect_types() {
        use SqlType as T;
        let cases = [
            (Dialect::Postgres, T::Float, "DOUBLE PRECISION"),
            (
                Dialect::Generic,
                T::Decimal {
                    precision: 6,
                    scale: 2,
                },
                "DECIMAL(6,2)",
            ),
            (
                Dialect::Postgres,
                T::Decimal {
                    precision: 6,
                    scale: 2,
                },
                "NUMERIC(6,2)",
            ),
            (
                Dialect::Sqlite,
                T::Decimal {
                    precision: 6,
                    scale: 2,
                },
                "NUMERIC",
            ),
            (Dialect::Postgres, T::Datetime, "TIMESTAMP"),
            (Dialect::Generic, T::DatetimeTz, "TIMESTAMP WITH TIME ZONE"),
            (Dialect::Postgres, T::DatetimeTz, "TIMESTAMPTZ"),
            (Dialect::MySql, T::DatetimeTz, "DATETIME(6)"),
            (Dialect::Sqlite, T::DatetimeTz, "TEXT"),
            (Dialect::SqlServer, T::DatetimeTz, "DATETIMEOFFSET"),
            (Dialect::Generic, T::Uuid, "UUID"),
            (Dialect::Postgres, T::Uuid, "UUID"),
            (Dialect::MySql, T::Uuid, "CHAR(36)"),
            (Dialect::Sqlite, T::Uuid, "TEXT"),
            (Dialect::SqlServer, T::Uuid, "UNIQUEIDENTIFIER"),
            (Dialect::Generic, T::Json, "JSON"),
            (Dialect::Postgres, T::Json, "JSONB"),
            (Dialect::MySql, T::Json, "JSON"),
            (Dialect::Sqlite, T::Json, "TEXT"),
            (Dialect::SqlServer, T::Json, "NVARCHAR(MAX)"),
            (Dialect::MySql, T::Integer, "INT"),
            (Dialect::MySql, T::Char(300), "VARCHAR(300)"),
            (Dialect::MySql, T::Varchar(20_000), "LONGTEXT"),
            (Dialect::Sqlite, T::Boolean, "INTEGER"),
            (Dialect::Sqlite, T::Varchar(10), "TEXT"),
            (Dialect::SqlServer, T::Boolean, "BIT"),
            (Dialect::SqlServer, T::Varchar(5000), "NVARCHAR(MAX)"),
            (Dialect::SqlServer, T::Char(0), "NCHAR(1)"),
        ];
        for (dialect, ty, expected) in cases {
            assert_eq!(dialect.type_name(ty), expected, "{dialect} {ty}");
        }
    }

    #[test]
    fn dialect_round_trips_through_name() {
        for d in Dialect::ALL {
            assert_eq!(d.name().parse::<Dialect>(), Ok(d));
        }
        assert!("oracle".parse::<Dialect>().is_err());
    }
}
