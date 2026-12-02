//! Measure one conversation in a soul folder directly, without raveld.
//! For trying the extractor on a copy of a store.
//!
//!     cargo run --release --example topology_measure -- <soul-folder> <conversation-id | latest> [gliner]

fn main() -> anyhow::Result<()> {
    let args: Vec<String> = std::env::args().collect();
    use ravel::topology_store::MentionFinder;
    let (repo, conversation, finder) = match args.as_slice() {
        [_, repo, conversation] => (repo, conversation, MentionFinder::Pattern),
        [_, repo, conversation, g] if g == "gliner" => (
            repo,
            conversation,
            MentionFinder::Gliner(ravel::topology::DEFAULT_IRIS_URL.to_string()),
        ),
        _ => anyhow::bail!(
            "usage: topology_measure <soul-folder> <conversation-id | latest> [gliner]"
        ),
    };
    let v = ravel::topology_store::measure_conversation(
        std::path::Path::new(repo),
        conversation,
        &finder,
    )?;
    println!("{}", serde_json::to_string_pretty(&v)?);
    Ok(())
}
