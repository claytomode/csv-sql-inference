//! Feeds arbitrary bytes through the whole pipeline: CSV parsing, inference and every generator.

#![no_main]

use csv_sql_inference::{
    Dialect, InferenceOptions, Mode, PkStrategy, generate_sql, generate_sql_with,
    generate_sqlmodel, infer_schema_with,
};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|input: &[u8]| {
    // The first byte picks the options, so the fuzzer explores them along with the data.
    let Some((&flags, data)) = input.split_first() else {
        return;
    };
    let options = InferenceOptions::new()
        .with_delimiter([b',', b';', b'\t', b'|'][usize::from(flags & 0b11)])
        .with_trim(flags & 0b100 != 0)
        .with_mode(if flags & 0b1000 != 0 {
            Mode::Smart
        } else {
            Mode::Strict
        })
        .with_prefer_float(flags & 0b1_0000 != 0)
        .with_track_uniqueness(flags & 0b10_0000 != 0)
        .with_max_rows((flags & 0b100_0000 != 0).then_some(3));
    let Ok(schema) = infer_schema_with(data, &options) else {
        return;
    };

    let first = schema.columns.first().map(|c| c.name.clone());
    for dialect in [
        Dialect::Generic,
        Dialect::Postgres,
        Dialect::MySql,
        Dialect::Sqlite,
        Dialect::SqlServer,
    ] {
        let sql = generate_sql("fuzz", &schema, dialect);
        assert!(sql.starts_with("CREATE TABLE"));
        let _ = generate_sql_with(
            "fuzz",
            &schema,
            dialect,
            &PkStrategy::CreateColumn("id".into()),
        );
        if let Some(name) = &first {
            let _ = generate_sql_with(
                "fuzz",
                &schema,
                dialect,
                &PkStrategy::ExistingColumn(name.clone()),
            );
        }
    }
    for pk in [PkStrategy::None, PkStrategy::CreateColumn("id".into())] {
        let _ = generate_sqlmodel("fuzz", &schema, &pk);
    }
    let _ = schema.suggested_primary_key();
});
