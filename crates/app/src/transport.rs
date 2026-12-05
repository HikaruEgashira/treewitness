use std::{
    env,
    io::{BufRead, BufReader},
    time::{Duration, Instant, SystemTime},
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
    fn delivery_page(&self, token: &str, path: &str) -> Result<(Value, Option<String>)> {
        Ok((self.github(token, path, None)?, None))
    }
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
    pub(crate) deadline: Option<Instant>,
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
            deadline: None,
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

// AWS only retries operations whose outcomes can be safely repeated.
fn aws_request(
    target: &str,
    deadline: Option<Instant>,
    mut send: impl FnMut(Duration) -> Result<Value>,
) -> Result<Value> {
    let now = Instant::now();
    let limit = now + Duration::from_secs(12);
    let limit = deadline.unwrap_or(limit).min(limit);
    let can_retry = matches!(
        target,
        "secretsmanager.GetSecretValue" | "DynamoDB_20120810.GetItem"
    );
    for attempt in 0..3 {
        let remaining = limit.saturating_duration_since(Instant::now());
        ensure!(!remaining.is_zero(), "AWS request deadline reached");
        match send(remaining) {
            Err(error) if can_retry && attempt < 2 && transient_aws_error(&error) => {
                let delay = Duration::from_millis(50 << attempt);
                if limit.saturating_duration_since(Instant::now()) <= delay {
                    return Err(error);
                }
                std::thread::sleep(delay);
            }
            result => return result,
        }
    }
    unreachable!()
}

fn transient_aws_error(error: &anyhow::Error) -> bool {
    matches!(
        error.downcast_ref::<ureq::Error>(),
        Some(
            ureq::Error::StatusCode(408 | 429 | 500 | 502 | 503 | 504)
                | ureq::Error::ConnectionFailed
                | ureq::Error::HostNotFound
                | ureq::Error::Timeout(_)
                | ureq::Error::Io(_)
        )
    ) || error.downcast_ref::<std::io::Error>().is_some()
        || error
            .downcast_ref::<serde_json::Error>()
            .is_some_and(|e| e.is_io() || e.is_eof())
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
            env::var("AWS_ACCESS_KEY_ID").context("missing AWS_ACCESS_KEY_ID")?,
            env::var("AWS_SECRET_ACCESS_KEY").context("missing AWS_SECRET_ACCESS_KEY")?,
            env::var("AWS_SESSION_TOKEN").ok(),
            None,
            "Lambda execution role",
        )
        .into();
        aws_request(target, self.deadline, |timeout| {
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
                .config()
                .timeout_global(Some(timeout))
                .http_status_as_error(false)
                .build()
                .header("content-type", content_type)
                .header("x-amz-target", target);
            for (key, value) in instructions.headers() {
                request = request.header(key, value);
            }
            let response = request.send(&bytes)?;
            if response.status().as_u16() == 400 {
                let mut response = response;
                let body: Value = serde_json::from_reader(
                    response.body_mut().with_config().limit(64 * 1024).reader(),
                )
                .unwrap_or(Value::Null);
                let kind = body["__type"]
                    .as_str()
                    .unwrap_or_default()
                    .rsplit('#')
                    .next()
                    .unwrap_or_default();
                let status = if matches!(
                    kind,
                    "Throttling"
                        | "ThrottlingException"
                        | "ProvisionedThroughputExceededException"
                        | "RequestLimitExceeded"
                ) {
                    429
                } else {
                    400
                };
                return Err(ureq::Error::StatusCode(status).into());
            }
            if !response.status().is_success() {
                return Err(ureq::Error::StatusCode(response.status().as_u16()).into());
            }
            read_json(response)
        })
    }

    fn github(&self, token: &str, path: &str, post: Option<&Value>) -> Result<Value> {
        read_json(self.github_response(token, path, post)?)
    }

    fn delivery_page(&self, token: &str, path: &str) -> Result<(Value, Option<String>)> {
        let response = self.github_response(token, path, None)?;
        let mut next = None;
        for link in response.headers().get_all("link") {
            for part in link.to_str()?.split(',') {
                let mut fields = part.split(';').map(str::trim);
                let url = fields.next().unwrap_or_default();
                if fields.any(|field| field == "rel=\"next\"") {
                    let path = url
                        .strip_prefix("<https://api.github.com")
                        .and_then(|u| u.strip_suffix('>'))
                        .filter(|p| p.starts_with("/app/hook/deliveries?"))
                        .context("invalid next delivery page")?;
                    ensure!(
                        next.replace(path.to_owned()).is_none(),
                        "duplicate next delivery page"
                    );
                }
            }
        }
        Ok((read_json(response)?, next))
    }
}

impl Cloud {
    fn github_response(
        &self,
        token: &str,
        path: &str,
        post: Option<&Value>,
    ) -> Result<ureq::http::Response<ureq::Body>> {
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
        Ok(response)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn transient_aws_reads_retry_within_deadline() {
        for (target, status, expected) in [
            ("secretsmanager.GetSecretValue", 503, 2),
            ("DynamoDB_20120810.GetItem", 429, 2),
            ("DynamoDB_20120810.GetItem", 403, 1),
            ("AmazonSQS.SendMessage", 503, 1),
        ] {
            let mut calls = 0;
            let result = aws_request(
                target,
                Some(Instant::now() + Duration::from_secs(2)),
                |timeout| {
                    assert!(timeout <= Duration::from_secs(2));
                    calls += 1;
                    if calls == 1 {
                        Err(ureq::Error::StatusCode(status).into())
                    } else {
                        Ok(Value::Null)
                    }
                },
            );
            assert_eq!(calls, expected);
            assert_eq!(result.is_ok(), expected == 2);
        }
        let mut calls = 0;
        let result = aws_request(
            "secretsmanager.GetSecretValue",
            Some(Instant::now() + Duration::from_millis(20)),
            |_| {
                calls += 1;
                Err(ureq::Error::StatusCode(503).into())
            },
        );
        assert!(result.is_err());
        assert_eq!(calls, 1);
    }
}
