"""Treewitness GitHub App handlers for AWS Lambda."""

import base64
import binascii
import hashlib
import hmac
import json
import os
import re
import time
import uuid
from datetime import datetime
from functools import lru_cache
from urllib.error import HTTPError
from urllib.request import HTTPRedirectHandler, Request, build_opener

import treewitness_core as verifier

CHECK = "Treewitness / local-quality"
VERSION = "quality-v1-1"
SHA = re.compile(r"[0-9a-f]{40}")
NAME = re.compile(r"[A-Za-z0-9_.-]+/[A-Za-z0-9_.-]+")
MAX_BODY = 6 * 1024 * 1024
MAX_RESPONSE = 12 * 1024 * 1024
API_BUDGET = 250


@lru_cache
def aws(service):
    import boto3
    return boto3.client(service)


def secret(env):
    return aws("secretsmanager").get_secret_value(
        SecretId=os.environ[env], VersionStage="AWSCURRENT"
    )["SecretString"]


def table():
    return os.environ["STATE_TABLE"]


def get_item(key):
    return aws("dynamodb").get_item(
        TableName=table(), Key={"pk": {"S": key}}, ConsistentRead=True
    ).get("Item", {})


def put_marker(key, ttl):
    aws("dynamodb").put_item(TableName=table(), Item={
        "pk": {"S": key}, "expires_at": {"N": str(int(time.time()) + ttl)},
    })


def policies():
    return json.loads(os.environ["REPO_POLICIES"])


def select_policy(repo, repo_id, install, private):
    rules = policies()
    rule = rules.get(repo.lower())
    if rule is not None:
        if rule["installation_id"] == install and rule["repository_id"] == repo_id:
            base = rule["trusted_base"]
            if not SHA.fullmatch(base):
                raise ValueError("invalid configured trusted base")
            return True, base
        return False, None
    # A repository rename must not silently discard its anchor.
    if any(r["repository_id"] == repo_id for r in rules.values()):
        return False, None
    return os.environ.get("PUBLIC_ENROLLMENT") == "true" and private is False, None


def job_for(repository, install, sha):
    repo, repo_id, private = (repository.get(k) for k in ("full_name", "id", "private"))
    if not isinstance(repo, str) or not NAME.fullmatch(repo) or any(
        part in (".", "..") for part in repo.split("/")
    ):
        return None
    if type(repo_id) is not int or repo_id <= 0 or type(private) is not bool:
        return None
    if not select_policy(repo, repo_id, install, private)[0]:
        return None
    return {"repo": repo.lower(), "repo_id": repo_id, "install": install,
            "private": private, "sha": sha}


def event_jobs(kind, event):
    install = event.get("installation", {}).get("id")
    if type(install) is not int or install <= 0:
        return []
    if kind == "push":
        sha = event.get("after")
        if (event.get("ref") != "refs/heads/main" or event.get("deleted")
                or not isinstance(sha, str) or not SHA.fullmatch(sha) or sha == "0" * 40):
            return []
        repositories = [event["repository"]]
    elif ((kind == "installation" and event.get("action") == "created")
          or (kind == "installation_repositories" and event.get("action") == "added")):
        sha = None
        repositories = event.get("repositories_added", event.get("repositories", []))
    else:
        return []
    return [job for r in repositories if (job := job_for(r, install, sha))]


def enqueue(job):
    aws("sqs").send_message(QueueUrl=os.environ["QUEUE_URL"], MessageBody=json.dumps(job))


def webhook(event, context):
    method = event.get("requestContext", {}).get("http", {}).get("method")
    if method != "POST":
        return {"statusCode": 405}
    try:
        raw = event.get("body", "")
        body = base64.b64decode(raw, validate=True) if event.get("isBase64Encoded") else raw.encode()
    except (AttributeError, ValueError, binascii.Error):
        return {"statusCode": 400}
    if len(body) > MAX_BODY:
        return {"statusCode": 413}
    headers = {k.lower(): v for k, v in event.get("headers", {}).items()}
    signature = headers.get("x-hub-signature-256", "")
    if not re.fullmatch(r"sha256=[0-9a-f]{64}", signature):
        return {"statusCode": 401}
    expected = hmac.new(secret("WEBHOOK_SECRET_ARN").encode(), body, hashlib.sha256)
    if not hmac.compare_digest(signature[7:], expected.hexdigest()):
        return {"statusCode": 401}
    fingerprint = "delivery#" + hashlib.sha256(body).hexdigest()
    if get_item(fingerprint):
        return {"statusCode": 200}
    try:
        jobs = event_jobs(headers.get("x-github-event"), json.loads(body))
    except (ValueError, KeyError, TypeError, AttributeError):
        return {"statusCode": 400}
    for job in jobs:
        if job["sha"] is None:
            job["occurrence"] = fingerprint
        enqueue(job)
    # Never acknowledge a partial enqueue. Workers also deduplicate by commit.
    if jobs:
        put_marker(fingerprint, 7 * 86400)
    return {"statusCode": 202}


class NoRedirect(HTTPRedirectHandler):
    def redirect_request(self, req, fp, code, msg, headers, newurl):
        return None


def github(token, path, method="GET", payload=None):
    if not re.fullmatch(r"/(?:repos|repositories|app)(?:/[a-zA-Z0-9_.?=&%/@+-]+)?", path):
        raise ValueError("invalid GitHub API path")
    req = Request("https://api.github.com" + path, method=method, headers={
        "Authorization": "Bearer " + token, "Accept": "application/vnd.github+json",
        "Content-Type": "application/json", "X-GitHub-Api-Version": "2022-11-28",
        "User-Agent": "treewitness",
    }, data=None if payload is None else json.dumps(payload).encode())
    with build_opener(NoRedirect()).open(req, timeout=12) as response:
        data = response.read(MAX_RESPONSE + 1)
    if len(data) > MAX_RESPONSE:
        raise RuntimeError("GitHub response exceeds size budget")
    return json.loads(data) if data else None


def b64(data):
    return base64.urlsafe_b64encode(data).rstrip(b"=")


def jwt():
    from cryptography.hazmat.primitives import hashes, serialization
    from cryptography.hazmat.primitives.asymmetric import padding
    now = int(time.time())
    key = serialization.load_pem_private_key(secret("PRIVATE_KEY_SECRET_ARN").encode(), None)
    payload = {"iat": now - 60, "exp": now + 400, "iss": os.environ["APP_ID"]}
    message = b".".join((b64(b'{"alg":"RS256","typ":"JWT"}'), b64(json.dumps(payload).encode())))
    return (message + b"." + b64(key.sign(message, padding.PKCS1v15(), hashes.SHA256()))).decode()


def token_for(job):
    result = github(jwt(), f"/app/installations/{job['install']}/access_tokens", "POST", {
        "repository_ids": [job["repo_id"]], "permissions": {"contents": "read", "checks": "write"}
    })
    return result["token"]


def claim(key, install, owner, *, charge=True):
    now = int(time.time())
    ddb = aws("dynamodb")
    if get_item(key).get("done", {}).get("BOOL"):
        return False
    # One transaction covers both budgets and the lease. Retry spends budget only
    # when it acquires a fresh lease, even under concurrent Lambda invocations.
    updates = [{"Put": {
        "TableName": table(), "Item": {"pk": {"S": key}, "owner": {"S": owner},
                                      "lease_until": {"N": str(now + 360)},
                                      "expires_at": {"N": str(now + 7 * 86400)}},
        "ConditionExpression": "attribute_not_exists(pk) OR (attribute_not_exists(done) AND lease_until < :now)",
        "ExpressionAttributeValues": {":now": {"N": str(now)}},
    }}]
    for namespace, setting in ((f"install#{install}", "INSTALLATION_HOURLY_LIMIT"),
                               ("global", "GLOBAL_HOURLY_LIMIT")):
        updates.append({"Update": {
            "TableName": table(), "Key": {"pk": {"S": f"quota#{namespace}#{now // 3600}"}},
            "UpdateExpression": "SET expires_at = :ttl ADD #used :one",
            "ConditionExpression": "attribute_not_exists(#used) OR #used < :limit",
            "ExpressionAttributeNames": {"#used": "used"},
            "ExpressionAttributeValues": {":ttl": {"N": str(now + 7200)}, ":one": {"N": "1"},
                                          ":limit": {"N": os.environ[setting]}},
        }})
    ddb.transact_write_items(TransactItems=updates if charge else updates[:1])
    return True


def finish(key, owner):
    aws("dynamodb").update_item(
        TableName=table(), Key={"pk": {"S": key}},
        UpdateExpression="SET done = :yes", ConditionExpression="#owner = :owner",
        ExpressionAttributeNames={"#owner": "owner"},
        ExpressionAttributeValues={":yes": {"BOOL": True}, ":owner": {"S": owner}},
    )


def check(token, job, sha, ext, conclusion, summary):
    repo = job["repo"]
    path = f"/repos/{repo}/commits/{sha}/check-runs?check_name=Treewitness%20%2F%20local-quality&filter=all&per_page=100"
    existing = github(token, path)
    for run in existing["check_runs"]:
        if (run["app"]["id"] == int(os.environ["APP_ID"]) and run["external_id"] == ext
                and run["head_sha"] == sha and run["conclusion"] == conclusion):
            return
    if existing["total_count"] > len(existing["check_runs"]):
        raise RuntimeError("check history exceeds pagination budget")
    github(token, f"/repos/{repo}/check-runs", "POST", {
        "name": CHECK, "head_sha": sha, "external_id": ext, "status": "completed",
        "conclusion": conclusion, "output": {"title": CHECK, "summary": summary},
    })


def process(job):
    repo, repo_id, install = job["repo"], job["repo_id"], job["install"]
    allowed, base = select_policy(repo, repo_id, install, job["private"])
    if not allowed:
        return
    token = None
    sha = job["sha"]
    scope = f"{VERSION}#{install}#{repo_id}#{base or 'root'}"
    owner = str(uuid.uuid4())
    resolved = sha is None
    if resolved:
        lookup = f"resolve#{scope}#{job['occurrence']}"
        previous = get_item(lookup)
        sha = previous.get("sha", {}).get("S")
        if sha is None:
            if not claim(lookup, install, owner):
                return
            token = token_for(job)
            try:
                sha = github(token, f"/repos/{repo}/git/ref/heads/main")["object"]["sha"]
            except HTTPError as exc:
                if exc.code != 404:
                    raise
                finish(lookup, owner)
                return
            if not SHA.fullmatch(sha):
                raise ValueError("invalid main ref")
            aws("dynamodb").update_item(
                TableName=table(), Key={"pk": {"S": lookup}},
                UpdateExpression="SET sha = :sha, done = :done", ConditionExpression="#owner = :owner",
                ExpressionAttributeNames={"#owner": "owner"},
                ExpressionAttributeValues={":sha": {"S": sha}, ":done": {"BOOL": True},
                                            ":owner": {"S": owner}},
            )
    if not SHA.fullmatch(sha):
        raise ValueError("invalid commit ID")
    key = f"check#{scope}#{sha}"
    if not claim(key, install, owner, charge=not resolved):
        return
    token = token or token_for(job)
    metadata = github(token, f"/repositories/{repo_id}")
    if (metadata["id"] != repo_id or metadata["full_name"].lower() != repo
            or select_policy(repo, repo_id, install, metadata["private"]) != (True, base)):
        finish(key, owner)
        return
    remaining = API_BUDGET
    prefetched = {}

    def api(path):
        nonlocal remaining
        if path in prefetched:
            return prefetched[path]
        if remaining <= 0:
            raise verifier.Rejected("verification exceeds the API request budget")
        remaining -= 1
        return github(token, path)

    if base is None:
        # Read only raw Git objects; never resolve symlinks through Contents.
        # Reuse these reads when the signed ancestry and tree are verified.
        prefix = f"/repos/{repo}/git"
        commit_path = f"{prefix}/commits/{sha}"
        commit = prefetched[commit_path] = api(commit_path)
        tree_oid = verifier.oid(commit["tree"]["sha"])
        tree_path = f"{prefix}/trees/{tree_oid}?recursive=1"
        tree = prefetched[tree_path] = api(tree_path)
        if not any(entry["path"] == ".github/local-runs/quality" for entry in tree["tree"]):
            finish(key, owner)
            return
    prefix = f"ancestry#{scope}#"
    try:
        digest = verifier.verify(
            api, repo, sha, base, is_verified=lambda oid: bool(get_item(prefix + oid)),
            mark_verified=lambda oid: put_marker(prefix + oid, 90 * 86400),
        )
        conclusion, summary = "success", f"Verified quality-v1 record and signed ancestry. Digest: {digest}."
    except verifier.Rejected:
        conclusion, summary = "failure", "The commit did not satisfy the quality-v1 record and signed ancestry policy within the verification budget."
    check(token, job, sha, key, conclusion, summary)
    finish(key, owner)


def worker(event, context):
    for record in event["Records"]:
        process(json.loads(record["body"]))


def reconcile(event, context):
    for repo, rule in policies().items():
        enqueue({"repo": repo, "install": rule["installation_id"], "repo_id": rule["repository_id"],
                 "private": True, "sha": None, "occurrence": f"schedule#{int(time.time()) // 900}"})
    # Deliveries are newest first. A successful retry supersedes the original
    # failure. Bound work per sweep, including on a busy public installation.
    app_token = jwt()
    deliveries = github(app_token, "/app/hook/deliveries?per_page=100")
    seen = set()
    retries = 0
    for delivery in deliveries:
        guid = delivery["guid"]
        if guid in seen:
            continue
        seen.add(guid)
        timestamp = datetime.fromisoformat(delivery["delivered_at"]).timestamp()
        age = time.time() - timestamp
        if (delivery["event"] in ("push", "installation", "installation_repositories")
                and not 200 <= (delivery.get("status_code") or 0) < 300
                and 120 <= age <= 3 * 86400):
            github(app_token, f"/app/hook/deliveries/{int(delivery['id'])}/attempts", "POST")
            retries += 1
            if retries >= 8:
                break
