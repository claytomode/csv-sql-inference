//! The `csv-sql-inference` command-line tool; see [`csv_sql_inference::cli`].

use std::process::ExitCode;

fn main() -> ExitCode {
    ExitCode::from(csv_sql_inference::cli::run(std::env::args_os()))
}
