//! Checks that splitting a column between parallel workers never changes the inferred type.

#![no_main]

use csv_sql_inference::{ColumnInferrer, Mode};
use libfuzzer_sys::fuzz_target;

fn observe_all(values: &[Option<String>]) -> ColumnInferrer {
    let mut inferrer = ColumnInferrer::new();
    for value in values {
        match value {
            Some(v) if !v.is_empty() => inferrer.observe(v),
            _ => inferrer.observe_null(),
        }
    }
    inferrer
}

fuzz_target!(|input: (Vec<Option<String>>, usize)| {
    let (values, split) = input;
    let at = split % (values.len() + 1);
    let whole = observe_all(&values);
    let merged = observe_all(&values[..at]).merge(&observe_all(&values[at..]));
    assert_eq!(merged, whole);
    for mode in [Mode::Strict, Mode::Smart] {
        assert_eq!(merged.finish_with(mode), whole.finish_with(mode));
    }
});
