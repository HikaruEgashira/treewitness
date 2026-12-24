use anyhow::{Result, bail};
use base64::{Engine, engine::general_purpose::STANDARD};
use ring::hmac;
use serde_json::{Value, json};
use std::{cell::RefCell, collections::VecDeque};

use crate::{
    service::{Config, Handlers, Job},
    transport::Services,
};

const SHA: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const BASE: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
const NOW: u64 = 1735693200;

#[derive(Default)]
struct Mock {
    calls: RefCell<Vec<(String, Value)>>,
    replies: RefCell<VecDeque<Result<Value>>>,
    next_pages: RefCell<VecDeque<String>>,
}

impl Mock {
    fn record(&self, name: &str, body: Value) -> Result<Value> {
        self.calls.borrow_mut().push((name.into(), body));
        self.replies
            .borrow_mut()
            .pop_front()
            .unwrap_or_else(|| panic!("unexpected call: {name}"))
    }
    fn respond(&self, values: &[Value]) {
        self.replies
            .borrow_mut()
            .extend(values.iter().cloned().map(Ok));
    }
}
impl Services for Mock {
    fn now(&self) -> u64 {
        NOW
    }
    fn aws(&self, _: &str, target: &str, body: Value) -> Result<Value> {
        self.record(target, body)
    }
    fn github(&self, token: &str, path: &str, post: Option<&Value>) -> Result<Value> {
        assert_eq!(
            token,
            if path.starts_with("/app/") {
                "app-jwt"
            } else {
                "install-token"
            }
        );
        self.record(path, post.cloned().unwrap_or_default())
    }
    fn delivery_page(&self, token: &str, path: &str) -> Result<(Value, Option<String>)> {
        Ok((
            self.github(token, path, None)?,
            self.next_pages.borrow_mut().pop_front(),
        ))
    }
    fn jwt(&self, _: &str, _: &str) -> Result<String> {
        Ok("app-jwt".into())
    }
}

fn setup() -> Handlers<Mock> {
    Handlers {
        config: Config {
            policies: serde_json::from_value(
                json!({"example/code":{"installation_id":2,"repository_id":1,"trusted_base":BASE}}),
            )
            .unwrap(),
            public: true,
            table: "state".into(),
            queue: "queue".into(),
            webhook_secret: "webhook-secret".into(),
            private_key: "private-key".into(),
            emit_legacy_check: false,
            legacy_check_repositories: String::new(),
            app_id: "7".into(),
            install_limit: "5".into(),
            global_limit: "50".into(),
        },
        services: Mock::default(),
    }
}
fn repo() -> Value {
    json!({"full_name":"Example/Code","id":1,"private":true,"default_branch":"main"})
}
fn job() -> Job {
    serde_json::from_value(
        json!({"repo":"example/code","repo_id":1,"install":2,"private":true,"sha":SHA,"default_branch":true}),
    )
    .unwrap()
}
#[test]
fn legacy_jobs_are_default_branch_jobs() {
    let mut legacy = serde_json::to_value(job()).unwrap();
    legacy.as_object_mut().unwrap().remove("default_branch");
    assert_eq!(serde_json::from_value::<Job>(legacy).unwrap(), job());
}

fn envelope(kind: &str, payload: Value) -> Value {
    let raw = serde_json::to_vec(&payload).unwrap();
    let sig = hmac::sign(&hmac::Key::new(hmac::HMAC_SHA256, b"secret"), &raw);
    json!({"requestContext":{"http":{"method":"POST"}},"isBase64Encoded":true,"body":STANDARD.encode(raw),
      "headers":{"X-GitHub-Event":kind,"X-Hub-Signature-256":format!("sha256={}",hex::encode(sig))}})
}
fn push() -> Value {
    json!({"ref":"refs/heads/main","after":SHA,"repository":repo(),"installation":{"id":2}})
}
fn secret() -> Value {
    json!({"SecretString":"secret"})
}

#[test]
fn authenticates_raw_body_and_deduplicates_replayed_delivery() {
    let app = setup();
    let mut event = envelope("push", push());
    app.services
        .respond(&[secret(), json!({}), json!({}), json!({})]);
    assert_eq!(app.webhook(&event).unwrap()["statusCode"], 202);
    {
        let calls = app.services.calls.borrow();
        assert_eq!(calls[2].0, "AmazonSQS.SendMessage");
        assert_eq!(
            serde_json::from_str::<Job>(calls[2].1["MessageBody"].as_str().unwrap()).unwrap(),
            job()
        );
        assert_eq!(calls[1].1["Key"]["pk"], calls[3].1["Item"]["pk"]);
    }
    event["headers"]["X-GitHub-Delivery"] = json!("changed");
    app.services
        .respond(&[secret(), json!({"Item":{"pk":{"S":"delivery"}}})]);
    assert_eq!(app.webhook(&event).unwrap()["statusCode"], 200);
    event["body"] = json!(STANDARD.encode(b"{}"));
    app.services.respond(&[secret()]);
    assert_eq!(app.webhook(&event).unwrap()["statusCode"], 401);
    app.services.respond(&[secret(), json!({})]);
    app.services
        .replies
        .borrow_mut()
        .push_back(Err(anyhow::anyhow!("queue unavailable")));
    assert!(app.webhook(&envelope("push", push())).is_err());
    assert_eq!(
        app.services.calls.borrow().last().unwrap().0,
        "AmazonSQS.SendMessage"
    );
}

#[test]
fn policy_is_bound_to_installation_repository_visibility_and_ref() {
    let app = setup();
    assert_eq!(
        app.config.policy("example/code", 1, 2, true).unwrap(),
        Some(Some(BASE))
    );
    for (name, id, install, private) in [
        ("example/code", 3, 2, false),
        ("example/code", 1, 4, false),
        ("new/name", 1, 2, false),
        ("new/name", 3, 2, true),
    ] {
        assert_eq!(app.config.policy(name, id, install, private).unwrap(), None);
    }
    assert_eq!(
        app.config.policy("new/name", 3, 2, false).unwrap(),
        Some(None)
    );
    let mut tag = push();
    tag["ref"] = json!("refs/tags/main");
    app.services.respond(&[secret(), json!({})]);
    assert_eq!(
        app.webhook(&envelope("push", tag)).unwrap()["statusCode"],
        202
    );
    app.services
        .respond(&[secret(), json!({}), json!({}), json!({})]);
    let event = envelope(
        "installation",
        json!({"action":"created","repositories":[repo()],"installation":{"id":2}}),
    );
    assert_eq!(app.webhook(&event).unwrap()["statusCode"], 202);
    let calls = app.services.calls.borrow();
    let initial: Job = serde_json::from_str(calls[4].1["MessageBody"].as_str().unwrap()).unwrap();
    assert!(initial.occurrence.unwrap().starts_with("delivery#"));
    assert!(initial.sha.is_none());
}

#[test]
fn classifies_signed_branch_pushes_and_ignores_tags() {
    for (branch, accepted) in [
        ("refs/heads/release/stable", true),
        ("refs/heads/main", true),
        ("refs/heads/", false),
        ("refs/tags/release/stable", false),
    ] {
        let app = setup();
        let mut payload = push();
        payload["repository"]["default_branch"] = json!("release/stable");
        payload["ref"] = json!(branch);
        app.services
            .respond(&[secret(), json!({}), json!({}), json!({})]);
        assert_eq!(
            app.webhook(&envelope("push", payload)).unwrap()["statusCode"],
            202
        );
        assert_eq!(
            app.services
                .calls
                .borrow()
                .iter()
                .any(|(name, _)| name == "AmazonSQS.SendMessage"),
            accepted
        );
        if accepted {
            let calls = app.services.calls.borrow();
            let queued: Job =
                serde_json::from_str(calls[2].1["MessageBody"].as_str().unwrap()).unwrap();
            assert_eq!(queued.default_branch, branch == "refs/heads/release/stable");
        }
    }
}

#[test]
fn completed_claim_skips_write_and_fresh_lease_acquires_both_limits_atomically() {
    let app = setup();
    app.services
        .respond(&[json!({}), json!({}), json!({"Item":{"done":{"BOOL":true}}})]);
    assert!(app.claim("key", 2, "owner", true).unwrap());
    assert!(!app.claim("key", 2, "owner", true).unwrap());
    let calls = app.services.calls.borrow();
    assert_eq!(calls.len(), 3);
    let tx = calls[1].1["TransactItems"].as_array().unwrap();
    assert_eq!(calls[1].0, "DynamoDB_20120810.TransactWriteItems");
    assert_eq!(tx.len(), 3);
    assert!(
        tx[0]["Put"]["ConditionExpression"]
            .as_str()
            .unwrap()
            .contains("lease_until < :now")
    );
    assert_eq!(
        tx[1]["Update"]["ExpressionAttributeValues"][":limit"]["N"],
        "5"
    );
    assert_eq!(
        tx[2]["Update"]["ExpressionAttributeValues"][":limit"]["N"],
        "50"
    );
}

#[test]
fn initial_resolution_reserves_quota_before_installation_token() {
    let app = setup();
    let mut initial = job();
    initial.sha = None;
    initial.occurrence = Some("event-1".into());
    app.services.respond(&[json!({}), json!({})]);
    app.services
        .replies
        .borrow_mut()
        .push_back(Err(anyhow::anyhow!("quota exceeded")));
    assert!(app.process(initial).is_err());
    assert_eq!(
        app.services.calls.borrow().last().unwrap().0,
        "DynamoDB_20120810.TransactWriteItems"
    );
}

#[test]
fn initial_resolution_reads_the_default_head_and_persists_its_exact_sha() {
    let app = setup();
    let mut initial = job();
    initial.sha = None;
    initial.occurrence = Some("event-2".into());
    app.services.respond(&[
        json!({}),
        json!({}),
        json!({}),
        json!({"token":"install-token"}),
        json!([{"sha":SHA}]),
        json!({}),
        json!({"Item":{"done":{"BOOL":true}}}),
    ]);
    app.process(initial).unwrap();
    let calls = app.services.calls.borrow();
    assert_eq!(calls[4].0, "/repos/example/code/commits?per_page=1");
    assert_eq!(calls[5].1["ExpressionAttributeValues"][":sha"]["S"], SHA);
}

#[test]
fn public_repository_without_record_skips_history_and_check() {
    let app = setup();
    let job = Job {
        repo: "public/example".into(),
        repo_id: 333,
        private: false,
        ..job()
    };
    app.services.respond(&[
        json!({}),
        json!({}),
        json!({"token":"install-token"}),
        json!({"full_name":"public/example","id":333,"private":false}),
        json!({"tree":{"sha":SHA}}),
        json!({"tree":[]}),
        json!({}),
    ]);
    app.process(job).unwrap();
    assert_eq!(
        app.services.calls.borrow().last().unwrap().0,
        "DynamoDB_20120810.UpdateItem"
    );
}

fn git_tree(mode: &str, name: &str, sha: &str) -> String {
    let mut entry = format!("{mode} {name}\0").into_bytes();
    entry.extend(hex::decode(sha).unwrap());
    treewitness_core::object_hash("tree", &entry)
}

fn verified_objects() -> (Value, Value) {
    let digest = treewitness_core::object_hash("blob", b"");
    let record = treewitness_core::object_hash("blob", format!("quality-v1 {digest}\n").as_bytes());
    let runs = git_tree("100644", "quality", &record);
    let github = git_tree("40000", "local-runs", &runs);
    let root = git_tree("40000", ".github", &github);
    (
        json!({"sha":SHA,"parents":[{"sha":BASE}],"verification":{"verified":true},"tree":{"sha":root}}),
        json!({"sha":root,"truncated":false,"tree":[{"mode":"040000","type":"tree","sha":github,"path":".github"},
        {"mode":"040000","type":"tree","sha":runs,"path":".github/local-runs"},
        {"mode":"100644","type":"blob","sha":record,"path":".github/local-runs/quality"}]}),
    )
}

#[test]
fn worker_checks_exact_sha_and_retries_transient_failure() {
    for mode in ["valid", "branch", "unsigned", "transient"] {
        let app = setup();
        let (mut commit, tree) = verified_objects();
        app.services.respond(&[
            json!({}),
            json!({}),
            json!({"token":"install-token"}),
            repo(),
        ]);
        match mode {
            "valid" => app.services.respond(&[commit, json!({}), tree, json!({})]),
            "branch" => app.services.respond(&[commit, tree]),
            "unsigned" => {
                commit["verification"]["verified"] = json!(false);
                app.services.respond(&[commit]);
            }
            "transient" => {
                app.services
                    .replies
                    .borrow_mut()
                    .push_back(Err(anyhow::anyhow!("temporary failure")));
                assert!(app.process(job()).is_err());
                assert_eq!(app.services.calls.borrow().len(), 5);
                continue;
            }
            _ => unreachable!(),
        }
        app.services.respond(&[
            json!({"check_runs":[],"total_count":0}),
            json!({}),
            json!({}),
        ]);
        app.process(Job {
            default_branch: mode != "branch",
            ..job()
        })
        .unwrap();
        let calls = app.services.calls.borrow();
        assert_eq!(
            calls.iter().any(|(name, _)| name.ends_with(".PutItem")),
            mode == "valid"
        );
        assert_eq!(
            calls[2],
            (
                "/app/installations/2/access_tokens".into(),
                json!({"repository_ids":[1],"permissions":{"contents":"read","checks":"write"}})
            )
        );
        let posted = &calls[calls.len() - 2].1;
        assert_eq!(posted["head_sha"], SHA);
        assert_eq!(
            posted["conclusion"],
            if mode != "unsigned" {
                "success"
            } else {
                "failure"
            }
        );
        assert_eq!(
            calls.last().unwrap().1["ConditionExpression"],
            "#owner = :owner"
        );
    }
}

#[test]
fn lost_check_create_response_is_idempotent_and_app_scoped() {
    let app = setup();
    let mut own = json!({"name":"Treewitness","status":"completed","app":{"id":7},"external_id":"key","head_sha":SHA,"conclusion":"success"});
    app.services
        .respond(&[json!({"check_runs":[own],"total_count":1})]);
    app.check("install-token", "example/code", SHA, "key", "success", "ok")
        .unwrap();
    own["app"]["id"] = json!(8);
    app.services
        .respond(&[json!({"check_runs":[own],"total_count":1}), json!({})]);
    app.check("install-token", "example/code", SHA, "key", "success", "ok")
        .unwrap();
    assert_eq!(
        app.services.calls.borrow().last().unwrap().1["name"],
        "Treewitness"
    );
}

#[test]
fn large_legacy_layer_matches_the_last_repository() {
    let mut app = setup();
    let path = std::env::temp_dir().join(format!("treewitness-legacy-{}", std::process::id()));
    let names = (0..200)
        .map(|index| format!("example/repository-number-{index:04}"))
        .collect::<Vec<_>>()
        .join(",");
    assert!(names.len() > 4096);
    std::fs::write(&path, format!("{names}\n")).unwrap();
    app.config.legacy_check_repositories = Config::read_legacy_repositories(&path).unwrap();
    std::fs::remove_file(&path).unwrap();
    assert!(app.config.dual_checks("Example/repository-number-0199"));
    assert!(!app.config.dual_checks("example/repository-number-0200"));
    assert!(Config::read_legacy_repositories(&path).is_err());
}

#[test]
fn legacy_checks_require_an_exact_repository_unless_global() {
    let mut app = setup();
    assert!(!app.config.dual_checks("example/code"));
    app.config.legacy_check_repositories = "foo/bar,Example/code".into();
    assert!(app.config.dual_checks("example/CODE"));
    assert!(!app.config.dual_checks("example/code-extra"));
    assert!(!app.config.dual_checks("other/code"));
    app.config.emit_legacy_check = true;
    assert!(app.config.dual_checks("other/code"));
}

#[test]
fn dual_retry_creates_only_missing_legacy_run() {
    let mut app = setup();
    app.config.legacy_check_repositories = "Example/code".into();
    let own = json!({"name":"Treewitness","status":"completed","app":{"id":7},"external_id":"key","head_sha":SHA,"conclusion":"success"});
    app.services.respond(&[
        json!({"check_runs":[own],"total_count":1}),
        json!({"check_runs":[],"total_count":0}),
        json!({}),
    ]);
    app.check("install-token", "example/code", SHA, "key", "success", "ok")
        .unwrap();
    let calls = app.services.calls.borrow();
    assert_eq!(calls.len(), 3);
    assert!(calls[0].0.contains("check_name=Treewitness&"));
    assert!(
        calls[1]
            .0
            .contains("check_name=Treewitness%20%2F%20local-quality&")
    );
    assert_eq!(calls[2].1["name"], "Treewitness / local-quality");
}

#[test]
fn reconcile_retries_only_latest_failure_per_guid() -> Result<()> {
    let mut app = setup();
    app.config.install_limit = "60".into();
    let row = |id, guid, code| json!({"id":id,"guid":guid,"status_code":code,"event":"push","delivered_at":"2025-01-01T00:00:00Z"});
    app.services.respond(&[
        json!({}),
        json!([row(3, "a", 202), row(2, "b", 500), row(1, "a", 500)]),
        Value::Null,
    ]);
    app.reconcile()?;
    let calls = app.services.calls.borrow();
    assert_eq!(calls.len(), 3);
    assert_eq!(calls[2].0, "/app/hook/deliveries/2/attempts");
    let scheduled: Job = serde_json::from_str(calls[0].1["MessageBody"].as_str().unwrap())?;
    if scheduled.occurrence != Some(format!("schedule#{}", NOW / 900)) || scheduled.sha.is_some() {
        bail!("wrong scheduled job")
    }
    Ok(())
}

#[test]
fn reconcile_scans_pages_to_horizon_before_redelivering_and_isolates_failures() {
    let mut app = setup();
    app.config.install_limit = "60".into();
    let next = "/app/hook/deliveries?cursor=abc";
    app.services.next_pages.borrow_mut().extend([
        next.to_owned(),
        "/app/hook/deliveries?cursor=old".to_owned(),
    ]);
    let row = |id, guid, code, date| json!({"id":id,"guid":guid,"status_code":code,"event":"push","delivered_at": date});
    let recent = "2025-01-01T00:00:00Z";
    let mut first = vec![row(100, "already-delivered".into(), 500, recent)];
    first.extend((1..=10).map(|id| row(id, format!("retry-{id}"), 500, recent)));
    app.services.respond(&[
        json!({}),
        json!(first),
        json!([
            row(98, "already-delivered".into(), 200, recent),
            row(9, "retry-10".into(), 500, recent),
            row(1, "expired".into(), 500, "2024-12-25T00:00:00Z")
        ]),
    ]);
    app.services
        .replies
        .borrow_mut()
        .push_back(Err(anyhow::anyhow!("delivery unavailable")));
    app.services.respond(&vec![Value::Null; 7]);
    let error = app.reconcile().unwrap_err();
    assert!(error.to_string().contains("10: delivery unavailable"));
    let calls = app.services.calls.borrow();
    assert_eq!(calls[2].0, next);
    let attempts: Vec<_> = calls[3..].iter().map(|(path, _)| path.clone()).collect();
    assert_eq!(
        attempts,
        (3..=10)
            .rev()
            .map(|id| format!("/app/hook/deliveries/{id}/attempts"))
            .collect::<Vec<_>>()
    );
}

#[test]
fn app_jwt_signs_short_lived_rs256_claims_with_current_secret() -> Result<()> {
    use base64::engine::general_purpose::URL_SAFE_NO_PAD;
    use chacha20::{ChaCha20Rng, rand_core::SeedableRng};
    use ring::signature::{RSA_PKCS1_2048_8192_SHA256, RsaKeyPair, UnparsedPublicKey};
    use rsa::{
        PrivateKey,
        pkcs8::{EncodePrivateKey, LineEnding},
    };

    const TEST_KEY_ID: &str = "ephemeral-test-key-id";
    struct KeyService(String);
    impl Services for KeyService {
        fn now(&self) -> u64 {
            NOW
        }
        fn aws(&self, service: &str, target: &str, body: Value) -> Result<Value> {
            assert_eq!(service, "secretsmanager");
            assert_eq!(target, "secretsmanager.GetSecretValue");
            assert_eq!(
                body,
                json!({"SecretId": TEST_KEY_ID,"VersionStage":"AWSCURRENT"})
            );
            Ok(json!({"SecretString": self.0}))
        }
        fn github(&self, _: &str, _: &str, _: Option<&Value>) -> Result<Value> {
            unreachable!("JWT signing should only read the private key")
        }
    }

    let mut rng = ChaCha20Rng::from_seed([0; 32]);
    let key = PrivateKey::new(&mut rng, 2048)?.to_pkcs8_pem(LineEnding::LF)?;
    let key = KeyService(key.to_string());
    let jwt = key.jwt(TEST_KEY_ID, "7")?;
    let (message, signature) = jwt.rsplit_once('.').unwrap();
    let (header, claims) = message.split_once('.').unwrap();
    let decode = |s| -> Result<Value> { Ok(serde_json::from_slice(&URL_SAFE_NO_PAD.decode(s)?)?) };
    assert_eq!(decode(header)?, json!({"alg":"RS256","typ":"JWT"}));
    assert_eq!(
        decode(claims)?,
        json!({"iat":NOW-60,"exp":NOW+400,"iss":"7"})
    );
    let key = pem::parse(key.0)?;
    let pair = RsaKeyPair::from_pkcs8(key.contents()).unwrap();
    UnparsedPublicKey::new(&RSA_PKCS1_2048_8192_SHA256, pair.public().as_ref())
        .verify(message.as_bytes(), &URL_SAFE_NO_PAD.decode(signature)?)
        .unwrap();
    Ok(())
}

#[test]
fn rejection_reason_is_shown_in_the_check_output() {
    let unverified = |reason: &str| {
        format!("unverified commit on first-parent path: {SHA} (verification.reason: {reason})")
    };
    let digest = treewitness_core::object_hash("blob", b"");
    for (mode, expected) in [
        ("unknown_key", unverified("unknown_key")),
        ("<b>bad</b> reason", unverified("unknown")),
        (
            "record",
            format!("quality record mismatch: the committed tree has digest {digest}"),
        ),
        (
            "budget",
            "verification exceeds the API request budget".into(),
        ),
    ] {
        let app = setup();
        let (mut commit, mut tree) = verified_objects();
        app.services.respond(&[
            json!({}),
            json!({}),
            json!({"token":"install-token"}),
            repo(),
        ]);
        match mode {
            "record" => {
                let runs = git_tree("100644", "quality", SHA);
                let github = git_tree("40000", "local-runs", &runs);
                let root = git_tree("40000", ".github", &github);
                commit["tree"]["sha"] = json!(root);
                tree["sha"] = json!(root);
                for (index, sha) in [github.as_str(), &runs, SHA].into_iter().enumerate() {
                    tree["tree"][index]["sha"] = json!(sha);
                }
                app.services.respond(&[commit, json!({}), tree]);
            }
            "budget" => {
                // An ancestor costs a checkpoint lookup, an API read and a signature write.
                let id = |n: usize| match n {
                    0 => SHA.to_owned(),
                    _ => format!("{n:040x}"),
                };
                for n in 0..250 {
                    if n > 0 {
                        app.services.respond(&[json!({})]);
                    }
                    commit["sha"] = json!(id(n));
                    commit["parents"] = json!([{"sha":id(n + 1)}]);
                    app.services.respond(&[commit.clone(), json!({})]);
                }
                app.services.respond(&[json!({})]);
            }
            reason => {
                commit["verification"] = json!({"verified":false,"reason":reason});
                app.services.respond(&[commit]);
            }
        }
        app.services.respond(&[
            json!({"check_runs":[],"total_count":0}),
            json!({}),
            json!({}),
        ]);
        app.process(job()).unwrap();
        let calls = app.services.calls.borrow();
        let posted = &calls[calls.len() - 2].1;
        assert_eq!(posted["conclusion"], "failure");
        assert_eq!(
            posted["output"]["summary"],
            format!(
                "The commit did not satisfy the quality-v1 record and signed ancestry policy. Reason: {expected}."
            )
        );
    }
}

#[test]
fn withdrawn_ancestor_verdict_needs_a_readable_signature_record() {
    let parent = "c".repeat(40);
    for mode in ["recorded", "missing", "unreadable"] {
        let app = setup();
        let (mut tip, tree) = verified_objects();
        tip["parents"] = json!([{"sha":parent}]);
        let ancestor = json!({"sha":parent,"parents":[{"sha":BASE}],
            "verification":{"verified":false,"reason":"unknown_key"},"tree":{"sha":SHA}});
        app.services.respond(&[
            json!({}),
            json!({}),
            json!({"token":"install-token"}),
            repo(),
            tip,
            json!({}),
            json!({}),
            ancestor,
        ]);
        match mode {
            "recorded" => app.services.respond(&[
                json!({"Item":{"pk":{"S":"signature"}}}),
                tree,
                json!({}),
            ]),
            "missing" => app.services.respond(&[json!({})]),
            _ => {
                app.services
                    .replies
                    .borrow_mut()
                    .push_back(Err(anyhow::anyhow!("table unavailable")));
                assert!(app.process(job()).is_err());
                continue;
            }
        }
        app.services.respond(&[
            json!({"check_runs":[],"total_count":0}),
            json!({}),
            json!({}),
        ]);
        app.process(job()).unwrap();
        let calls = app.services.calls.borrow();
        let recorded = &calls[5].1["Item"];
        assert_eq!(recorded["pk"]["S"], format!("signature#1#{SHA}"));
        assert_eq!(
            recorded["expires_at"]["N"],
            (NOW + 3650 * 86400).to_string()
        );
        assert_eq!(
            calls[8].1["Key"]["pk"]["S"],
            format!("signature#1#{parent}")
        );
        assert_eq!(
            calls[calls.len() - 2].1["conclusion"],
            if mode == "recorded" { "success" } else { "failure" }
        );
    }
}
