use std::{
    borrow::Cow,
    collections::{BTreeMap, HashMap, HashSet},
};

use anyhow::{Context, Result, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use ring::{digest, hmac};
use serde_json::{Value, json};
use time::{OffsetDateTime, format_description::well_known::Rfc3339};

use crate::{
    service::{Handlers, Job, valid_repo, valid_sha},
    transport::Services,
};

const MAX_BODY: usize = 6 * 1024 * 1024;

/// Four sweeps per hour share at most one quarter of the installation's verification quota.
fn sweep_window(tick: u64, hourly_limit: u64, repositories: usize) -> (usize, usize) {
    let accrued = |tick: u128| tick * u128::from(hourly_limit) / 16;
    let from = accrued(u128::from(tick));
    let to = accrued(u128::from(tick) + 1);
    (
        (from % repositories as u128) as usize,
        (to - from).min(repositories as u128) as usize,
    )
}

#[test]
fn scheduled_sweeps_rotate_without_starving_pushes_or_repositories() {
    let mut seen = HashSet::new();
    for tick in 0..20 {
        let (start, count) = sweep_window(tick, 60, 67);
        for i in 0..count {
            seen.insert((start + i) % 67);
        }
    }
    assert_eq!(seen.len(), 67);
    assert_eq!((0..4).map(|t| sweep_window(t, 60, 67).1).sum::<usize>(), 15);
    assert_eq!((0..16).map(|t| sweep_window(t, 1, 67).1).sum::<usize>(), 1);
    assert_eq!(sweep_window(4, 60, 1).1, 1);
}

impl<S: Services> Handlers<S> {
    fn event_jobs(&self, kind: &str, event: &Value, occurrence: &str) -> Result<Vec<Job>> {
        ensure!(event.is_object(), "invalid event");
        let Some(install) = event["installation"]["id"].as_u64().filter(|i| *i > 0) else {
            return Ok(vec![]);
        };
        let (repositories, sha, default_branch) = match (kind, event["action"].as_str()) {
            ("push", _) => {
                let sha = event["after"].as_str().unwrap_or_default();
                let branch = event["ref"]
                    .as_str()
                    .and_then(|r| r.strip_prefix("refs/heads/"));
                let default_branch = event["repository"]["default_branch"].as_str();
                if branch.is_none_or(str::is_empty)
                    || default_branch.is_none_or(str::is_empty)
                    || event["deleted"].as_bool().unwrap_or(false)
                    || !valid_sha(sha)
                    || sha.bytes().all(|b| b == b'0')
                {
                    return Ok(vec![]);
                }
                (
                    std::slice::from_ref(event.get("repository").context("missing repository")?),
                    Some(sha),
                    branch == default_branch,
                )
            }
            ("installation", Some("created")) | ("installation_repositories", Some("added")) => {
                let rows = event
                    .get("repositories_added")
                    .or_else(|| event.get("repositories"));
                (
                    match rows {
                        Some(v) => v.as_array().context("invalid repository list")?.as_slice(),
                        None => &[],
                    },
                    None,
                    true,
                )
            }
            _ => return Ok(vec![]),
        };
        let mut jobs = Vec::new();
        for repository in repositories {
            ensure!(repository.is_object(), "invalid repository");
            let (Some(repo), Some(repo_id), Some(private)) = (
                repository["full_name"].as_str().filter(|s| valid_repo(s)),
                repository["id"].as_u64().filter(|i| *i > 0),
                repository["private"].as_bool(),
            ) else {
                continue;
            };
            let repo = repo.to_ascii_lowercase();
            if self
                .config
                .policy(&repo, repo_id, install, private)?
                .is_some()
            {
                jobs.push(Job {
                    repo,
                    repo_id,
                    install,
                    private,
                    sha: sha.map(str::to_owned),
                    default_branch,
                    occurrence: sha.is_none().then(|| occurrence.to_owned()),
                });
            }
        }
        Ok(jobs)
    }

    pub(crate) fn webhook(&self, event: &Value) -> Result<Value> {
        let status = |code: u16| Ok(json!({"statusCode":code}));
        if event["requestContext"]["http"]["method"] != "POST" {
            return status(405);
        }
        let raw = match event.get("body") {
            None => "",
            Some(v) => match v.as_str() {
                Some(s) => s,
                None => return status(400),
            },
        };
        let body = if event["isBase64Encoded"] == true {
            if raw.len() > MAX_BODY.div_ceil(3) * 4 {
                return status(413);
            }
            match STANDARD.decode(raw) {
                Ok(v) => Cow::Owned(v),
                Err(_) => return status(400),
            }
        } else {
            Cow::Borrowed(raw.as_bytes())
        };
        if body.len() > MAX_BODY {
            return status(413);
        }
        let header = |key: &str| {
            event["headers"]
                .as_object()
                .and_then(|headers| headers.iter().find(|(k, _)| k.eq_ignore_ascii_case(key)))
                .and_then(|(_, v)| v.as_str())
                .unwrap_or_default()
        };
        let signature = header("x-hub-signature-256")
            .strip_prefix("sha256=")
            .unwrap_or_default();
        let mut bytes = [0; 32];
        if signature.bytes().any(|b| b.is_ascii_uppercase())
            || hex::decode_to_slice(signature, &mut bytes).is_err()
        {
            return status(401);
        }
        let secret = self.services.secret(&self.config.webhook_secret)?;
        if hmac::verify(
            &hmac::Key::new(hmac::HMAC_SHA256, secret.as_bytes()),
            &body,
            &bytes,
        )
        .is_err()
        {
            return status(401);
        }
        let fingerprint = format!(
            "delivery#{}",
            hex::encode(digest::digest(&digest::SHA256, &body))
        );
        if !self.item(&fingerprint)?.is_null() {
            return status(200);
        }
        let payload = match serde_json::from_slice(&body) {
            Ok(v) => v,
            Err(_) => return status(400),
        };
        let jobs = match self.event_jobs(header("x-github-event"), &payload, &fingerprint) {
            Ok(v) => v,
            Err(_) => return status(400),
        };
        for job in &jobs {
            self.enqueue(job)?;
        }
        if !jobs.is_empty() {
            self.marker(&fingerprint, 7 * 86400)?;
        }
        status(202)
    }

    pub(crate) fn reconcile(&self) -> Result<()> {
        let now = self.services.now();
        let occurrence = format!("schedule#{}", now / 900);
        let limit = self
            .config
            .install_limit
            .parse::<u64>()
            .context("invalid installation hourly limit")?;
        let mut installations = BTreeMap::new();
        for (repo, rule) in &self.config.policies {
            installations
                .entry(rule.installation_id)
                .or_insert_with(Vec::new)
                .push((repo, rule));
        }
        for repositories in installations.values() {
            let (start, count) = sweep_window(now / 900, limit, repositories.len());
            for (repo, rule) in repositories.iter().cycle().skip(start).take(count).copied() {
                self.enqueue(&Job {
                    repo: repo.clone(),
                    install: rule.installation_id,
                    repo_id: rule.repository_id,
                    private: true,
                    sha: None,
                    default_branch: true,
                    occurrence: Some(occurrence.clone()),
                })?;
            }
        }
        let token = self
            .services
            .jwt(&self.config.private_key, &self.config.app_id)?;
        let mut path = Some("/app/hook/deliveries?per_page=100".to_owned());
        let mut visited = HashSet::new();
        let mut successes = HashSet::new();
        let mut failures = HashMap::new();
        while let Some(page) = path {
            ensure!(visited.insert(page.clone()), "repeated delivery cursor");
            let (deliveries, next) = self.services.delivery_page(&token, &page)?;
            let mut reached_cutoff = false;
            for delivery in deliveries.as_array().context("missing deliveries")? {
                let timestamp = OffsetDateTime::parse(
                    delivery["delivered_at"]
                        .as_str()
                        .context("missing delivery time")?,
                    &Rfc3339,
                )?
                .unix_timestamp();
                let age = now as i64 - timestamp;
                if age > 3 * 86400 {
                    reached_cutoff = true;
                    continue;
                }
                if !matches!(
                    delivery["event"].as_str(),
                    Some("push" | "installation" | "installation_repositories")
                ) {
                    continue;
                }
                let guid = delivery["guid"]
                    .as_str()
                    .context("missing delivery guid")?
                    .to_owned();
                if (200..300).contains(&delivery["status_code"].as_u64().unwrap_or_default()) {
                    successes.insert(guid);
                } else {
                    let id = delivery["id"].as_u64().context("missing delivery id")?;
                    let latest = failures.entry(guid).or_insert((timestamp, id));
                    *latest = (*latest).max((timestamp, id));
                }
            }
            path = if reached_cutoff { None } else { next };
        }
        let mut candidates: Vec<_> = failures
            .into_iter()
            .filter(|(guid, (timestamp, _))| {
                !successes.contains(guid) && now as i64 - timestamp >= 120
            })
            .map(|(_, attempt)| attempt)
            .collect();
        candidates.sort_unstable_by(|a, b| b.cmp(a));
        let mut errors = Vec::new();
        for (_, id) in candidates.into_iter().take(8) {
            if let Err(error) = self.services.github(
                &token,
                &format!("/app/hook/deliveries/{id}/attempts"),
                Some(&Value::Null),
            ) {
                errors.push(format!("{id}: {error}"));
            }
        }
        ensure!(
            errors.is_empty(),
            "redelivery request failures: {}",
            errors.join(", ")
        );
        Ok(())
    }
}
