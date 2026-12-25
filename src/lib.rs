//! Infer strict SQL column types from CSV data and generate `CREATE TABLE` statements or
//! [SQLModel](https://sqlmodel.tiangolo.com/) classes.
//!
//! ```
//! use csv_sql_inference::{generate_sql, infer_schema, Dialect, SqlType};
//!
//! let csv = "id,name,joined\n1,Ada,2024-01-02\n2,Grace,\n";
//! let schema = infer_schema(csv.as_bytes())?;
//! assert_eq!(schema.types(), [SqlType::Integer, SqlType::Varchar(5), SqlType::Date]);
//!
//! let ddl = generate_sql("people", &schema, Dialect::Postgres);
//! assert!(ddl.starts_with("CREATE TABLE \"people\""));
//! # Ok::<(), csv_sql_inference::Error>(())
//! ```

#[cfg(feature = "cli")]
pub mod cli;
mod error;
mod inference;
mod number;
mod python;
mod schema;
mod sql;
mod temporal;

pub use error::{Error, Result};
pub use inference::{
    ColumnInferrer, DateFormat, DateOrder, InferredType, Mode, SqlType, infer_sql_type,
};
pub use number::DecimalMark;
pub use python::{PkStrategy, generate_sqlmodel};
pub use schema::{
    Column, DEFAULT_NULL_VALUES, InferenceOptions, Schema, infer_schema, infer_schema_with,
};
pub use sql::{Dialect, ParseDialectError, generate_sql, generate_sql_with};
