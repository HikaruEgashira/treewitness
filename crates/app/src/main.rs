use std::{
    env,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use treewitness_app::{Cloud, Config, Treewitness};
use ureq::Agent;

fn main() -> Result<()> {
    let endpoint = format!(
        "http://{}/2018-06-01/runtime",
        env::var("AWS_LAMBDA_RUNTIME_API")?
    );
    let runtime: Agent = Agent::config_builder()
        .proxy(None)
        .max_redirects(0)
        .build()
        .into();
    let mut app = match Config::from_env()
        .and_then(|config| Ok(Treewitness::new(config, Cloud::from_env()?)))
    {
        Ok(app) => app,
        Err(error) => {
            runtime
                .post(format!("{endpoint}/init/error"))
                .header("Content-Type", "application/json")
                .send(serde_json::to_vec(
                    &json!({"errorType":"InitializationError","errorMessage":error.to_string()}),
                )?)?;
            return Err(error);
        }
    };
    let handler = env::var("_HANDLER")?;
    loop {
        // Lambda may freeze this process while the Runtime API long poll is pending.
        let mut next = runtime.get(format!("{endpoint}/invocation/next")).call()?;
        let id = next
            .headers()
            .get("Lambda-Runtime-Aws-Request-Id")
            .context("missing invocation ID")?
            .to_str()?
            .to_owned();
        ensure!(
            !id.is_empty() && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-'),
            "invalid invocation ID"
        );
        let result = (|| -> Result<Value> {
            let deadline_ms: u64 = next
                .headers()
                .get("Lambda-Runtime-Deadline-Ms")
                .context("missing invocation deadline")?
                .to_str()?
                .parse()?;
            let remaining = Duration::from_millis(deadline_ms)
                .saturating_sub(SystemTime::now().duration_since(UNIX_EPOCH)?)
                .saturating_sub(Duration::from_millis(250));
            app.set_deadline(Instant::now() + remaining);
            let event = serde_json::from_reader(
                next.body_mut()
                    .with_config()
                    .limit(12 * 1024 * 1024)
                    .reader(),
            )?;
            app.invoke(&handler, &event)
        })();
        let (suffix, body) = match result {
            Ok(value) => ("response", value),
            Err(error) => (
                "error",
                json!({"errorType":"TreewitnessError","errorMessage":error.to_string()}),
            ),
        };
        runtime
            .post(format!("{endpoint}/invocation/{id}/{suffix}"))
            .header("Content-Type", "application/json")
            .send(serde_json::to_vec(&body)?)?;
    }
}
