use std::collections::HashMap;

use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use treewitness_core::{Backend, RECORD, VerifyError};

use crate::{
    service::{CHECK, Handlers, Job, VERSION, valid_repo, valid_sha},
    transport::Services,
};

const API_BUDGET: usize = 250;
/// Keep what Treewitness verified for ten years. GitHub can withdraw a verdict later, and a
/// record that expires first leaves a dormant repository without a way to pass again.
const VERIFIED_RETENTION: u64 = 3650 * 86400;
const REJECTION: &str = "The commit did not satisfy the quality-v1 record and signed ancestry policy.";

#[derive(Debug)]
struct BudgetExhausted;
impl std::fmt::Display for BudgetExhausted {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("verification exceeds the API request budget")
    }
}
impl std::error::Error for BudgetExhausted {}

struct Verification<'a, S> {
    app: &'a Handlers<S>,
    token: &'a str,
    marker_prefix: String,
    signature_prefix: String,
    default_branch: bool,
    remaining: usize,
    prefetched: HashMap<String, Value>,
}

impl<S: Services> Backend for Verification<'_, S> {
    type Error = anyhow::Error;
    fn get(&mut self, path: &str) -> Result<Value> {
        if let Some(value) = self.prefetched.remove(path) {
            return Ok(value);
        }
        self.remaining = self.remaining.checked_sub(1).ok_or(BudgetExhausted)?;
        self.app.services.github(self.token, path, None)
    }
    fn is_verified(&mut self, sha: &str) -> Result<bool> {
        Ok(!self
            .app
            .item(&format!("{}{sha}", self.marker_prefix))?
            .is_null())
    }
    fn mark_verified(&mut self, sha: &str) -> Result<()> {
        if !self.default_branch {
            return Ok(());
        }
        self.app
            .marker(&format!("{}{sha}", self.marker_prefix), VERIFIED_RETENTION)
    }
    fn was_signature_verified(&mut self, sha: &str) -> Result<bool> {
        Ok(!self
            .app
            .item(&format!("{}{sha}", self.signature_prefix))?
            .is_null())
    }
    fn record_signature(&mut self, sha: &str) -> Result<()> {
        if !self.default_branch {
            return Ok(());
        }
        self.app.marker(
            &format!("{}{sha}", self.signature_prefix),
            VERIFIED_RETENTION,
        )
    }
}

impl<S: Services> Handlers<S> {
    fn token_for(&self, job: &Job) -> Result<String> {
        let jwt = self
            .services
            .jwt(&self.config.private_key, &self.config.app_id)?;
        let response = self.services.github(&jwt, &format!("/app/installations/{}/access_tokens", job.install),
            Some(&json!({"repository_ids":[job.repo_id], "permissions":{"contents":"read", "checks":"write"}})))?;
        Ok(response["token"]
            .as_str()
            .context("missing installation token")?
            .to_owned())
    }

    pub(crate) fn claim(&self, key: &str, install: u64, owner: &str, charge: bool) -> Result<bool> {
        if self.item(key)?["done"]["BOOL"] == true {
            return Ok(false);
        }
        let now = self.services.now();
        let mut updates = vec![json!({"Put":{
            "TableName":self.config.table, "Item":{"pk":{"S":key},"owner":{"S":owner},
                "lease_until":{"N":(now + 360).to_string()},"expires_at":{"N":(now + 7*86400).to_string()}},
            "ConditionExpression":"attribute_not_exists(pk) OR (attribute_not_exists(done) AND lease_until < :now)",
            "ExpressionAttributeValues":{":now":{"N":now.to_string()}}
        }})];
        if charge {
            for (namespace, limit) in [
                (format!("install#{install}"), &self.config.install_limit),
                ("global".into(), &self.config.global_limit),
            ] {
                updates.push(json!({"Update":{
                    "TableName":self.config.table, "Key":{"pk":{"S":format!("quota#{namespace}#{}",now/3600)}},
                    "UpdateExpression":"SET expires_at = :ttl ADD #used :one",
                    "ConditionExpression":"attribute_not_exists(#used) OR #used < :limit",
                    "ExpressionAttributeNames":{"#used":"used"},
                    "ExpressionAttributeValues":{":ttl":{"N":(now+7200).to_string()},":one":{"N":"1"},":limit":{"N":limit}}
                }}));
            }
        }
        self.ddb("TransactWriteItems", json!({"TransactItems":updates}))?;
        Ok(true)
    }

    fn finish(&self, key: &str, owner: &str, sha: Option<&str>) -> Result<()> {
        let mut values = json!({":yes":{"BOOL":true},":owner":{"S":owner}});
        let mut update = "SET done = :yes";
        if let Some(sha) = sha {
            values[":sha"] = json!({"S":sha});
            update = "SET sha = :sha, done = :yes";
        }
        self.ddb(
            "UpdateItem",
            json!({"Key":{"pk":{"S":key}},"UpdateExpression":update,
            "ConditionExpression":"#owner = :owner","ExpressionAttributeNames":{"#owner":"owner"},
            "ExpressionAttributeValues":values}),
        )?;
        Ok(())
    }

    pub(crate) fn check(
        &self,
        token: &str,
        repo: &str,
        sha: &str,
        key: &str,
        conclusion: &str,
        summary: &str,
    ) -> Result<()> {
        let names = [
            (CHECK, CHECK),
            (
                "Treewitness / local-quality",
                "Treewitness%20%2F%20local-quality",
            ),
        ];
        for &(name, query) in &names[..1 + usize::from(self.config.dual_checks(repo))] {
            let path = format!(
                "/repos/{repo}/commits/{sha}/check-runs?check_name={query}&filter=all&per_page=100"
            );
            let existing = self.services.github(token, &path, None)?;
            let runs = existing["check_runs"]
                .as_array()
                .context("missing check runs")?;
            let app_id: u64 = self.config.app_id.parse()?;
            if runs.iter().any(|r| {
                r["name"] == name
                    && r["status"] == "completed"
                    && r["app"]["id"] == app_id
                    && r["external_id"] == key
                    && r["head_sha"] == sha
                    && r["conclusion"] == conclusion
            }) {
                continue;
            }
            ensure!(
                existing["total_count"]
                    .as_u64()
                    .context("missing check run count")?
                    <= runs.len() as u64,
                "check history exceeds pagination budget"
            );
            self.services.github(
                token,
                &format!("/repos/{repo}/check-runs"),
                Some(&json!({
                    "name":name, "head_sha":sha, "external_id":key, "status":"completed",
                    "conclusion":conclusion, "output":{"title":name,"summary":summary}
                })),
            )?;
        }
        Ok(())
    }

    pub(crate) fn process(&self, job: Job) -> Result<()> {
        let Job {
            ref repo,
            repo_id,
            install,
            private,
            ..
        } = job;
        ensure!(
            valid_repo(repo) && repo == &repo.to_ascii_lowercase() && repo_id > 0 && install > 0,
            "invalid job identity"
        );
        let Some(base) = self.config.policy(repo, repo_id, install, private)? else {
            return Ok(());
        };
        let scope = format!("{VERSION}#{install}#{repo_id}#{}", base.unwrap_or("root"));
        let owner = uuid::Uuid::new_v4().to_string();
        let mut token = None;
        let sha = match &job.sha {
            Some(sha) => sha.clone(),
            None => {
                let lookup = format!(
                    "resolve#{scope}#{}",
                    job.occurrence.as_ref().context("missing occurrence")?
                );
                let previous = self.item(&lookup)?;
                if let Some(previous) = previous["sha"]["S"].as_str() {
                    previous.to_owned()
                } else {
                    if !self.claim(&lookup, install, &owner, true)? {
                        return Ok(());
                    }
                    let t = self.token_for(&job)?;
                    let commits = match self.services.github(
                        &t,
                        &format!("/repos/{repo}/commits?per_page=1"),
                        None,
                    ) {
                        Ok(v) => v,
                        Err(e)
                            if matches!(
                                e.downcast_ref::<ureq::Error>(),
                                Some(ureq::Error::StatusCode(404 | 409))
                            ) =>
                        {
                            return self.finish(&lookup, &owner, None);
                        }
                        Err(e) => return Err(e),
                    };
                    token = Some(t);
                    let sha = commits[0]["sha"]
                        .as_str()
                        .filter(|s| valid_sha(s))
                        .context("invalid default branch head")?;
                    self.finish(&lookup, &owner, Some(sha))?;
                    sha.to_owned()
                }
            }
        };
        ensure!(valid_sha(&sha), "invalid commit ID");
        let namespace = if job.default_branch {
            "check"
        } else {
            "branch-check"
        };
        let mode = if self.config.dual_checks(repo) {
            "dual"
        } else {
            "primary"
        };
        let key = format!("{namespace}#{mode}#{scope}#{sha}");
        if !self.claim(&key, install, &owner, job.sha.is_some())? {
            return Ok(());
        }
        let token = match token {
            Some(t) => t,
            None => self.token_for(&job)?,
        };
        let metadata = self
            .services
            .github(&token, &format!("/repositories/{repo_id}"), None)?;
        if metadata["id"] != repo_id
            || !metadata["full_name"]
                .as_str()
                .is_some_and(|s| s.eq_ignore_ascii_case(repo))
            || self.config.policy(
                repo,
                repo_id,
                install,
                metadata["private"]
                    .as_bool()
                    .context("unknown repository visibility")?,
            )? != Some(base)
        {
            return self.finish(&key, &owner, None);
        }
        let mut backend = Verification {
            app: self,
            token: &token,
            marker_prefix: format!("ancestry#{scope}#"),
            signature_prefix: format!("signature#{repo_id}#"),
            default_branch: job.default_branch,
            remaining: API_BUDGET,
            prefetched: HashMap::new(),
        };
        if base.is_none() {
            let path = format!("/repos/{repo}/git/commits/{sha}");
            let commit = backend.get(&path)?;
            let root = commit["tree"]["sha"]
                .as_str()
                .filter(|s| valid_sha(s))
                .context("invalid commit tree ID")?;
            let tree_path = format!("/repos/{repo}/git/trees/{root}?recursive=1");
            let tree = backend.get(&tree_path)?;
            if tree["truncated"] != true
                && !tree["tree"]
                    .as_array()
                    .context("missing Git tree")?
                    .iter()
                    .any(|e| e["path"] == RECORD)
            {
                return self.finish(&key, &owner, None);
            }
            backend.prefetched.insert(path, commit);
            backend.prefetched.insert(tree_path, tree);
        }
        let (conclusion, summary) = match treewitness_core::verify(&mut backend, repo, &sha, base) {
            Ok(digest) => (
                "success",
                format!("Verified quality-v1 record and signed ancestry. Digest: {digest}."),
            ),
            Err(VerifyError::Backend(e)) if !e.is::<BudgetExhausted>() => return Err(e),
            Err(e) => ("failure", format!("{REJECTION} Reason: {e}.")),
        };
        self.check(&token, repo, &sha, &key, conclusion, &summary)?;
        self.finish(&key, &owner, None)
    }
}
