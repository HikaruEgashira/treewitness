//! Decide whether signed test results let a commit skip its CI run.
//!
//! cosign checks the signature, the signer and the subject digest. This module
//! checks what cosign does not: the test names and results, and which kind of
//! signer the policy accepts.

use std::{
    fs, io,
    path::{Path, PathBuf},
    process::Command,
};

use base64::{Engine, engine::general_purpose::STANDARD};
use serde::Deserialize;
use serde_json::{Value, json};

const PREDICATE: &str = "https://in-toto.io/attestation/test-result/v0.1";
const STATEMENT: &str = "https://in-toto.io/Statement/v1";
const PAYLOAD: &str = "application/vnd.in-toto+json";
const ACTIONS_ISSUER: &str = "https://token.actions.githubusercontent.com";

type Error = Box<dyn std::error::Error>;

/// The accepted test names and signers. An unknown field is an error, so a
/// misspelled restriction cannot be ignored.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Policy {
    tests: Vec<String>,
    #[serde(default)]
    subject: Subject,
    #[serde(default)]
    trusted_ci: Vec<Workflow>,
    #[serde(default)]
    self_reported: Vec<Person>,
}

#[derive(Clone, Copy, Default, Deserialize, PartialEq)]
#[serde(rename_all = "lowercase")]
enum Subject {
    #[default]
    Commit,
    Tree,
}

/// A workflow file at a ref that only reviewed changes can reach.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Workflow {
    /// `.github/workflows/x.yml`, or `owner/repo/.github/workflows/x.yml` for a reusable workflow.
    workflow: String,
    #[serde(rename = "ref")]
    git_ref: String,
    event: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Person {
    identity: String,
    issuer: String,
}

pub struct Request {
    pub git: PathBuf,
    pub commit: String,
    pub repository: String,
    pub policy: PathBuf,
    pub attestations: PathBuf,
}

struct Target {
    algorithm: &'static str,
    digest: String,
}

/// Return the result and whether the evidence was accepted. An error means that
/// the request itself is unusable, not that the evidence is missing or wrong.
pub fn run(request: &Request) -> Result<(Value, bool), Error> {
    let policy = parse_policy(&fs::read(&request.policy)?)
        .map_err(|error| format!("{}: {error}", request.policy.display()))?;
    if !is_repository(&request.repository) {
        return Err("--repository must be OWNER/REPO".into());
    }
    let commit = rev_parse(&request.git, &request.commit, "commit")?;
    let tree = rev_parse(&request.git, &commit, "tree")?;
    let target = match policy.subject {
        Subject::Commit => Target {
            algorithm: "gitCommit",
            digest: commit.clone(),
        },
        Subject::Tree => Target {
            algorithm: "gitTree",
            digest: tree.clone(),
        },
    };
    Command::new("cosign")
        .arg("version")
        .output()
        .map_err(|error| format!("cosign 3 is required: {error}"))?;

    let mut reasons = Vec::new();
    let bundles = bundles(&request.attestations)?;
    if bundles.is_empty() {
        reasons.push("no attestation was provided".to_owned());
    }
    for bundle in &bundles {
        let name = bundle.display();
        // Read the unsigned claim first. It can only reject, and it is cheaper than cosign.
        if let Err(reason) = fs::read(bundle)
            .map_err(|error| error.to_string())
            .and_then(|bytes| check_statement(&bytes, &target, &policy.tests))
        {
            reasons.push(format!("{name}: {reason}"));
            continue;
        }
        match signer(bundle, &request.repository, &commit, &target, &policy)? {
            Ok((level, signer)) => {
                return Ok((
                    json!({
                        "verified": true, "level": level, "signer": signer,
                        "commit": commit, "tree": tree, "attestation": bundle,
                    }),
                    true,
                ));
            }
            Err(reason) => reasons.push(format!("{name}: {reason}")),
        }
    }
    Ok((
        json!({
            "verified": false, "next": "run-ci",
            "commit": commit, "tree": tree, "reasons": reasons,
        }),
        false,
    ))
}

fn parse_policy(bytes: &[u8]) -> Result<Policy, String> {
    let policy: Policy = serde_json::from_slice(bytes).map_err(|error| error.to_string())?;
    if policy.tests.is_empty() {
        return Err("tests must name at least one test".into());
    }
    if policy.trusted_ci.is_empty() && policy.self_reported.is_empty() {
        return Err("trustedCi or selfReported must accept at least one signer".into());
    }
    if policy.trusted_ci.iter().any(|ci| {
        ci.workflow.is_empty()
            || !ci.git_ref.starts_with("refs/")
            || ci.event.as_deref() == Some("")
    }) {
        return Err(
            "trustedCi needs a workflow path and a full ref such as refs/heads/main".into(),
        );
    }
    if policy.self_reported.iter().any(|person| {
        // Every workflow certificate has this issuer, so listing one here would mislabel CI as a person.
        person.identity.is_empty()
            || person.issuer.is_empty()
            || person.issuer.starts_with(ACTIONS_ISSUER)
    }) {
        return Err("selfReported needs the identity and issuer of a person".into());
    }
    Ok(policy)
}

fn is_repository(name: &str) -> bool {
    name.split('/').count() == 2
        && name.split('/').all(|part| {
            !part.is_empty()
                && part
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
        })
}

fn rev_parse(repo: &Path, revision: &str, kind: &str) -> Result<String, Error> {
    let result = Command::new("git")
        .current_dir(repo)
        .env("GIT_NO_REPLACE_OBJECTS", "1")
        .args(["rev-parse", "--verify", "--end-of-options"])
        .arg(format!("{revision}^{{{kind}}}"))
        .output()?;
    if !result.status.success() {
        return Err(String::from_utf8_lossy(&result.stderr).trim_end().into());
    }
    Ok(String::from_utf8(result.stdout)?.trim_end().into())
}

/// The JSON files directly inside a directory. A missing directory holds no evidence.
fn bundles(directory: &Path) -> io::Result<Vec<PathBuf>> {
    let entries = match fs::read_dir(directory) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        entries => entries?,
    };
    let mut paths = entries
        .map(|entry| entry.map(|entry| entry.path()))
        .collect::<io::Result<Vec<_>>>()?;
    paths.retain(|path| path.extension().is_some_and(|ext| ext == "json") && path.is_file());
    paths.sort();
    Ok(paths)
}

fn check_statement(bundle: &[u8], target: &Target, tests: &[String]) -> Result<(), String> {
    let bundle: Value = serde_json::from_slice(bundle).map_err(|error| error.to_string())?;
    let envelope = &bundle["dsseEnvelope"];
    if envelope["payloadType"] != PAYLOAD {
        return Err("not a Sigstore bundle of an in-toto statement".into());
    }
    let payload = STANDARD
        .decode(envelope["payload"].as_str().unwrap_or_default())
        .map_err(|error| error.to_string())?;
    let statement: Value = serde_json::from_slice(&payload).map_err(|error| error.to_string())?;
    if statement["_type"] != STATEMENT || statement["predicateType"] != PREDICATE {
        return Err(format!("not a {PREDICATE} statement"));
    }
    let subjects = statement["subject"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default();
    if !subjects
        .iter()
        .any(|subject| subject["digest"][target.algorithm] == target.digest.as_str())
    {
        return Err(format!("not about {} {}", target.algorithm, target.digest));
    }
    let predicate = &statement["predicate"];
    let failed = match &predicate["failedTests"] {
        Value::Null => false,
        Value::Array(names) => !names.is_empty(),
        _ => true,
    };
    if predicate["result"] != "PASSED" || failed {
        return Err("the tests did not pass".into());
    }
    let passed = predicate["passedTests"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default();
    match tests
        .iter()
        .find(|test| !passed.iter().any(|name| name == test.as_str()))
    {
        Some(test) => Err(format!("{test:?} is not a passed test")),
        None => Ok(()),
    }
}

/// Find the accepted signer of a bundle. The outer error means cosign did not run.
fn signer(
    bundle: &Path,
    repository: &str,
    commit: &str,
    target: &Target,
    policy: &Policy,
) -> Result<Result<(&'static str, String), String>, Error> {
    let mut reason = String::new();
    let ci = policy.trusted_ci.iter().map(|ci| {
        let path = if ci.workflow.starts_with(".github/") {
            format!("{repository}/{}", ci.workflow)
        } else {
            ci.workflow.clone()
        };
        let identity = format!("https://github.com/{path}@{}", ci.git_ref);
        // Another repository can call the same reusable workflow.
        let mut extra = vec!["--certificate-github-workflow-repository", repository];
        if policy.subject == Subject::Commit {
            extra.extend(["--certificate-github-workflow-sha", commit]);
        }
        if let Some(event) = &ci.event {
            extra.extend(["--certificate-github-workflow-trigger", event]);
        }
        ("trusted-ci", identity, ACTIONS_ISSUER, extra)
    });
    let people = policy.self_reported.iter().map(|person| {
        (
            "self-reported",
            person.identity.clone(),
            person.issuer.as_str(),
            Vec::new(),
        )
    });
    for (level, identity, issuer, extra) in ci.chain(people) {
        let result = Command::new("cosign")
            .args(["verify-blob-attestation", "--bundle"])
            .arg(bundle)
            .args(["--type", PREDICATE])
            .args(["--digestAlg", target.algorithm, "--digest", &target.digest])
            .args(["--certificate-identity", &identity])
            .args(["--certificate-oidc-issuer", issuer])
            .args(extra)
            .output()?;
        if result.status.success() {
            return Ok(Ok((level, identity)));
        }
        let stderr = String::from_utf8_lossy(&result.stderr);
        reason = stderr
            .lines()
            .next()
            .unwrap_or("cosign rejected it")
            .to_owned();
    }
    Ok(Err(reason))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn policy_error(text: &str) -> String {
        parse_policy(text.as_bytes()).err().unwrap()
    }

    #[test]
    fn policy_rejects_what_it_would_otherwise_ignore() {
        let ci = r#"{"workflow":".github/workflows/ci.yml","ref":"refs/heads/main"}"#;
        assert!(
            parse_policy(format!(r#"{{"tests":["t"],"trustedCi":[{ci}]}}"#).as_bytes()).is_ok()
        );
        for text in [
            format!(r#"{{"tests":[],"trustedCi":[{ci}]}}"#),
            r#"{"tests":["t"]}"#.into(),
            format!(r#"{{"tests":["t"],"trustedCi":[{ci}],"trustedCI":[]}}"#),
            r#"{"tests":["t"],"trustedCi":[{"workflow":".github/workflows/ci.yml","ref":"main"}]}"#
                .into(),
            format!(
                r#"{{"tests":["t"],"selfReported":[{{"identity":"https://github.com/o/r/.github/workflows/ci.yml@refs/heads/x","issuer":"{ACTIONS_ISSUER}"}}]}}"#
            ),
        ] {
            assert!(!policy_error(&text).is_empty(), "{text}");
        }
    }

    #[test]
    fn statement_must_be_a_pass_of_the_target() {
        let target = Target {
            algorithm: "gitTree",
            digest: "a".repeat(40),
        };
        let check = |edit: &dyn Fn(&mut Value)| {
            let mut statement = json!({
                "_type": STATEMENT, "predicateType": PREDICATE,
                "subject": [{"digest": {"gitTree": "a".repeat(40)}}],
                "predicate": {"result": "PASSED", "passedTests": ["unit", "lint"], "failedTests": []},
            });
            edit(&mut statement);
            let bundle = json!({"dsseEnvelope": {
                "payloadType": PAYLOAD, "payload": STANDARD.encode(statement.to_string()),
            }});
            check_statement(bundle.to_string().as_bytes(), &target, &["unit".into()])
        };
        assert_eq!(check(&|_| ()), Ok(()));
        assert_eq!(
            check(&|s| s["predicate"]["failedTests"] = Value::Null),
            Ok(())
        );
        let edits: [&dyn Fn(&mut Value); 8] = [
            &|s| s["_type"] = json!("x"),
            &|s| s["predicateType"] = json!("https://slsa.dev/provenance/v1"),
            &|s| s["subject"] = json!([{"digest": {"gitCommit": "a".repeat(40)}}]),
            &|s| s["subject"] = json!([]),
            &|s| s["predicate"]["result"] = json!("WARNED"),
            &|s| s["predicate"]["failedTests"] = json!(["lint"]),
            &|s| s["predicate"]["failedTests"] = json!("lint"),
            &|s| s["predicate"]["passedTests"] = json!(["lint"]),
        ];
        for (index, edit) in edits.iter().enumerate() {
            assert!(check(edit).is_err(), "edit {index}");
        }
        assert!(check_statement(b"{}", &target, &["unit".into()]).is_err());
    }
}
