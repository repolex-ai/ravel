//! The spectral-spo extractor must reproduce the reference implementation's
//! output on the shared synthetic conversation, row for row.

use ravel::topology::{
    extract_pattern, filter_and_classify, finding_rows, permutation_gate, run_trajectory,
    summarize_by_author, turns_from_json,
};
use serde_json::Value;

/// Equal, allowing a number to differ by less than `tolerance`.
fn close(a: &Value, b: &Value, tolerance: f64) -> bool {
    match (a, b) {
        (Value::Number(x), Value::Number(y)) => {
            (x.as_f64().unwrap() - y.as_f64().unwrap()).abs() < tolerance
        }
        (Value::Object(x), Value::Object(y)) => {
            x.len() == y.len()
                && x.iter()
                    .all(|(k, v)| y.get(k).is_some_and(|w| close(v, w, tolerance)))
        }
        _ => a == b,
    }
}

#[test]
fn synthetic_conversation_matches_the_reference() {
    let raw = turns_from_json(include_str!(
        "fixtures/topology/synthetic_switch_turns.json"
    ))
    .unwrap();
    let turns = filter_and_classify(&raw, None);
    let found: Vec<_> = turns.iter().map(|t| extract_pattern(&t.text)).collect();
    let trajectory = run_trajectory(&turns, &found, true);
    let rows = finding_rows(&trajectory).unwrap();
    let expected: Vec<Value> = include_str!("fixtures/topology/synthetic_switch_expected.jsonl")
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    for (i, (got, want)) in rows.iter().zip(&expected).enumerate() {
        assert!(
            close(got, want, 1e-9),
            "row {} differs:\n  got  {got}\n  want {want}",
            i + 1
        );
    }
    assert_eq!(rows.len(), expected.len());

    assert_eq!(permutation_gate(&turns, &found, &trajectory, 5, 42), 12.29);
    let by_author = summarize_by_author(&trajectory);
    let after_switch = &by_author["guide-on-model-beta"];
    assert_eq!(
        (after_switch.pairs, after_switch.mean_human_delta_s),
        (2, 10.952)
    );
    // the peer turn after the first assistant turn breaks that pair
    assert_eq!(by_author["guide-on-model-alpha"].pairs, 1);
}
