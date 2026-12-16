//! Command-line interface for `csv_sql_inference`.

use std::fs::File;
use std::io::{self, BufReader, BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use anyhow::{Context, Result, bail};
use clap::{Parser, ValueEnum};
use csv_sql_inference::{
    Dialect, InferenceOptions, Mode, PkStrategy, generate_sql, generate_sqlmodel, infer_schema_with,
};

/// Infer SQL column types from a CSV file and print a CREATE TABLE statement or SQLModel class.
#[derive(Parser, Debug)]
#[command(author, version, about, long_about = None)]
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

    /// Treat this value as NULL, in addition to empty fields. May be repeated.
    #[arg(long = "null", value_name = "VALUE")]
    null_values: Vec<String>,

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

    /// Existing column to use as the primary key (Python output only).
    #[arg(long, group = "pk")]
    pk_column: Option<String>,

    /// Name of a new auto-generated integer primary key (Python output only).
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

fn run(cli: Cli) -> Result<()> {
    let format = if cli.python {
        Format::Python
    } else {
        cli.format
    };
    if format != Format::Python && (cli.pk_column.is_some() || cli.pk_create.is_some()) {
        bail!("--pk-column and --pk-create can only be used with --format python");
    }

    let is_tsv = cli
        .file
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("tsv"));
    let options = InferenceOptions {
        delimiter: cli.delimiter.unwrap_or(if is_tsv { b'\t' } else { b',' }),
        trim: cli.trim,
        mode: cli.mode.into(),
        prefer_float: cli.float,
        null_values: cli.null_values,
        ..InferenceOptions::default()
    };

    let (input, source): (Box<dyn Read>, String) = if is_stdin(&cli.file) {
        (Box::new(io::stdin().lock()), "standard input".into())
    } else {
        let file = File::open(&cli.file)
            .with_context(|| format!("failed to open {}", cli.file.display()))?;
        (Box::new(file), cli.file.display().to_string())
    };
    let schema = infer_schema_with(BufReader::with_capacity(1 << 16, input), &options)
        .with_context(|| format!("failed to infer schema from {source}"))?;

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

    let rendered = match format {
        Format::Sql => generate_sql(&table_name, &schema, cli.dialect.into()),
        Format::Python => {
            let pk = match (cli.pk_column, cli.pk_create) {
                (Some(col), _) => PkStrategy::ExistingColumn(col),
                (_, Some(col)) => PkStrategy::CreateColumn(col),
                _ => PkStrategy::None,
            };
            generate_sqlmodel(&table_name, &schema, &pk)?
        }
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

fn main() -> ExitCode {
    match run(Cli::parse()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("error: {err:#}");
            ExitCode::FAILURE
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
    fn delimiters() {
        assert_eq!(parse_delimiter(";"), Ok(b';'));
        assert_eq!(parse_delimiter("\\t"), Ok(b'\t'));
        assert!(parse_delimiter(",,").is_err());
        assert!(parse_delimiter("é").is_err());
    }
}
