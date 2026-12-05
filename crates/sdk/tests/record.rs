use std::{
    fs,
    io::Write,
    path::Path,
    process::{Command, Stdio},
};

use tempfile::tempdir;
use treewitness_sdk::record;

fn git(repo: &Path, args: &[&str]) -> Vec<u8> {
    let result = Command::new("git")
        .current_dir(repo)
        .args(args)
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    result.stdout
}

#[test]
fn sdk_and_cli_match_git_object_bytes() {
    let repo = tempdir().unwrap();
    let root = repo.path();
    git(root, &["init", "-q"]);
    let evidence = root.join(".github/local-runs/quality");
    fs::create_dir_all(evidence.parent().unwrap()).unwrap();
    fs::write(&evidence, "stale").unwrap();
    fs::create_dir(root.join("mod")).unwrap();
    for name in ["client\nfile", "mod/a", "mod.ext", "has\ttab"] {
        fs::write(root.join(name), b"tested").unwrap();
    }
    git(root, &["add", "."]);
    #[cfg(unix)]
    {
        use std::{ffi::OsStr, os::unix::ffi::OsStrExt};
        let blob = String::from_utf8(git(root, &["rev-parse", ":mod/a"])).unwrap();
        let status = Command::new("git")
            .current_dir(root)
            .args([
                "update-index",
                "--add",
                "--cacheinfo",
                "100644",
                blob.trim(),
            ])
            .arg(OsStr::from_bytes(b"raw\xff"))
            .status()
            .unwrap();
        assert!(status.success());
    }
    let tree = String::from_utf8(git(root, &["write-tree"])).unwrap();
    let tree = tree.trim();
    let listing = git(root, &["ls-tree", "-rz", "--full-tree", tree]);
    let mut hasher = Command::new("git")
        .args(["hash-object", "--stdin"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = hasher.stdin.take().unwrap();
    for entry in listing.split_inclusive(|&c| c == 0) {
        if !entry.ends_with(b"\t.github/local-runs/quality\0") {
            input.write_all(entry).unwrap();
        }
    }
    drop(input);
    let digest = hasher.wait_with_output().unwrap();
    assert!(digest.status.success());
    let expected = [b"quality-v1 ".as_slice(), &digest.stdout].concat();
    assert_eq!(record(root, tree).unwrap(), expected);
    let cli = Command::new(env!("CARGO_BIN_EXE_treewitness"))
        .arg("--repo")
        .arg(root)
        .arg(format!("--revision={tree}"))
        .output()
        .unwrap();
    assert!(
        cli.status.success(),
        "{}",
        String::from_utf8_lossy(&cli.stderr)
    );
    assert_eq!(cli.stdout, expected);
    let write = |revision: &str| {
        Command::new(env!("CARGO_BIN_EXE_treewitness"))
            .current_dir(root)
            .args([
                "--output",
                ".github/local-runs/quality",
                "--revision",
                revision,
            ])
            .output()
            .unwrap()
    };
    let failed = write("missing-revision");
    assert!(!failed.status.success());
    assert_eq!(fs::read(&evidence).unwrap(), b"stale");
    let updated = write(tree);
    assert!(updated.status.success());
    assert!(updated.stdout.is_empty());
    assert_eq!(fs::read(evidence).unwrap(), expected);
}

#[test]
fn errors_never_emit_a_record() {
    let cli = env!("CARGO_BIN_EXE_treewitness");
    let repo = tempdir().unwrap();
    git(repo.path(), &["init", "-q"]);
    let missing = Command::new(cli).current_dir(repo.path()).output().unwrap();
    assert!(!missing.status.success());
    assert!(missing.stdout.is_empty());
    let unknown = Command::new(cli).arg("--unknown").output().unwrap();
    assert_eq!(unknown.status.code(), Some(2));
    assert!(unknown.stdout.is_empty());
}
