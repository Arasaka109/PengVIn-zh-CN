use std::path::PathBuf;

#[path = "build/source.rs"]
mod source;

fn feed(state: &mut blake3::Hasher, name: &str, text: &str) {
    state.update(name.as_bytes()).update(&[0]);
    state.update(blake3::hash(source::code(text).as_bytes()).as_bytes());
}

fn paths(
    tokens: proc_macro2::TokenStream,
    text: &str,
    ranges: &mut Vec<(std::ops::Range<usize>, usize)>,
) {
    for token in tokens {
        let proc_macro2::TokenTree::Group(group) = token else {
            continue;
        };
        if group.delimiter() == proc_macro2::Delimiter::Brace {
            let range = group.span().byte_range();
            let body = text[range.clone()].strip_prefix('{').unwrap().trim_start();
            if let Some(start) = body.strip_prefix("crate::dependencies::record(") {
                let (index, _) = start.split_once(");").unwrap();
                ranges.push((range, index.parse().unwrap()));
                continue;
            }
        }
        paths(group.stream(), text, ranges);
    }
}

fn main() {
    let root = PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").unwrap());
    let src = root.join("src");
    println!("cargo:rerun-if-changed=src");
    println!("cargo:rerun-if-changed=Cargo.toml");
    let mut list = source::rust(&src);
    list.retain(|file| !file.path.starts_with(src.join("harness")));
    let mut state = blake3::Hasher::new();
    let mut parts = std::collections::BTreeMap::new();
    let manifest = source::manifest(&std::fs::read_to_string(root.join("Cargo.toml")).unwrap());
    state.update(manifest.as_bytes());
    let mut common = state.clone();
    for file in list {
        let rel = file
            .path
            .strip_prefix(&src)
            .unwrap()
            .to_string_lossy()
            .replace('\\', "/");
        let mut text = file.text;
        if rel != "dependencies.rs" {
            let kept: String = text
                .split_inclusive('\n')
                .filter(|line| {
                    line.trim() != "pub mod dependencies;"
                        && !line
                            .trim_start()
                            .starts_with("crate::dependencies::record(")
                })
                .collect();
            feed(&mut state, &rel, &kept);
        }
        if text.contains("crate::dependencies::record(") {
            let mut ranges = Vec::new();
            paths(text.parse().unwrap(), &text, &mut ranges);
            assert_eq!(
                ranges.len(),
                text.matches("crate::dependencies::record(").count()
            );
            for (range, index) in ranges.into_iter().rev() {
                let mut hash = blake3::Hasher::new();
                let body = &text[range.clone()];
                feed(&mut hash, &rel, body);
                assert!(index < 64 && parts.insert(index, *hash.finalize().as_bytes()).is_none());
                text.replace_range(range, &format!("{{record({index})}}"));
            }
        }
        feed(&mut common, &rel, &text);
    }
    let out = PathBuf::from(std::env::var_os("OUT_DIR").unwrap());
    std::fs::write(out.join("source_hash"), state.finalize().to_hex().as_str()).unwrap();
    let common = *common.finalize().as_bytes();
    let parts: Vec<_> = (0..parts.len()).map(|i| parts[&i]).collect();
    std::fs::write(
        out.join("dependencies.rs"),
        format!(
            "pub const COMMON: [u8; 32] = {common:?};\npub const PATHS: &[[u8; 32]] = &{parts:?};\n"
        ),
    )
    .unwrap();
}
