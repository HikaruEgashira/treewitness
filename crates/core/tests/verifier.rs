use serde_json::{Value, json};
use std::collections::HashMap;
use treewitness_core::{Backend, VerifyError, object_hash, verify};

const BASE: &str = "1111111111111111111111111111111111111111";
const MID: &str = "2222222222222222222222222222222222222222";
const TIP: &str = "3333333333333333333333333333333333333333";
const BLOB: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const DIGEST: &str = "1ce873a9a311034c2cee8526db708887ec988d62";
const REPO: &str = "example/repo";

struct Fixture {
    tree: Value,
    commits: HashMap<String, Value>,
    cached: Option<String>,
    written: Vec<String>,
}

impl Backend for Fixture {
    type Error = &'static str;
    fn get(&mut self, path: &str) -> Result<Value, Self::Error> {
        if path
            == format!(
                "/repos/{REPO}/git/trees/{}?recursive=1",
                self.tree["sha"].as_str().unwrap()
            )
        {
            return Ok(self.tree.clone());
        }
        let sha = path
            .strip_prefix("/repos/example/repo/git/commits/")
            .ok_or("unknown endpoint")?;
        self.commits.get(sha).cloned().ok_or("unavailable")
    }
    fn is_verified(&mut self, sha: &str) -> Result<bool, Self::Error> {
        Ok(self.cached.as_deref() == Some(sha))
    }
    fn mark_verified(&mut self, sha: &str) -> Result<(), Self::Error> {
        self.written.push(sha.into());
        Ok(())
    }
}

fn tree(items: &[(&str, &str, &str)]) -> String {
    let mut data = Vec::new();
    for (mode, name, sha) in items {
        data.extend(format!("{mode} {name}\0").bytes());
        data.extend(hex::decode(sha).unwrap());
    }
    object_hash("tree", &data)
}

fn fixture(suffix: &str) -> Fixture {
    let record = object_hash("blob", format!("quality-v1 {DIGEST}{suffix}").as_bytes());
    let runs = tree(&[("100644", "quality", &record)]);
    let github = tree(&[("40000", "local-runs", &runs)]);
    let dir = tree(&[("100755", "exe\t\n", BLOB)]);
    let root = tree(&[
        ("40000", ".github", &github),
        ("100644", "a.b", BLOB),
        ("40000", "a", &dir),
        ("120000", "link", BLOB),
        ("160000", "sub", BLOB),
    ]);
    let rows: Vec<_> = [
        (
            ".github/local-runs/quality",
            "100644",
            "blob",
            record.as_str(),
        ),
        (".github/local-runs", "040000", "tree", &runs),
        (".github", "040000", "tree", &github),
        ("a", "040000", "tree", &dir),
        ("sub", "160000", "commit", BLOB),
        ("link", "120000", "blob", BLOB),
        ("a/exe\t\n", "100755", "blob", BLOB),
        ("a.b", "100644", "blob", BLOB),
    ]
    .into_iter()
    .map(|(path, mode, kind, sha)| json!({"path":path,"mode":mode,"type":kind,"sha":sha}))
    .collect();
    let mut commits = HashMap::new();
    for (sha, parents) in [(TIP, vec![MID, BASE]), (MID, vec![BASE]), (BASE, vec![])] {
        let parents: Vec<_> = parents.into_iter().map(|sha| json!({"sha":sha})).collect();
        commits.insert(sha.into(), json!({"sha":sha,"verification":{"verified":true},"tree":{"sha":root},"parents":parents}));
    }
    Fixture {
        tree: json!({"sha":root,"truncated":false,"tree":rows}),
        commits,
        cached: None,
        written: Vec::new(),
    }
}

fn rejected(f: &mut Fixture, base: Option<&str>) {
    assert!(matches!(
        verify(f, REPO, TIP, base),
        Err(VerifyError::Rejected(_) | VerifyError::Unverified { .. })
    ));
    assert!(f.written.is_empty());
}

#[test]
fn reconstructs_git_tree_order_modes_and_exact_record() {
    let mut f = fixture("\n");
    assert_eq!(verify(&mut f, REPO, TIP, Some(BASE)), Ok(DIGEST.into()));
    assert_eq!(f.written, [TIP]);
    for suffix in [" \n", "", "\r\n"] {
        rejected(&mut fixture(suffix), Some(BASE));
    }
}

#[test]
fn rejects_incomplete_lossy_and_invalid_trees() {
    for (field, value) in [
        ("path", json!("a�b")),
        ("mode", json!("100755")),
        ("path", json!("a//b")),
        ("path", json!("a/../b")),
        ("path", json!("a\0b")),
        ("mode", json!("40000")),
        ("type", json!("tree")),
        ("sha", json!("invalid")),
    ] {
        let mut f = fixture("\n");
        f.tree["tree"][7][field] = value;
        rejected(&mut f, Some(BASE));
    }
    for truncated in [json!(true), Value::Null, json!(0)] {
        let mut f = fixture("\n");
        f.tree["truncated"] = truncated;
        rejected(&mut f, Some(BASE));
    }
    let mut f = fixture("\n");
    let duplicate = f.tree["tree"][7].clone();
    f.tree["tree"].as_array_mut().unwrap().push(duplicate);
    rejected(&mut f, Some(BASE));
    let mut f = fixture("\n");
    f.tree["tree"].as_array_mut().unwrap().remove(3);
    rejected(&mut f, Some(BASE));
}

#[test]
fn first_parent_pinned_anchor_and_root_signature() {
    for (field, value) in [
        ("verification", json!({"verified":false})),
        ("parents", json!([])),
        ("parents", json!([{"sha":TIP}])),
    ] {
        let mut f = fixture("\n");
        f.commits.get_mut(MID).unwrap()[field] = value;
        rejected(&mut f, Some(BASE));
    }
    let mut f = fixture("\n");
    assert_eq!(verify(&mut f, REPO, TIP, None), Ok(DIGEST.into()));
    let mut f = fixture("\n");
    f.commits.get_mut(BASE).unwrap()["verification"]["verified"] = json!(false);
    rejected(&mut f, None);
    assert_eq!(verify(&mut f, REPO, TIP, Some(BASE)), Ok(DIGEST.into()));
}

#[test]
fn cached_ancestor_only_shortens_ancestry() {
    let mut f = fixture("\n");
    f.commits.remove(MID);
    assert_eq!(
        verify(&mut f, REPO, TIP, Some(BASE)),
        Err(VerifyError::Backend("unavailable"))
    );
    f.cached = Some(MID.into());
    assert_eq!(verify(&mut f, REPO, TIP, Some(BASE)), Ok(DIGEST.into()));
    f.written.clear();
    f.tree["truncated"] = json!(true);
    rejected(&mut f, Some(BASE));
}

#[test]
fn validates_inputs_before_lookup() {
    let mut f = fixture("\n");
    for repo in [
        "../repo",
        "owner/.",
        "repo",
        "owner//repo",
        "owner/repo/extra",
        "a!/repo",
    ] {
        assert_eq!(
            verify(&mut f, repo, TIP, None),
            Err(VerifyError::Rejected("invalid repository"))
        );
    }
    for (tip, base) in [(TIP, Some(TIP)), ("UPPER", None), (TIP, Some(""))] {
        assert!(matches!(
            verify(&mut f, REPO, tip, base),
            Err(VerifyError::Rejected(_))
        ));
    }
}

#[test]
fn unverified_commit_reports_its_sha_and_a_safe_reason() {
    let long = "a".repeat(65);
    for (reason, expected) in [
        (json!("unsigned"), "unsigned"),
        (json!("bad_email"), "bad_email"),
        (json!("a".repeat(64)), &long[..64]),
        (json!(long), "unknown"),
        (json!(""), "unknown"),
        (json!("no user"), "unknown"),
        (json!("[x](https://example.com)"), "unknown"),
        (json!("unsigned\n"), "unknown"),
        (json!("é"), "unknown"),
        (json!(1), "unknown"),
        (Value::Null, "unknown"),
    ] {
        let mut f = fixture("\n");
        f.commits.get_mut(MID).unwrap()["verification"] = json!({"verified":false,"reason":reason});
        assert_eq!(
            verify(&mut f, REPO, TIP, Some(BASE)),
            Err(VerifyError::Unverified {
                sha: MID.into(),
                reason: expected.into(),
            })
        );
    }
}

#[test]
fn other_rejections_keep_distinct_reasons() {
    assert_eq!(
        verify(&mut fixture(" \n"), REPO, TIP, Some(BASE)),
        Err(VerifyError::Rejected("quality record mismatch"))
    );
    let mut f = fixture("\n");
    f.commits.get_mut(MID).unwrap()["sha"] = json!(BASE);
    assert_eq!(
        verify(&mut f, REPO, TIP, Some(BASE)),
        Err(VerifyError::Rejected(
            "commit response does not match the requested commit"
        ))
    );
}
