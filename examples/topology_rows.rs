//! Print the spectral-spo findings for a file of turns, one JSON object per
//! line, for comparing with the reference implementation.
//!
//!     cargo run --release --example topology_rows -- turns.json > rows.jsonl

use ravel::topology::{extract_pattern, finding_rows, run_trajectory, turns_from_json};

fn main() -> anyhow::Result<()> {
    let path = std::env::args().nth(1).ok_or_else(|| anyhow::anyhow!("usage: topology_rows <turns.json>"))?;
    let turns = turns_from_json(&std::fs::read_to_string(path)?)?;
    let found: Vec<_> = turns.iter().map(|t| extract_pattern(&t.text)).collect();
    for row in finding_rows(&run_trajectory(&turns, &found, true))? {
        println!("{row}");
    }
    Ok(())
}
