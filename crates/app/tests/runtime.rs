//! Exercise the compiled executable across the Lambda Runtime API boundary.
use serde_json::{Value, json};
use std::{
    process::{Child, Command, Stdio},
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tiny_http::{Header, Response, Server};

struct Bootstrap(Child);
impl Drop for Bootstrap {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn invoke(handler: &str, event: Value, expected_path: &str) -> Value {
    invoke_with_policy(handler, event, expected_path, None)
}

fn invoke_with_policy(
    handler: &str,
    event: Value,
    expected_path: &str,
    policy: Option<&std::path::Path>,
) -> Value {
    let server = Server::http("127.0.0.1:0").unwrap();
    let executable = std::env::var_os("TREEWITNESS_BOOTSTRAP")
        .unwrap_or_else(|| env!("CARGO_BIN_EXE_bootstrap").into());
    let mut cmd = Command::new(executable);
    cmd.env_clear();
    if let Some(path) = policy {
        cmd.env("REPO_POLICIES_FILE", path);
    } else {
        cmd.env("REPO_POLICIES", "{}");
    }
    let _bootstrap = Bootstrap(
        cmd.env("_HANDLER", handler)
            .env("AWS_REGION", "us-east-1")
            .env("PUBLIC_ENROLLMENT", "false")
            .env("AWS_LAMBDA_RUNTIME_API", server.server_addr().to_string())
            .stdin(Stdio::null())
            .spawn()
            .unwrap(),
    );
    let recv = || {
        server
            .recv_timeout(Duration::from_secs(10))
            .unwrap()
            .expect("runtime request")
    };
    let next = recv();
    assert_eq!(next.method().as_str(), "GET");
    assert_eq!(next.url(), "/2018-06-01/runtime/invocation/next");
    next.respond(
        Response::from_string(event.to_string())
            .with_header(
                Header::from_bytes(
                    "Lambda-Runtime-Deadline-Ms",
                    ((SystemTime::now() + Duration::from_secs(30))
                        .duration_since(UNIX_EPOCH)
                        .unwrap()
                        .as_millis())
                    .to_string(),
                )
                .unwrap(),
            )
            .with_header(Header::from_bytes("Lambda-Runtime-Aws-Request-Id", "case-1").unwrap()),
    )
    .unwrap();
    let mut result = recv();
    assert_eq!(result.method().as_str(), "POST");
    assert_eq!(
        result.url(),
        format!("/2018-06-01/runtime/invocation/case-1/{expected_path}")
    );
    let value = serde_json::from_reader(result.as_reader()).unwrap();
    result.respond(Response::empty(202)).unwrap();
    value
}

#[test]
fn unsigned_gateway_push_returns_unauthorized() {
    let payload = json!({"version":"2.0","requestContext":{"http":{"method":"POST"}},
        "headers":{"X-GitHub-Event":"push"},"body":"{}","isBase64Encoded":false});
    assert_eq!(
        invoke("app.webhook", payload, "response"),
        json!({"statusCode":401})
    );
}

#[test]
fn sqs_job_outside_policy_is_acknowledged_without_aws_credentials() {
    let body = json!({"repo":"foreign/code","repo_id":11,"install":15,"private":true,"sha":"a".repeat(40)});
    let event = json!({"Records":[{"eventSource":"aws:sqs","messageId":"test-job","body":body.to_string()}]});
    assert_eq!(invoke("app.worker", event, "response"), Value::Null);
}

#[test]
fn scheduled_reconciliation_reports_retryable_failure_when_role_is_missing() {
    let event = json!({"source":"aws.events","detail-type":"Scheduled Event","detail":{}});
    let result = invoke("app.reconcile", event, "error");
    assert_eq!(result["errorType"], "TreewitnessError");
    assert_eq!(result["errorMessage"], "missing AWS_ACCESS_KEY_ID");
}

#[test]
fn worker_accepts_a_pinned_private_repository_from_the_layer() {
    let path = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
    let mut policies = serde_json::Map::new();
    for id in 1..101 {
        policies.insert(
            format!("org/repo-{id}"),
            json!({"repository_id":id,"installation_id":15,"trusted_base":"b".repeat(40)}),
        );
    }
    let policy = serde_json::to_vec(&policies).unwrap();
    assert!(policy.len() > 4096);
    std::fs::write(&path, policy).unwrap();
    let body =
        json!({"repo":"org/repo-99","repo_id":99,"install":15,"private":true,"sha":"a".repeat(40)});
    let event = json!({"Records":[{"eventSource":"aws:sqs","messageId":"test-job","body":body.to_string()}]});
    let result = invoke_with_policy("app.worker", event, "error", Some(&path));
    std::fs::remove_file(path).unwrap();
    assert_eq!(result["errorMessage"], "missing AWS_ACCESS_KEY_ID");
}
