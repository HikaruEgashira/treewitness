//! Read-only verification of signed first-parent history and quality-v1 records.
use serde_json::Value;
use sha1::{Digest, Sha1};
use std::collections::{HashMap, HashSet};
use std::fmt;

pub const RECORD: &str = ".github/local-runs/quality";

/// The caller scopes cached successes to repository identity, policy version, and base.
pub trait Backend {
    type Error;
    fn get(&mut self, path: &str) -> Result<Value, Self::Error>;
    fn is_verified(&mut self, _sha: &str) -> Result<bool, Self::Error> {
        Ok(false)
    }
    fn mark_verified(&mut self, _sha: &str) -> Result<(), Self::Error> {
        Ok(())
    }
    /// Whether this verifier recorded an earlier `verified=true` verdict for this one commit.
    /// Unlike `is_verified`, it says nothing about the ancestors.
    fn was_signature_verified(&mut self, _sha: &str) -> Result<bool, Self::Error> {
        Ok(false)
    }
    /// Record that GitHub currently reports `verified=true` for this one commit.
    fn record_signature(&mut self, _sha: &str) -> Result<(), Self::Error> {
        Ok(())
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum VerifyError<E> {
    Rejected(&'static str),
    /// A first-parent commit without a verified signature. `reason` is GitHub's
    /// `verification.reason`, or `unknown` when that is not a short identifier.
    Unverified {
        sha: String,
        reason: String,
    },
    /// The committed record does not name `digest`, the digest of the committed tree.
    RecordMismatch {
        digest: String,
    },
    Backend(E),
}

impl<E: fmt::Display> fmt::Display for VerifyError<E> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Rejected(reason) => f.write_str(reason),
            Self::Unverified { sha, reason } => write!(
                f,
                "unverified commit on first-parent path: {sha} (verification.reason: {reason})"
            ),
            Self::RecordMismatch { digest } => write!(
                f,
                "quality record mismatch: the committed tree has digest {digest}"
            ),
            Self::Backend(error) => error.fmt(f),
        }
    }
}

impl<E: std::error::Error + 'static> std::error::Error for VerifyError<E> {}

/// Keep untrusted text out of messages: only short `[A-Za-z0-9_]` reasons pass.
fn verification_reason(commit: &Value) -> String {
    commit["verification"]["reason"]
        .as_str()
        .filter(|s| {
            (1..=64).contains(&s.len())
                && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
        })
        .unwrap_or("unknown")
        .to_owned()
}

pub fn oid(value: &str) -> Result<&str, &'static str> {
    if value.len() == 40
        && value
            .bytes()
            .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
    {
        Ok(value)
    } else {
        Err("invalid Git object ID")
    }
}

fn hasher(kind: &str, length: usize) -> Sha1 {
    let mut hash = Sha1::new();
    hash.update(kind);
    hash.update(b" ");
    hash.update(length.to_string());
    hash.update([0]);
    hash
}

pub fn object_hash(kind: &str, data: &[u8]) -> String {
    let mut hash = hasher(kind, data.len());
    hash.update(data);
    hex::encode(hash.finalize())
}

struct Entry<'a> {
    path: &'a str,
    name: &'a str,
    mode: &'a str,
    kind: &'a str,
    sha: &'a str,
    raw_sha: [u8; 20],
}

impl<'a> Entry<'a> {
    fn parse(value: &'a Value) -> Result<Self, &'static str> {
        let path = value["path"].as_str().ok_or("unrepresentable Git path")?;
        if path.contains('\0') || path.split('/').any(|c| matches!(c, "" | "." | "..")) {
            return Err("invalid or duplicate Git path");
        }
        let mode = value["mode"].as_str().unwrap_or("");
        let kind = value["type"].as_str().unwrap_or("");
        if !matches!(
            (mode, kind),
            ("040000", "tree") | ("100644" | "100755" | "120000", "blob") | ("160000", "commit")
        ) {
            return Err("invalid Git entry mode or type");
        }
        let sha = oid(value["sha"].as_str().unwrap_or(""))?;
        let mut raw_sha = [0; 20];
        hex::decode_to_slice(sha, &mut raw_sha).map_err(|_| "invalid Git object ID")?;
        Ok(Self {
            path,
            name: path.rsplit('/').next().unwrap_or(path),
            mode,
            kind,
            sha,
            raw_sha,
        })
    }

    fn sort_key(&self) -> impl Iterator<Item = u8> + '_ {
        self.name
            .bytes()
            .chain((self.kind == "tree").then_some(b'/'))
    }
}

/// Return the digest of the tree and whether the committed record names it.
fn check_tree(tree: &Value, root: &str) -> Result<(String, bool), &'static str> {
    if tree["sha"].as_str() != Some(root) || tree["truncated"].as_bool() != Some(false) {
        return Err("incomplete Git tree");
    }
    let rows = tree["tree"].as_array().ok_or("incomplete Git tree")?;
    let mut entries = Vec::with_capacity(rows.len());
    let mut directories = HashMap::from([("", root)]);
    let mut children: HashMap<&str, Vec<usize>> = HashMap::new();
    for value in rows {
        let entry = Entry::parse(value)?;
        if entry.kind == "tree" {
            directories.insert(entry.path, entry.sha);
        }
        let parent = entry.path.rsplit_once('/').map_or("", |(parent, _)| parent);
        children.entry(parent).or_default().push(entries.len());
        entries.push(entry);
    }
    for (path, expected) in directories {
        let mut group = children.remove(path).unwrap_or_default();
        group.sort_unstable_by(|&a, &b| entries[a].sort_key().cmp(entries[b].sort_key()));
        let length = group
            .iter()
            .map(|&i| {
                let e = &entries[i];
                e.mode.trim_start_matches('0').len() + e.name.len() + 22
            })
            .sum();
        let mut hash = hasher("tree", length);
        for i in group {
            let e = &entries[i];
            hash.update(e.mode.trim_start_matches('0'));
            hash.update(b" ");
            hash.update(e.name);
            hash.update([0]);
            hash.update(e.raw_sha);
        }
        if hex::encode(hash.finalize()) != expected {
            return Err("Git tree content mismatch");
        }
    }
    if !children.is_empty() {
        return Err("missing parent tree");
    }
    entries.sort_unstable_by(|a, b| a.path.cmp(b.path));
    if entries.windows(2).any(|pair| pair[0].path == pair[1].path) {
        return Err("invalid or duplicate Git path");
    }
    let record = entries
        .binary_search_by(|e| e.path.cmp(RECORD))
        .ok()
        .map(|i| &entries[i])
        .filter(|e| e.kind == "blob")
        .ok_or("missing quality record")?;
    let leaves = entries
        .iter()
        .filter(|e| e.kind != "tree" && e.path != RECORD);
    let length = leaves
        .clone()
        .map(|e| e.mode.len() + e.kind.len() + e.sha.len() + e.path.len() + 4)
        .sum();
    let mut hash = hasher("blob", length);
    for e in leaves {
        hash.update(e.mode);
        hash.update(b" ");
        hash.update(e.kind);
        hash.update(b" ");
        hash.update(e.sha);
        hash.update(b"\t");
        hash.update(e.path);
        hash.update([0]);
    }
    let digest = hex::encode(hash.finalize());
    let matches =
        object_hash("blob", format!("quality-v1 {digest}\n").as_bytes()) == record.sha;
    Ok((digest, matches))
}

/// Verify the record at the tip and all first-parent signatures after the trusted base.
/// With no base, verification includes the root. Backend errors propagate for retry.
/// The tip needs a current `verified=true` verdict. An ancestor may instead have a verdict that
/// the backend recorded earlier, because GitHub can later withdraw it (for example `unknown_key`).
pub fn verify<B: Backend>(
    backend: &mut B,
    repo: &str,
    sha: &str,
    base: Option<&str>,
) -> Result<String, VerifyError<B::Error>> {
    use VerifyError::{Backend, RecordMismatch, Rejected, Unverified};
    let valid_part = |s: &str| {
        !matches!(s, "" | "." | "..")
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b))
    };
    if !repo
        .split_once('/')
        .is_some_and(|(a, b)| valid_part(a) && valid_part(b))
    {
        return Err(Rejected("invalid repository"));
    }
    let mut current = oid(sha).map_err(Rejected)?.to_owned();
    let base = base.map(oid).transpose().map_err(Rejected)?;
    if Some(sha) == base {
        return Err(Rejected("tip must follow the configured trusted base"));
    }
    let prefix = format!("/repos/{repo}/git");
    let mut root = None;
    let mut seen = HashSet::new();
    while Some(current.as_str()) != base {
        if !seen.insert(current.clone()) {
            return Err(Rejected("cycle in first-parent history"));
        }
        if root.is_some() && backend.is_verified(&current).map_err(Backend)? {
            break;
        }
        let commit = backend
            .get(&format!("{prefix}/commits/{current}"))
            .map_err(Backend)?;
        if commit["sha"].as_str() != Some(&current) {
            return Err(Rejected(
                "commit response does not match the requested commit",
            ));
        }
        if commit["verification"]["verified"].as_bool() == Some(true) {
            backend.record_signature(&current).map_err(Backend)?;
        } else if root.is_none()
            || !backend.was_signature_verified(&current).map_err(Backend)?
        {
            return Err(Unverified {
                reason: verification_reason(&commit),
                sha: current,
            });
        }
        if root.is_none() {
            root = Some(
                oid(commit["tree"]["sha"].as_str().unwrap_or(""))
                    .map_err(Rejected)?
                    .to_owned(),
            );
        }
        let parents = commit["parents"]
            .as_array()
            .ok_or(Rejected("invalid commit parents"))?;
        let Some(first) = parents.first() else {
            if base.is_some() {
                return Err(Rejected("configured base missing on first-parent path"));
            }
            break;
        };
        current = oid(first["sha"].as_str().unwrap_or(""))
            .map_err(Rejected)?
            .to_owned();
    }
    let root = root.ok_or(Rejected("missing tip tree"))?;
    let tree = backend
        .get(&format!("{prefix}/trees/{root}?recursive=1"))
        .map_err(Backend)?;
    let (digest, matches) = check_tree(&tree, &root).map_err(Rejected)?;
    if !matches {
        return Err(RecordMismatch { digest });
    }
    backend.mark_verified(sha).map_err(Backend)?;
    Ok(digest)
}
