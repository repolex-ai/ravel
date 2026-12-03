//! Read one view of a conversation's stored findings from a soul folder
//! directly, without raveld, and say how many rows came back and how long
//! it took. For checking a view against a copy of a large store.
//!
//!     cargo run --release --example topology_view -- <soul-folder> <conversation-id> <turns|mentions|relations|status> [<from-turn> <turns>]

use ravel::topology_store::{view_rows, TopologyQuery, Window};

fn main() -> anyhow::Result<()> {
    let args: Vec<String> = std::env::args().collect();
    let usage = "usage: topology_view <soul-folder> <conversation-id> <view> [<from-turn> <turns>]";
    let (repo, conversation, which, window) = match args.as_slice() {
        [_, repo, conversation, which] => (repo, conversation, which, None),
        [_, repo, conversation, which, from, count] => (
            repo,
            conversation,
            which,
            Some(Window {
                from_turn: from.parse()?,
                turns: count.parse()?,
            }),
        ),
        _ => anyhow::bail!(usage),
    };
    let query = TopologyQuery::named(which).ok_or_else(|| anyhow::anyhow!(usage))?;
    let repo = std::path::Path::new(repo);
    let store = ravel::graph::open(repo.join(ravel::sync::STORE_SUBDIR))?;
    let names = ravel::names::Names::for_soul(repo)?;
    let began = std::time::Instant::now();
    let rows = view_rows(&store, &names, conversation, query, window)?;
    eprintln!(
        "{} rows in {:.2} s",
        rows.len(),
        began.elapsed().as_secs_f64()
    );
    if let Some(first) = rows.first() {
        println!("{}", serde_json::to_string_pretty(first)?);
    }
    Ok(())
}
