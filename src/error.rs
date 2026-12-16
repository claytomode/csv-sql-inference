//! Error type for the library.

use std::io;

/// Errors produced while inferring a schema or generating code from it.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    /// The underlying reader failed.
    #[error("I/O error: {0}")]
    Io(#[from] io::Error),

    /// The input could not be parsed as CSV (ragged rows, invalid UTF-8, ...).
    #[error("invalid CSV: {0}")]
    Csv(#[from] csv::Error),

    /// The input has no header row.
    #[error("CSV input is empty: a header row is required")]
    EmptyInput,

    /// The primary key column requested with [`PkStrategy::ExistingColumn`](crate::PkStrategy::ExistingColumn)
    /// is not one of the CSV columns.
    #[error("primary key column {0:?} was not found in the CSV header")]
    PrimaryKeyNotFound(String),

    /// The primary key column requested contains null values, so it cannot be a primary key.
    #[error("primary key column {0:?} contains null values")]
    PrimaryKeyNullable(String),

    /// The primary key column to create with [`PkStrategy::CreateColumn`](crate::PkStrategy::CreateColumn)
    /// collides with an existing CSV column.
    #[error(
        "cannot create primary key {0:?}: a CSV column with that name already exists \
         (use the existing column as the primary key instead)"
    )]
    PrimaryKeyCollision(String),
}

/// Convenience alias for results returned by this crate.
pub type Result<T, E = Error> = std::result::Result<T, E>;
