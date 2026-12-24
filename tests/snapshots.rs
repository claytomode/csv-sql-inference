//! Snapshot tests of generated output.
//!
//! Any change to the SQL or Python this crate generates shows up as a reviewable diff in
//! `tests/snapshots/`. After an intended change, run `cargo insta review` (or set
//! `INSTA_UPDATE=always`) to accept the new output.

use csv_sql_inference::{
    Dialect, InferenceOptions, Mode, PkStrategy, Schema, generate_sql, generate_sql_with,
    generate_sqlmodel, infer_schema_with,
};

const DIALECTS: [Dialect; 5] = [
    Dialect::Generic,
    Dialect::Postgres,
    Dialect::MySql,
    Dialect::Sqlite,
    Dialect::SqlServer,
];

const FIXTURES: [(&str, &str); 2] = [
    ("sample_data", include_str!("../sample_data.csv")),
    ("every_type", include_str!("fixtures/every_type.csv")),
];

fn schema(csv: &str, mode: Mode) -> Schema {
    let options = InferenceOptions::new()
        .with_mode(mode)
        .with_track_uniqueness(true);
    infer_schema_with(csv.as_bytes(), &options).expect("fixture parses")
}

fn mode_name(mode: Mode) -> String {
    format!("{mode:?}").to_lowercase()
}

#[test]
fn sql_for_every_dialect_and_mode() {
    for (fixture, csv) in FIXTURES {
        for mode in [Mode::Strict, Mode::Smart] {
            let schema = schema(csv, mode);
            for dialect in DIALECTS {
                insta::assert_snapshot!(
                    format!("sql__{fixture}__{}__{dialect}", mode_name(mode)),
                    generate_sql(fixture, &schema, dialect)
                );
            }
        }
    }
}

#[test]
fn sql_with_primary_keys() {
    let schema = schema(include_str!("fixtures/every_type.csv"), Mode::Strict);
    for dialect in DIALECTS {
        insta::assert_snapshot!(
            format!("sql_pk_existing__{dialect}"),
            generate_sql_with(
                "every_type",
                &schema,
                dialect,
                &PkStrategy::ExistingColumn("id".into())
            )
            .unwrap()
        );
        insta::assert_snapshot!(
            format!("sql_pk_created__{dialect}"),
            generate_sql_with(
                "every_type",
                &schema,
                dialect,
                &PkStrategy::CreateColumn("row_id".into())
            )
            .unwrap()
        );
    }
}

#[test]
fn sqlmodel_for_every_mode_and_key() {
    for (fixture, csv) in FIXTURES {
        for mode in [Mode::Strict, Mode::Smart] {
            let schema = schema(csv, mode);
            let first = schema.columns[0].name.clone();
            for (key, pk) in [
                ("no_pk", PkStrategy::None),
                ("existing_pk", PkStrategy::ExistingColumn(first)),
                ("created_pk", PkStrategy::CreateColumn("row_id".into())),
            ] {
                insta::assert_snapshot!(
                    format!("sqlmodel__{fixture}__{}__{key}", mode_name(mode)),
                    generate_sqlmodel(fixture, &schema, &pk).unwrap()
                );
            }
        }
    }
}
