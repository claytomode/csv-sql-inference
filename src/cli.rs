//! The `csv-sql-inference` command-line tool, as a library function.
//!
//! [`run`] is what the `csv-sql-inference` binary runs, and what the Python package's
//! `csv-sql-inference` command calls. Needs the `cli` feature (on by default).

use std::ffi::OsString;
use std::fs::File;
use std::io::{self, BufReader, BufWriter, Read, Write};
use std::path::{Path, PathBuf};

use crate::{
    DateOrder, DecimalMark, Dialect, InferenceOptions, Mode, PkStrategy, Schema, generate_sql_with,
    generate_sqlmodel, infer_schema_with,
};
use anyhow::{Context, Result};
use clap::{Parser, ValueEnum};

/// Infer SQL column types from a CSV file and print a CREATE TABLE statement or SQLModel class.
#[derive(Parser, Debug)]
#[command(name = "csv-sql-inference", author, version, about, long_about = None)]
// Command-line flags are naturally booleans.
#[allow(clippy::struct_excessive_bools)]
struct Cli {
    /// Path to the CSV file, or `-` to read from standard input.
    file: PathBuf,

    /// Output format.
    #[arg(short, long, value_enum, default_value_t = Format::Sql)]
    format: Format,

    /// Shorthand for `--format python`.
    #[arg(long, conflicts_with = "format", hide = true)]
    python: bool,

    /// SQL dialect used for `--format sql`.
    #[arg(short, long, value_enum, default_value_t = DialectArg::Generic)]
    dialect: DialectArg,

    /// Table name. Defaults to the file name without its extension.
    #[arg(short, long)]
    table_name: Option<String>,

    /// Field delimiter (a single byte; use `\t` for tab). Defaults to tab for `.tsv` files
    /// and `,` otherwise.
    #[arg(long, value_parser = parse_delimiter)]
    delimiter: Option<u8>,

    /// Treat this value as NULL, in addition to empty fields and the default null values.
    /// May be repeated.
    #[arg(long = "null", value_name = "VALUE")]
    null_values: Vec<String>,

    /// Don't treat NULL, null, Null, N/A, n/a, #N/A, NaN and nan as NULL; only empty fields
    /// and `--null` values are.
    #[arg(long)]
    no_default_nulls: bool,

    /// Order of the day and month in dates such as 01/02/2024 when every date in a column could
    /// be read either way.
    #[arg(long, value_enum, default_value_t = DateOrderArg::Mdy)]
    date_order: DateOrderArg,

    /// Read numbers such as 1,234 with a decimal comma (1.234) rather than a decimal point
    /// (1234) when every number in a column could be read either way. Numbers that can only be
    /// read one way, such as 1.234,50 or 1,234.50, are read that way regardless.
    #[arg(long)]
    decimal_comma: bool,

    /// Don't keep numeric columns as text because of their names. By default, columns whose
    /// names suggest codes, such as zip, postcode, phone or iban, are kept as text even when
    /// every value is a number.
    #[arg(long)]
    no_name_hints: bool,

    /// Don't print notes: why columns got unexpected types, that only part of the input was
    /// read, or which column was picked as the primary key.
    #[arg(short, long)]
    quiet: bool,

    /// Trim leading and trailing whitespace from fields before inference.
    #[arg(long)]
    trim: bool,

    /// `strict`: the tightest types that fit the sample. `smart`: headroom for future rows
    /// (longer strings, wider decimals, BIGINT near the 32-bit limit, all columns nullable).
    #[arg(short, long, value_enum, default_value_t = ModeArg::Strict)]
    mode: ModeArg,

    /// Infer FLOAT instead of exact DECIMAL(p,s) for non-integer numbers.
    #[arg(long)]
    float: bool,

    /// Read only the first N data rows. Faster on huge files; later rows may not fit.
    #[arg(long, value_name = "N")]
    max_rows: Option<u64>,

    /// Existing column to use as the primary key, or `auto` to pick a column that is unique and
    /// never empty (preferring names like `id` and `order_id`).
    #[arg(long, group = "pk")]
    pk_column: Option<String>,

    /// Name of a new auto-incrementing integer primary key column to add.
    #[arg(long, group = "pk")]
    pk_create: Option<String>,

    /// Write output to this file instead of standard output.
    #[arg(short, long)]
    output: Option<PathBuf>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
enum Format {
    /// SQL `CREATE TABLE` statement.
    Sql,
    /// Python SQLModel class.
    Python,
}

#[derive(Clone, Copy, Debug, ValueEnum)]
enum ModeArg {
    /// Tightest types that fit every value in the sample.
    Strict,
    /// Types with headroom so future rows still fit.
    Smart,
}

impl From<ModeArg> for Mode {
    fn from(arg: ModeArg) -> Self {
        match arg {
            ModeArg::Strict => Self::Strict,
            ModeArg::Smart => Self::Smart,
        }
    }
}

#[derive(Clone, Copy, Debug, ValueEnum)]
enum DateOrderArg {
    /// Month first (12/31/2024).
    Mdy,
    /// Day first (31/12/2024).
    Dmy,
}

impl From<DateOrderArg> for DateOrder {
    fn from(arg: DateOrderArg) -> Self {
        match arg {
            DateOrderArg::Mdy => Self::MonthFirst,
            DateOrderArg::Dmy => Self::DayFirst,
        }
    }
}

#[derive(Clone, Copy, Debug, ValueEnum)]
enum DialectArg {
    Generic,
    Postgres,
    Mysql,
    Sqlite,
    Sqlserver,
}

impl From<DialectArg> for Dialect {
    fn from(arg: DialectArg) -> Self {
        match arg {
            DialectArg::Generic => Self::Generic,
            DialectArg::Postgres => Self::Postgres,
            DialectArg::Mysql => Self::MySql,
            DialectArg::Sqlite => Self::Sqlite,
            DialectArg::Sqlserver => Self::SqlServer,
        }
    }
}

fn parse_delimiter(s: &str) -> Result<u8, String> {
    match s {
        "\\t" | "tab" => Ok(b'\t'),
        _ => match s.as_bytes() {
            [b] => Ok(*b),
            _ => Err("delimiter must be a single ASCII character".into()),
        },
    }
}

fn is_stdin(path: &Path) -> bool {
    path.as_os_str() == "-"
}

/// Prints notes about unexpected column types and about sampling to stderr, unless `quiet`.
fn print_notes(schema: &Schema, quiet: bool) {
    if quiet {
        return;
    }
    for column in &schema.columns {
        if let Some(note) = &column.note {
            eprintln!(
                "note: column {:?} is {}: {note}",
                column.name, column.sql_type
            );
        }
    }
    if schema.sampled {
        eprintln!(
            "note: inferred from the first {} rows only; later rows may not fit (try --mode smart)",
            schema.row_count
        );
    }
}

fn execute(cli: Cli) -> Result<()> {
    let format = if cli.python {
        Format::Python
    } else {
        cli.format
    };

    let is_tsv = cli
        .file
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("tsv"));
    let options = InferenceOptions::new()
        .with_delimiter(cli.delimiter.unwrap_or(if is_tsv { b'\t' } else { b',' }))
        .with_trim(cli.trim)
        .with_mode(cli.mode.into())
        .with_prefer_float(cli.float)
        .with_null_values(cli.null_values)
        .with_default_null_values(!cli.no_default_nulls)
        .with_date_order(cli.date_order.into())
        .with_decimal_mark(if cli.decimal_comma {
            DecimalMark::Comma
        } else {
            DecimalMark::Point
        })
        .with_name_hints(!cli.no_name_hints)
        .with_max_rows(cli.max_rows)
        // Uniqueness is only needed to pick a key (`--pk-column auto`) or to suggest one in the
        // Python output's TODO comment.
        .with_track_uniqueness(
            cli.pk_column
                .as_deref()
                .is_some_and(|c| c.eq_ignore_ascii_case("auto"))
                || (matches!(format, Format::Python)
                    && cli.pk_column.is_none()
                    && cli.pk_create.is_none()),
        );

    let (input, source): (Box<dyn Read>, String) = if is_stdin(&cli.file) {
        (Box::new(io::stdin().lock()), "standard input".into())
    } else {
        let file = File::open(&cli.file)
            .with_context(|| format!("failed to open {}", cli.file.display()))?;
        (Box::new(file), cli.file.display().to_string())
    };
    let schema = infer_schema_with(BufReader::with_capacity(1 << 16, input), &options)
        .with_context(|| format!("failed to infer schema from {source}"))?;
    print_notes(&schema, cli.quiet);

    let table_name = match cli.table_name {
        Some(name) => name,
        None if is_stdin(&cli.file) => "my_table".to_owned(),
        None => cli
            .file
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "my_table".to_owned()),
    };

    let pk = match (cli.pk_column, cli.pk_create) {
        // `auto` picks a column, unless a column is literally named "auto".
        (Some(col), _) if col.eq_ignore_ascii_case("auto") && schema.column(&col).is_none() => {
            if let Some(suggested) = schema.suggested_primary_key() {
                let scope = if schema.sampled {
                    " in the rows read"
                } else {
                    ""
                };
                if !cli.quiet {
                    eprintln!(
                        "note: using {:?} as the primary key (unique and never empty{scope})",
                        suggested.name
                    );
                }
                PkStrategy::ExistingColumn(suggested.name.clone())
            } else {
                eprintln!(
                    "warning: no column is unique and never empty; generating without a primary key"
                );
                PkStrategy::None
            }
        }
        (Some(col), _) => PkStrategy::ExistingColumn(col),
        (_, Some(col)) => PkStrategy::CreateColumn(col),
        _ => PkStrategy::None,
    };

    let rendered = match format {
        Format::Sql => generate_sql_with(&table_name, &schema, cli.dialect.into(), &pk)?,
        Format::Python => generate_sqlmodel(&table_name, &schema, &pk)?,
    };

    if let Some(path) = cli.output {
        return std::fs::write(&path, rendered)
            .with_context(|| format!("failed to write {}", path.display()));
    }
    let mut out = BufWriter::new(io::stdout().lock());
    match out
        .write_all(rendered.as_bytes())
        .and_then(|()| out.flush())
    {
        // Exiting quietly when piped into e.g. `head` is the conventional behaviour.
        Err(e) if e.kind() == io::ErrorKind::BrokenPipe => Ok(()),
        result => result.context("failed to write to standard output"),
    }
}

/// Runs the command-line tool with `args`, whose first item is the program name (as in
/// [`std::env::args_os`]), and returns its exit status: 0 on success (including `--help` and
/// `--version`), 1 on an error, 2 for invalid arguments.
///
/// It reads and writes the process's standard input, output and error, like the binary.
pub fn run<I, T>(args: I) -> u8
where
    I: IntoIterator<Item = T>,
    T: Into<OsString> + Clone,
{
    let cli = match Cli::try_parse_from(args) {
        Ok(cli) => cli,
        Err(err) => {
            // `--help` and `--version` arrive here too; they print to stdout and succeed.
            let _ = err.print();
            return u8::try_from(err.exit_code()).unwrap_or(2);
        }
    };
    match execute(cli) {
        Ok(()) => 0,
        Err(err) => {
            eprintln!("error: {err:#}");
            1
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::CommandFactory;

    #[test]
    fn cli_definition_is_valid() {
        Cli::command().debug_assert();
    }

    #[test]
    fn help_lists_the_default_null_values() {
        let help = Cli::command().render_long_help().to_string();
        for value in crate::DEFAULT_NULL_VALUES {
            assert!(help.contains(value), "--help does not mention {value}");
        }
    }

    #[test]
    fn exit_statuses() {
        assert_eq!(run(["csv-sql-inference", "--version"]), 0);
        assert_eq!(run(["csv-sql-inference", "--no-such-flag"]), 2);
        assert_eq!(run(["csv-sql-inference", "/no/such/file.csv"]), 1);
    }

    #[test]
    fn delimiters() {
        assert_eq!(parse_delimiter(";"), Ok(b';'));
        assert_eq!(parse_delimiter("\\t"), Ok(b'\t'));
        assert!(parse_delimiter(",,").is_err());
        assert!(parse_delimiter("é").is_err());
    }
}
