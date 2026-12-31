//! Runs the CLI against a stub cosign, which records its arguments and accepts
//! only the identity in $SIGNER. The real cosign runs in attestation.yml.

use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::{Command, Output},
};

use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use tempfile::{TempDir, tempdir};

const CI: &str = "https://github.com/o/r/.github/workflows/ci.yml@refs/heads/main";
const POLICY: &str = r#"{"tests":["unit"],
  "trustedCi":[{"workflow":".github/workflows/ci.yml","ref":"refs/heads/main","event":"push"}],
  "selfReported":[{"identity":"me@example.com","issuer":"https://github.com/login/oauth"}]}"#;

struct Fixture {
    root: TempDir,
    commit: String,
    tree: String,
}

impl Fixture {
    fn new() -> Self {
        let root = tempdir().unwrap();
        let path = root.path();
        fs::create_dir(path.join("bin")).unwrap();
        fs::create_dir(path.join("att")).unwrap();
        let stub = path.join("bin/cosign");
        fs::write(
            &stub,
            "#!/bin/sh\n[ \"$1\" = version ] && exit\necho \"$*\" >>\"$LOG\"\n\
             case \"$*\" in *\"--certificate-identity $SIGNER --\"*) ;; *) echo 'wrong signer' >&2; exit 1 ;; esac\n",
        )
        .unwrap();
        fs::set_permissions(&stub, fs::Permissions::from_mode(0o755)).unwrap();
        git(path, &["init", "-q"]);
        git(
            path,
            &[
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@example.com",
                "-c",
                "commit.gpgsign=false",
                "commit",
                "-q",
                "--allow-empty",
                "-m",
                "tested",
            ],
        );
        let commit = git(path, &["rev-parse", "HEAD"]);
        let tree = git(path, &["rev-parse", "HEAD^{tree}"]);
        Self { root, commit, tree }
    }

    fn path(&self, name: &str) -> PathBuf {
        self.root.path().join(name)
    }

    fn attest(&self, algorithm: &str, digest: &str) {
        let statement = json!({
            "_type": "https://in-toto.io/Statement/v1",
            "subject": [{"digest": {algorithm: digest}}],
            "predicateType": "https://in-toto.io/attestation/test-result/v0.1",
            "predicate": {"result": "PASSED", "passedTests": ["unit"]},
        });
        let bundle = json!({"dsseEnvelope": {
            "payloadType": "application/vnd.in-toto+json",
            "payload": STANDARD.encode(statement.to_string()),
        }});
        fs::write(self.path("att/ci.json"), bundle.to_string()).unwrap();
    }

    fn verify(&self, policy: &str, signer: &str) -> (Output, Value) {
        fs::write(self.path("policy.json"), policy).unwrap();
        let _ = fs::remove_file(self.path("log"));
        let output = Command::new(env!("CARGO_BIN_EXE_treewitness"))
            .current_dir(self.root.path())
            .args([
                "verify",
                "--policy",
                "policy.json",
                "--attestations",
                "att",
                "--repository",
                "o/r",
            ])
            .env(
                "PATH",
                format!(
                    "{}:{}",
                    self.path("bin").display(),
                    std::env::var("PATH").unwrap()
                ),
            )
            .env("LOG", self.path("log"))
            .env("SIGNER", signer)
            .output()
            .unwrap();
        let result = serde_json::from_slice(&output.stdout).unwrap_or(Value::Null);
        (output, result)
    }

    fn log(&self) -> String {
        fs::read_to_string(self.path("log")).unwrap_or_default()
    }
}

fn git(repo: &Path, args: &[&str]) -> String {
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
    String::from_utf8(result.stdout).unwrap().trim().into()
}

#[test]
fn reports_who_ran_the_tests() {
    let fixture = Fixture::new();
    fixture.attest("gitCommit", &fixture.commit);

    let (output, result) = fixture.verify(POLICY, CI);
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert_eq!(result["level"], "trusted-ci");
    assert_eq!(result["signer"], CI);
    let log = fixture.log();
    for pinned in [
        format!("--digestAlg gitCommit --digest {}", fixture.commit),
        format!("--certificate-github-workflow-sha {}", fixture.commit),
        "--certificate-github-workflow-repository o/r".into(),
        "--certificate-github-workflow-trigger push".into(),
        "--certificate-oidc-issuer https://token.actions.githubusercontent.com".into(),
    ] {
        assert!(log.contains(&pinned), "{pinned}: {log}");
    }

    let (output, result) = fixture.verify(POLICY, "me@example.com");
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert_eq!(result["level"], "self-reported");
}

#[test]
fn a_policy_can_refuse_self_reported_results() {
    let fixture = Fixture::new();
    fixture.attest("gitCommit", &fixture.commit);
    let policy = r#"{"tests":["unit"],"trustedCi":[{"workflow":"o/shared/.github/workflows/ci.yml","ref":"refs/heads/main"}]}"#;
    let (output, result) = fixture.verify(policy, "me@example.com");
    assert_eq!(output.status.code(), Some(3), "{output:?}");
    assert_eq!(result["next"], "run-ci");
    assert!(
        result["reasons"][0]
            .as_str()
            .unwrap()
            .contains("wrong signer")
    );
    assert!(
        fixture
            .log()
            .contains("https://github.com/o/shared/.github/workflows/ci.yml@refs/heads/main")
    );
}

#[test]
fn tree_subject_survives_a_new_commit_with_the_same_content() {
    let fixture = Fixture::new();
    fixture.attest("gitTree", &fixture.tree);
    git(
        fixture.root.path(),
        &[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@example.com",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "-q",
            "--amend",
            "--allow-empty",
            "-m",
            "squashed",
        ],
    );
    let (output, _) = fixture.verify(&POLICY.replacen('{', r#"{"subject":"tree","#, 1), CI);
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert!(!fixture.log().contains("workflow-sha"));
    let (output, _) = fixture.verify(POLICY, CI);
    assert_eq!(output.status.code(), Some(3), "{output:?}");
}

#[test]
fn missing_or_unrelated_evidence_asks_for_ci() {
    let fixture = Fixture::new();
    let (output, result) = fixture.verify(POLICY, CI);
    assert_eq!(output.status.code(), Some(3), "{output:?}");
    assert_eq!(result["reasons"][0], "no attestation was provided");
    fixture.attest("gitCommit", &"0".repeat(40));
    fs::write(fixture.path("att/broken.json"), "{").unwrap();
    let (output, result) = fixture.verify(POLICY, CI);
    assert_eq!(output.status.code(), Some(3), "{output:?}");
    assert_eq!(result["reasons"].as_array().unwrap().len(), 2);
    assert_eq!(
        fixture.log(),
        "",
        "cosign must not run on an unrelated statement"
    );
    fs::remove_dir_all(fixture.path("att")).unwrap();
    assert_eq!(fixture.verify(POLICY, CI).0.status.code(), Some(3));
}

#[test]
fn an_unusable_request_is_an_error() {
    let fixture = Fixture::new();
    fixture.attest("gitCommit", &fixture.commit);
    assert_eq!(fixture.verify("{}", CI).0.status.code(), Some(1));
    let status = Command::new(env!("CARGO_BIN_EXE_treewitness"))
        .arg("verify")
        .output()
        .unwrap()
        .status;
    assert_eq!(status.code(), Some(2));
}
