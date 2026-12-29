//! The README shows real code: every `rust` block in this crate's `README.md` is, byte for byte, one of the crate's
//! `examples/*.rs`, which `cargo test` builds and runs.
#![forbid(unsafe_code)]
#![allow(clippy::disallowed_methods, clippy::disallowed_types)]

use std::path::Path;

fn rust_blocks(md: &str) -> Result<Vec<String>, String> {
    let mut out = Vec::new();
    let mut cur: Option<String> = None;
    for (n, line) in md.lines().enumerate() {
        let fence = line.trim_end();
        match cur.as_mut() {
            None if fence == "```rust" => cur = Some(String::new()),
            None if fence.starts_with("```rust")
                || fence.starts_with("```rs")
                || (fence.starts_with("```") && fence.contains("no_run")) =>
            {
                return Err(format!("line {}: an unchecked Rust fence `{fence}`", n + 1));
            }
            None => {}
            Some(_) if fence == "```" => out.extend(cur.take()),
            Some(b) => {
                b.push_str(line);
                b.push('\n');
            }
        }
    }
    match cur {
        Some(_) => Err("an unclosed rust block".into()),
        None => Ok(out),
    }
}

fn examples(dir: &Path) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for e in std::fs::read_dir(dir.join("examples")).expect("the crate's examples/ folder") {
        let p = e.expect("a folder entry").path();
        if p.extension().is_some_and(|x| x == "rs") {
            let name = p
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned();
            out.push((name, std::fs::read_to_string(&p).expect("an example")));
        }
    }
    out
}

#[test]
fn every_rust_block_in_the_readme_is_one_of_the_examples() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let readme = std::fs::read_to_string(dir.join("README.md")).expect("the crate's README.md");
    assert!(
        readme.starts_with("![")
            && readme
                .lines()
                .next()
                .is_some_and(|l| l.contains("](../../docs/images/")),
        "README.md does not start with the repository's image"
    );
    let blocks = rust_blocks(&readme).unwrap_or_else(|e| panic!("README.md: {e}"));
    assert!(!blocks.is_empty(), "README.md has no rust quick start");
    let examples = examples(dir);
    for (i, b) in blocks.iter().enumerate() {
        assert!(
            examples.iter().any(|(_, e)| e == b),
            "README.md's rust block {} is none of examples/{:?} byte for byte",
            i + 1,
            examples.iter().map(|(n, _)| n.as_str()).collect::<Vec<_>>()
        );
    }
}
