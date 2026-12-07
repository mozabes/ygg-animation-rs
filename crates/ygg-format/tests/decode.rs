//! Decode every sample of the sibling ygg-animation repo and compare, line for line, with the
//! summary the TypeScript reader printed (`npx tsx scripts/summary.mts`, saved in summary.expected).
//! Skipped (with a note) when the sibling checkout is absent.
use std::path::PathBuf;

#[test]
fn summaries_match_the_typescript_reader() {
    let repo = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../ygg-animation");
    if !repo.join("samples").exists() {
        eprintln!("skipped: no ../ygg-animation checkout");
        return;
    }
    let expected = std::fs::read_to_string(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/summary.expected")).unwrap();
    let out = std::process::Command::new(env!("CARGO"))
        .args(["run", "-q", "-p", "ygg-format", "--example", "summary", "--"])
        .args(files(&repo))
        .output()
        .unwrap();
    let mut got: Vec<&str> = std::str::from_utf8(&out.stdout).unwrap().lines().collect();
    got.sort();
    let want: Vec<&str> = expected.lines().collect();
    assert_eq!(got, want);
}

fn files(repo: &std::path::Path) -> Vec<PathBuf> {
    let mut v = Vec::new();
    for dir in ["samples", "samples/real", "samples/showcase"] {
        for e in std::fs::read_dir(repo.join(dir)).unwrap().flatten() {
            let p = e.path();
            let name = p.file_name().unwrap().to_string_lossy().to_string();
            if name.ends_with(".yggab") || name.ends_with(".yggabz") {
                v.push(p);
            }
        }
    }
    v
}

#[test]
fn garbage_is_refused_with_the_same_message_as_typescript() {
    let e = ygg_format::decode(b"<html>not an animation</html>").unwrap_err();
    assert!(e.to_string().starts_with("These bytes are not a ygg-animation file (.yggab)"));
    assert!(ygg_format::decode(&[]).is_err());
}
