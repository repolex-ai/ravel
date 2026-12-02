//! Print the spectral-spo findings for a file of turns, one JSON object per
//! line, for comparing with the reference implementation.
//!
//!     cargo run --release --example topology_rows -- turns.json [gliner] > rows.jsonl

use ravel::topology::{
    extract_pattern, filter_and_classify, finding_rows, permutation_gate, run_trajectory,
    summarize_by_author, turns_from_json,
};

fn main() -> anyhow::Result<()> {
    let path = std::env::args()
        .nth(1)
        .ok_or_else(|| anyhow::anyhow!("usage: topology_rows <turns.json>"))?;
    let turns = filter_and_classify(&turns_from_json(&std::fs::read_to_string(path)?)?, None);
    let found: Vec<_> = match std::env::args().nth(2).as_deref() {
        Some("gliner") => {
            ravel::topology::extract_with_model(ravel::topology::DEFAULT_IRIS_URL, &turns)?
        }
        _ => turns.iter().map(|t| extract_pattern(&t.text)).collect(),
    };
    let trajectory = run_trajectory(&turns, &found, true);
    for row in finding_rows(&trajectory)? {
        println!("{row}");
    }
    eprintln!(
        "permutation gate: {}",
        permutation_gate(&turns, &found, &trajectory, 5, 42)
    );
    for (author, s) in summarize_by_author(&trajectory) {
        eprintln!("{author}: {s:?}");
    }
    Ok(())
}
