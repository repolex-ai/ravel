//! Measure one conversation in a soul folder directly, without raveld.
//! For trying the extractor on a copy of a store.
//!
//!     cargo run --release --example topology_measure -- <soul-folder> <conversation-id | latest>

fn main() -> anyhow::Result<()> {
    let args: Vec<String> = std::env::args().collect();
    let [_, repo, conversation] = args.as_slice() else {
        anyhow::bail!("usage: topology_measure <soul-folder> <conversation-id | latest>");
    };
    let v = ravel::topology_store::measure_conversation(std::path::Path::new(repo), conversation)?;
    println!("{}", serde_json::to_string_pretty(&v)?);
    Ok(())
}
