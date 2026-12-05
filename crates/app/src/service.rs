use std::{
    collections::BTreeMap,
    env,
    time::{SystemTime, UNIX_EPOCH},
};

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::transport::{Cloud, Services};

pub(crate) const CHECK: &str = "Treewitness / local-quality";
pub(crate) const VERSION: &str = "quality-v1-1";

#[derive(Deserialize)]
pub(crate) struct Rule {
    pub installation_id: u64,
    pub repository_id: u64,
    pub trusted_base: String,
}

pub struct Config {
    pub(crate) policies: BTreeMap<String, Rule>,
    pub(crate) public: bool,
    pub(crate) table: String,
    pub(crate) queue: String,
    pub(crate) webhook_secret: String,
    pub(crate) private_key: String,
    pub(crate) app_id: String,
    pub(crate) install_limit: String,
    pub(crate) global_limit: String,
}

impl Config {
    pub fn from_env() -> Result<Self> {
        let value = |key| env::var(key).unwrap_or_default();
        Ok(Self {
            policies: serde_json::from_str(&env::var("REPO_POLICIES")?)?,
            public: value("PUBLIC_ENROLLMENT") == "true",
            table: value("STATE_TABLE"),
            queue: value("QUEUE_URL"),
            webhook_secret: value("WEBHOOK_SECRET_ARN"),
            private_key: value("PRIVATE_KEY_SECRET_ARN"),
            app_id: value("APP_ID"),
            install_limit: value("INSTALLATION_HOURLY_LIMIT"),
            global_limit: value("GLOBAL_HOURLY_LIMIT"),
        })
    }

    pub(crate) fn policy(
        &self,
        repo: &str,
        id: u64,
        install: u64,
        private: bool,
    ) -> Result<Option<Option<&str>>> {
        if let Some(rule) = self.policies.get(repo) {
            if rule.installation_id != install || rule.repository_id != id {
                return Ok(None);
            }
            ensure!(
                valid_sha(&rule.trusted_base),
                "invalid configured trusted base"
            );
            return Ok(Some(Some(&rule.trusted_base)));
        }
        let pinned = self.policies.values().any(|r| r.repository_id == id);
        Ok((self.public && !private && !pinned).then_some(None))
    }
}

pub(crate) fn valid_sha(sha: &str) -> bool {
    treewitness_core::oid(sha).is_ok()
}

pub(crate) fn valid_repo(repo: &str) -> bool {
    let valid = |p: &str| {
        !p.is_empty()
            && p != "."
            && p != ".."
            && p.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b))
    };
    repo.split_once('/')
        .is_some_and(|(owner, name)| valid(owner) && valid(name))
}

#[derive(Debug, Serialize, Deserialize, PartialEq)]
pub(crate) struct Job {
    pub repo: String,
    pub repo_id: u64,
    pub install: u64,
    pub private: bool,
    pub sha: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub occurrence: Option<String>,
}

pub(crate) struct Handlers<S> {
    pub config: Config,
    pub services: S,
}

pub struct Treewitness(Handlers<Cloud>);

impl Treewitness {
    pub fn new(config: Config, cloud: Cloud) -> Self {
        Self(Handlers {
            config,
            services: cloud,
        })
    }
    pub fn invoke(&self, handler: &str, event: &Value) -> Result<Value> {
        match handler.strip_prefix("app.").unwrap_or(handler) {
            "webhook" => self.0.webhook(event),
            "worker" => {
                for record in event["Records"].as_array().context("missing SQS records")? {
                    self.0.process(serde_json::from_str(
                        record["body"].as_str().context("missing SQS body")?,
                    )?)?;
                }
                Ok(Value::Null)
            }
            "reconcile" => {
                self.0.reconcile()?;
                Ok(Value::Null)
            }
            _ => anyhow::bail!("unknown Lambda handler"),
        }
    }
}

pub(crate) fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("system clock precedes Unix epoch")
        .as_secs()
}

impl<S: Services> Handlers<S> {
    pub(crate) fn ddb(&self, action: &str, mut body: Value) -> Result<Value> {
        if action != "TransactWriteItems" {
            body["TableName"] = json!(self.config.table);
        }
        self.services
            .aws("dynamodb", &format!("DynamoDB_20120810.{action}"), body)
    }

    pub(crate) fn item(&self, key: &str) -> Result<Value> {
        let mut response = self.ddb(
            "GetItem",
            json!({"Key":{"pk":{"S":key}}, "ConsistentRead":true}),
        )?;
        Ok(response["Item"].take())
    }

    pub(crate) fn marker(&self, key: &str, ttl: u64) -> Result<()> {
        self.ddb("PutItem", json!({"Item":{"pk":{"S":key}, "expires_at":{"N":(self.services.now() + ttl).to_string()}}}))?;
        Ok(())
    }

    pub(crate) fn enqueue(&self, job: &Job) -> Result<()> {
        self.services.aws(
            "sqs",
            "AmazonSQS.SendMessage",
            json!({
                "QueueUrl": self.config.queue, "MessageBody": serde_json::to_string(job)?
            }),
        )?;
        Ok(())
    }
}
