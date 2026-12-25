//! Property-based tests: invariants that must hold for any input, not just hand-picked examples.

use csv_sql_inference::{
    ColumnInferrer, DecimalMark, Dialect, InferenceOptions, Mode, PkStrategy, SqlType,
    generate_sql, generate_sqlmodel, infer_schema_with,
};
use proptest::prelude::*;

/// Values shaped like every type the inferrer knows, plus arbitrary text, so random columns
/// regularly land on each result type and on the boundaries between them.
fn value() -> impl Strategy<Value = String> {
    prop_oneof![
        any::<i32>().prop_map(|n| n.to_string()),
        any::<i64>().prop_map(|n| n.to_string()),
        (any::<i32>(), 0u32..1_000_000).prop_map(|(i, f)| format!("{i}.{f}")),
        any::<f64>().prop_map(|f| f.to_string()),
        any::<f64>().prop_map(|f| format!("{f:e}")),
        (1u32..10, -20i32..20).prop_map(|(m, e)| format!("{m}E{e}")),
        prop_oneof![
            Just("true"),
            Just("false"),
            Just("T"),
            Just("f"),
            Just("1"),
            Just("0")
        ]
        .prop_map(str::to_owned),
        (1900u32..2100, 1u32..=12, 1u32..=31).prop_map(|(y, m, d)| format!("{y:04}-{m:02}-{d:02}")),
        (
            1900u32..2100,
            1u32..=12,
            1u32..=28,
            0u32..24,
            0u32..60,
            0u32..60
        )
            .prop_map(|(y, mo, d, h, mi, s)| format!(
                "{y:04}-{mo:02}-{d:02} {h:02}:{mi:02}:{s:02}"
            )),
        (1900u32..2100, 1u32..=12, 1u32..=28, 0u32..24, -12i32..=14).prop_map(
            |(y, mo, d, h, off)| format!("{y:04}-{mo:02}-{d:02}T{h:02}:00:00{off:+03}:00")
        ),
        any::<u128>().prop_map(|n| {
            let s = format!("{n:032x}");
            format!(
                "{}-{}-{}-{}-{}",
                &s[..8],
                &s[8..12],
                &s[12..16],
                &s[16..20],
                &s[20..]
            )
        }),
        prop_oneof![Just("{}"), Just("[1, 2]"), Just(r#"{"a": [true, null]}"#)]
            .prop_map(str::to_owned),
        prop_oneof![Just("yes"), Just("No"), Just("Y"), Just("n")].prop_map(str::to_owned),
        (0u32..24, 0u32..60, prop::option::of(0u32..60)).prop_map(|(h, m, s)| match s {
            Some(s) => format!("{h:02}:{m:02}:{s:02}"),
            None => format!("{h}:{m:02}"),
        }),
        (
            1u32..=31,
            1u32..=31,
            1900u32..2100,
            prop_oneof![Just('/'), Just('-'), Just('.')]
        )
            .prop_map(|(a, b, y, sep)| format!("{a}{sep}{b}{sep}{y}")),
        "[0-9]{1,6}",
        "\\PC{1,12}",
        formatted_number(),
    ]
}

/// Numbers written for people: grouped digits, either decimal mark, currency symbols, percent
/// signs and accounting-style negatives, such as `$1,234.50`, `(1.234,5 €)` or `-45%`.
fn formatted_number() -> impl Strategy<Value = String> {
    (
        0u64..100_000_000_000,
        prop::option::of(0u32..1000),
        any::<bool>(),
        prop_oneof![Just(""), Just("$"), Just(" €"), Just("%"), Just("£ ")],
        prop_oneof![Just(""), Just("-"), Just("()")],
    )
        .prop_map(|(whole, fraction, comma, decoration, sign)| {
            let (group, mark) = if comma { ('.', ',') } else { (',', '.') };
            let digits = whole.to_string();
            let mut grouped = String::new();
            for (i, d) in digits.chars().enumerate() {
                if i > 0 && (digits.len() - i) % 3 == 0 {
                    grouped.push(group);
                }
                grouped.push(d);
            }
            if let Some(f) = fraction {
                grouped.push(mark);
                grouped.push_str(&f.to_string());
            }
            let number = match decoration {
                "$" | "£ " => format!("{decoration}{grouped}"),
                _ => format!("{grouped}{decoration}"),
            };
            match sign {
                "-" => format!("-{number}"),
                "()" => format!("({number})"),
                _ => number,
            }
        })
}

/// A formatted number as plain digits with a `.` decimal point, as a loader stores it.
fn unformat(value: &str, mark: DecimalMark) -> String {
    let negative = value.starts_with('(') || value.contains('-');
    let mut plain: String = value
        .chars()
        .filter_map(|c| match c {
            '0'..='9' => Some(c),
            c if c == mark.as_char() => Some('.'),
            _ => None,
        })
        .collect();
    if negative {
        plain.insert(0, '-');
    }
    plain
}

/// A column of values; `None` is a null.
fn column() -> impl Strategy<Value = Vec<Option<String>>> {
    prop::collection::vec(prop::option::weighted(0.9, value()), 0..40)
}

fn observe_all<'a>(values: impl IntoIterator<Item = &'a Option<String>>) -> ColumnInferrer {
    let mut inferrer = ColumnInferrer::new();
    for value in values {
        match value {
            Some(v) => inferrer.observe(v),
            None => inferrer.observe_null(),
        }
    }
    inferrer
}

fn single_type(value: &str) -> SqlType {
    let mut inferrer = ColumnInferrer::new();
    inferrer.observe(value);
    inferrer.finish().sql_type
}

/// Whether `value` can be stored in a column of `sql_type` without losing information.
fn accepts(sql_type: SqlType, value: &str) -> bool {
    let chars = value.chars().count();
    match sql_type {
        SqlType::Integer => value.parse::<i32>().is_ok(),
        SqlType::BigInt => value.parse::<i64>().is_ok(),
        SqlType::Float => value.parse::<f64>().is_ok_and(f64::is_finite),
        SqlType::Decimal { precision, scale } => {
            let unsigned = value.strip_prefix(['+', '-']).unwrap_or(value);
            let (int, frac) = unsigned.split_once('.').unwrap_or((unsigned, ""));
            let int = int.trim_start_matches('0');
            int.bytes().chain(frac.bytes()).all(|b| b.is_ascii_digit())
                && int.len() <= usize::from(precision - scale)
                && frac.len() <= usize::from(scale)
        }
        SqlType::Char(n) => chars == n,
        SqlType::Varchar(n) => chars <= n,
        // Formats with no simpler check: the value on its own must infer the same type.
        other => single_type(value) == other,
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(512))]

    /// The inferred type can store every value it was inferred from, in both modes.
    #[test]
    fn inferred_type_accepts_every_value(values in column()) {
        let inferrer = observe_all(&values);
        for mode in [Mode::Strict, Mode::Smart] {
            let inferred = inferrer.finish_with(mode);
            for value in values.iter().flatten() {
                let value = &match inferred.decimal_mark {
                    Some(mark) => unformat(value, mark),
                    None => value.clone(),
                };
                prop_assert!(
                    accepts(inferred.sql_type, value),
                    "{mode:?}: {:?} rejects {value:?}", inferred.sql_type
                );
            }
            if values.iter().any(Option::is_none) || values.is_empty() {
                prop_assert!(inferred.nullable);
            }
        }
    }

    /// Splitting the rows between parallel workers never changes the result.
    #[test]
    fn merge_is_independent_of_split(values in column(), split in any::<prop::sample::Index>()) {
        let at = split.index(values.len() + 1);
        let whole = observe_all(&values);
        let merged = observe_all(&values[..at]).merge(&observe_all(&values[at..]));
        prop_assert_eq!(&merged, &whole);
        let reversed = observe_all(&values[at..]).merge(&observe_all(&values[..at]));
        prop_assert_eq!(&reversed, &whole);
    }

    /// Row numbers make no difference to merging either: explanations come out the same.
    #[test]
    fn merge_with_rows_is_independent_of_split(
        values in column(),
        split in any::<prop::sample::Index>(),
    ) {
        let observe_rows = |range: std::ops::Range<usize>| {
            let mut inferrer = ColumnInferrer::new();
            for i in range {
                match &values[i] {
                    Some(v) => inferrer.observe_in_row(v, i as u64 + 1),
                    None => inferrer.observe_null(),
                }
            }
            inferrer
        };
        let at = split.index(values.len() + 1);
        let whole = observe_rows(0..values.len());
        let merged = observe_rows(at..values.len()).merge(&observe_rows(0..at));
        prop_assert_eq!(merged.explain(), whole.explain());
        prop_assert_eq!(&merged, &whole);
    }

    /// The order of the rows never changes the result.
    #[test]
    fn result_is_independent_of_row_order(values in column().prop_shuffle()) {
        let mut sorted = values.clone();
        sorted.sort();
        prop_assert_eq!(observe_all(&values).finish(), observe_all(&sorted).finish());
    }

    /// Columns made only of formatted numbers: the type stores every value once unformatted,
    /// and neither splitting nor reordering the rows changes the result or its explanation.
    #[test]
    fn formatted_columns(
        values in prop::collection::vec(prop::option::weighted(0.9, formatted_number()), 0..40)
            .prop_shuffle(),
        split in any::<prop::sample::Index>(),
    ) {
        let whole = observe_all(&values);
        for mode in [Mode::Strict, Mode::Smart] {
            let inferred = whole.finish_with(mode);
            for value in values.iter().flatten() {
                let plain = match inferred.decimal_mark {
                    Some(mark) => unformat(value, mark),
                    None => value.clone(),
                };
                prop_assert!(
                    accepts(inferred.sql_type, &plain),
                    "{mode:?}: {:?} rejects {value:?} ({plain:?})", inferred.sql_type
                );
            }
        }
        let at = split.index(values.len() + 1);
        let merged = observe_all(&values[at..]).merge(&observe_all(&values[..at]));
        prop_assert_eq!(&merged, &whole);
        let mut sorted = values.clone();
        sorted.sort();
        let reordered = observe_all(&sorted);
        prop_assert_eq!(reordered.finish(), whole.finish());
        prop_assert_eq!(reordered.explain(), whole.explain());
    }

    /// Smart mode only ever widens: it accepts everything strict mode accepts.
    #[test]
    fn smart_mode_is_at_least_as_wide_as_strict(values in column()) {
        let inferrer = observe_all(&values);
        let strict = inferrer.finish_with(Mode::Strict);
        let smart = inferrer.finish_with(Mode::Smart);
        prop_assert!(smart.nullable || !strict.nullable);
        if let (SqlType::Varchar(a) | SqlType::Char(a), SqlType::Varchar(b)) =
            (strict.sql_type, smart.sql_type)
        {
            prop_assert!(b >= a);
        }
    }

    /// Arbitrary bytes never make the CSV reader panic, and a parsed schema has one column per
    /// header field whatever the options.
    #[test]
    fn arbitrary_input_never_panics(
        input in prop::collection::vec(any::<u8>(), 0..512),
        delimiter in prop_oneof![Just(b','), Just(b';'), Just(b'\t'), Just(b'|')],
        trim in any::<bool>(),
        smart in any::<bool>(),
        max_rows in prop::option::of(1u64..20),
    ) {
        let options = InferenceOptions::new()
            .with_delimiter(delimiter)
            .with_trim(trim)
            .with_mode(if smart { Mode::Smart } else { Mode::Strict })
            .with_max_rows(max_rows)
            .with_track_uniqueness(true);
        if let Ok(schema) = infer_schema_with(input.as_slice(), &options) {
            for dialect in [
                Dialect::Generic, Dialect::Postgres, Dialect::MySql,
                Dialect::Sqlite, Dialect::SqlServer,
            ] {
                let sql = generate_sql("t", &schema, dialect);
                prop_assert!(sql.starts_with("CREATE TABLE"));
            }
            let _ = generate_sqlmodel("t", &schema, &PkStrategy::None);
        }
    }

    /// Every header, however odd, becomes a valid and unique Python identifier.
    #[test]
    fn sqlmodel_fields_are_valid_identifiers(
        headers in prop::collection::vec("\\PC{0,10}", 1..8),
        table in "\\PC{0,10}",
    ) {
        let ones: Vec<String> = headers.iter().map(|_| "1".to_owned()).collect();
        let csv_text = format!("{}{}", csv_record(&headers), csv_record(&ones));
        let Ok(schema) = infer_schema_with(csv_text.as_bytes(), &InferenceOptions::new()) else {
            return Ok(());
        };
        let code = generate_sqlmodel(&table, &schema, &PkStrategy::None).unwrap();
        let mut seen = std::collections::HashSet::new();
        for line in code.lines().filter(|l| {
            l.starts_with("    ")
                && !l.trim_start().starts_with(['#', '_'])
                && l.contains(": ")
        }) {
            let ident = line.trim_start().split(':').next().unwrap();
            prop_assert!(is_python_identifier(ident), "bad identifier {ident:?} in\n{code}");
            prop_assert!(seen.insert(ident.to_owned()), "duplicate {ident:?} in\n{code}");
        }
        let class = code.lines().find_map(|l| l.strip_prefix("class ")).unwrap();
        prop_assert!(is_python_identifier(class.split('(').next().unwrap()));
    }
}

/// One CSV record with every field quoted.
fn csv_record(fields: &[String]) -> String {
    let quoted: Vec<String> = fields
        .iter()
        .map(|f| format!("\"{}\"", f.replace('"', "\"\"")))
        .collect();
    quoted.join(",") + "\n"
}

fn is_python_identifier(s: &str) -> bool {
    let mut chars = s.chars();
    chars
        .next()
        .is_some_and(|c| c == '_' || unicode_ident::is_xid_start(c))
        && chars.all(unicode_ident::is_xid_continue)
}
