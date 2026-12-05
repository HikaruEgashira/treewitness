use std::{
    env,
    io::{BufRead, BufReader},
    time::{Duration, SystemTime},
};

use anyhow::{Context, Result, ensure};
use aws_credential_types::Credentials;
use aws_sigv4::{
    http_request::{SignableBody, SignableRequest, SigningSettings, sign},
    sign::v4,
};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use ring::{
    rand::SystemRandom,
    signature::{RSA_PKCS1_SHA256, RsaKeyPair},
};
use serde_json::{Value, json};
use ureq::Agent;

const MAX_RESPONSE: u64 = 12 * 1024 * 1024;

pub(crate) trait Services {
    fn aws(&self, service: &str, target: &str, body: Value) -> Result<Value>;
    fn github(&self, token: &str, path: &str, post: Option<&Value>) -> Result<Value>;
    fn now(&self) -> u64 {
        crate::service::now()
    }

    fn secret(&self, arn: &str) -> Result<String> {
        let value = self.aws(
            "secretsmanager",
            "secretsmanager.GetSecretValue",
            json!({"SecretId":arn, "VersionStage":"AWSCURRENT"}),
        )?;
        Ok(value["SecretString"]
            .as_str()
            .context("secret has no string value")?
            .to_owned())
    }

    fn jwt(&self, arn: &str, app_id: &str) -> Result<String> {
        let now = self.now();
        let key = pem::parse(self.secret(arn)?)?;
        let pair = match key.tag() {
            "RSA PRIVATE KEY" => RsaKeyPair::from_der(key.contents()),
            "PRIVATE KEY" => RsaKeyPair::from_pkcs8(key.contents()),
            _ => anyhow::bail!("unsupported App private key encoding"),
        }
        .map_err(|_| anyhow::anyhow!("invalid App RSA private key"))?;
        let claims = serde_json::to_vec(&json!({"iat":now - 60, "exp":now + 400, "iss":app_id}))?;
        let header = URL_SAFE_NO_PAD.encode(br#"{"alg":"RS256","typ":"JWT"}"#);
        let message = format!("{header}.{}", URL_SAFE_NO_PAD.encode(claims));
        let mut signature = vec![0; pair.public().modulus_len()];
        pair.sign(
            &RSA_PKCS1_SHA256,
            &SystemRandom::new(),
            message.as_bytes(),
            &mut signature,
        )
        .map_err(|_| anyhow::anyhow!("App JWT signing failed"))?;
        Ok(format!("{message}.{}", URL_SAFE_NO_PAD.encode(signature)))
    }
}

/// Connection pools are shared across all invocations of the warm Lambda.
pub struct Cloud {
    agent: Agent,
    region: String,
    suffix: &'static str,
}

impl Cloud {
    pub fn from_env() -> Result<Self> {
        let region = env::var("AWS_REGION")?;
        ensure!(
            region
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-'),
            "invalid AWS region"
        );
        let suffix = if region.starts_with("cn-") {
            "amazonaws.com.cn"
        } else {
            "amazonaws.com"
        };
        let agent = Agent::config_builder()
            .max_redirects(0)
            .timeout_global(Some(Duration::from_secs(12)))
            .build()
            .into();
        Ok(Self {
            agent,
            region,
            suffix,
        })
    }
}

fn read_json(mut response: ureq::http::Response<ureq::Body>) -> Result<Value> {
    ensure!(
        response.status().is_success(),
        "unexpected service HTTP status {}",
        response.status()
    );
    let stream = response
        .body_mut()
        .with_config()
        .limit(MAX_RESPONSE)
        .reader();
    let mut reader = BufReader::with_capacity(32 * 1024, stream);
    if reader.fill_buf()?.is_empty() {
        return Ok(Value::Null);
    }
    Ok(serde_json::from_reader(reader)?)
}

impl Services for Cloud {
    fn aws(&self, service: &str, target: &str, body: Value) -> Result<Value> {
        let url = format!("https://{service}.{}.{}/", self.region, self.suffix);
        let content_type = if service == "secretsmanager" {
            "application/x-amz-json-1.1"
        } else {
            "application/x-amz-json-1.0"
        };
        let bytes = serde_json::to_vec(&body)?;
        let identity = Credentials::new(
            env::var("AWS_ACCESS_KEY_ID")?,
            env::var("AWS_SECRET_ACCESS_KEY")?,
            env::var("AWS_SESSION_TOKEN").ok(),
            None,
            "Lambda execution role",
        )
        .into();
        let params = v4::SigningParams::builder()
            .identity(&identity)
            .region(&self.region)
            .name(service)
            .time(SystemTime::now())
            .settings(SigningSettings::default())
            .build()?
            .into();
        let headers = [("content-type", content_type), ("x-amz-target", target)];
        let request = SignableRequest::new(
            "POST",
            url.as_str(),
            headers.into_iter(),
            SignableBody::Bytes(&bytes),
        )?;
        let (instructions, _) = sign(request, &params)?.into_parts();
        let mut request = self
            .agent
            .post(&url)
            .header("content-type", content_type)
            .header("x-amz-target", target);
        for (key, value) in instructions.headers() {
            request = request.header(key, value);
        }
        read_json(request.send(&bytes)?)
    }

    fn github(&self, token: &str, path: &str, post: Option<&Value>) -> Result<Value> {
        ensure!(
            ["/repos/", "/repositories/", "/app/"]
                .iter()
                .any(|p| path.starts_with(p))
                && path
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"_.?=&%/@+-".contains(&b)),
            "invalid GitHub API path"
        );
        let url = format!("https://api.github.com{path}");
        let headers = [
            ("Authorization", format!("Bearer {token}")),
            ("Accept", "application/vnd.github+json".into()),
            ("Content-Type", "application/json".into()),
            ("X-GitHub-Api-Version", "2022-11-28".into()),
            ("User-Agent", "treewitness".into()),
        ];
        let response = if let Some(body) = post {
            let mut request = self.agent.post(&url);
            for (k, v) in &headers {
                request = request.header(*k, v);
            }
            if body.is_null() {
                request.send_empty()?
            } else {
                request.send(serde_json::to_vec(body)?)?
            }
        } else {
            let mut request = self.agent.get(&url);
            for (k, v) in &headers {
                request = request.header(*k, v);
            }
            request.call()?
        };
        read_json(response)
    }
}
