//! A process that keeps its stores open: one handle per store, shared by its
//! writers and readers. Its own test binary, because the switch is for the
//! whole process.

use oxigraph::model::{GraphNameRef, Literal, NamedNode, Quad};
use std::path::Path;

fn log_files(dir: &Path) -> usize {
    std::fs::read_dir(dir)
        .unwrap()
        .filter_map(|e| e.ok())
        .filter(|e| e.file_name().to_string_lossy().starts_with("LOG"))
        .count()
}

#[test]
fn a_held_store_is_opened_once_and_read_through_the_same_handle() {
    let dir = std::env::temp_dir().join(format!("ravel-held-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    ravel::graph::keep_stores_open();

    let w = ravel::graph::open(&dir).unwrap();
    let logs = log_files(&dir);
    let s = NamedNode::new("https://example.org/s").unwrap();
    let p = NamedNode::new("https://example.org/p").unwrap();
    w.insert(&Quad::new(
        s.clone(),
        p.clone(),
        Literal::from("one"),
        GraphNameRef::DefaultGraph,
    ))
    .unwrap();

    // Many more opens, read-write and read-only: no new store, no new log,
    // and each sees what the first handle wrote.
    for _ in 0..20 {
        let again = ravel::graph::open(&dir).unwrap();
        let r = ravel::graph::open_read_only(&dir).unwrap();
        assert_eq!(again.len().unwrap(), 1);
        assert_eq!(r.len().unwrap(), 1);
    }
    assert_eq!(log_files(&dir), logs, "an open wrote a new info log");

    // Released, the folder is free: the next open is a fresh one that still
    // finds the data on disk.
    ravel::graph::flush_held_stores();
    drop(w);
    ravel::graph::release(&dir);
    let reopened = ravel::graph::open(&dir).unwrap();
    assert_eq!(reopened.len().unwrap(), 1);
    drop(reopened);
    ravel::graph::release(&dir);
    std::fs::remove_dir_all(&dir).unwrap();
}
