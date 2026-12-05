# Treewitness usage and operations

Treewitness publishes the GitHub check **Treewitness / local-quality** on the exact commit pushed to `main`. It reads Git objects through the GitHub API. Repository scripts, binaries, symlinks and submodules are never executed or followed. The check attests that the signed history contains a matching quality record. The signer is responsible for running the suite before creating that record.

## Use in a repository

Install the operator's public GitHub App for the selected repository and commit a `.github/local-runs/quality` record. The hosted design supports free, quota-limited checks for public repositories. This module can also be self-hosted in an AWS account. Hosted availability and the installation URL depend on the operator's registered App.

To produce a record, run the repository's quality suite on a clean checkout of the intended commit. After it passes, compute the digest of that commit with the following commands, commit the record with a verified signature, and push. Every other tracked file must match the tested tree.

```bash
set -euo pipefail
record=.github/local-runs/quality
digest=$(git ls-tree -rz --full-tree HEAD |
  RECORD="$record" perl -0ne 'print unless /\t\Q$ENV{RECORD}\E\x00\z/' |
  git hash-object --stdin)
mkdir -p "$(dirname "$record")"
printf 'quality-v1 %s\n' "$digest" > "$record"
```

The format uses the NUL-delimited output of `git ls-tree -rz --full-tree`. Modes, object types, blob or submodule IDs and full path bytes contribute to the digest. Only the record path is excluded. Treewitness reconstructs all tree object IDs to detect lossy API path decoding. A truncated or inconsistent tree fails verification.

Public onboarding verifies GitHub's signature verdict for every commit on the first-parent path, including the root. For an explicitly configured repository, the operator pins the installation ID, repository ID and trusted base commit. Each commit after that base must be verified and the base must be reachable through first parents. Repository content cannot override the operator's base. Configure GitHub rulesets to require this check from the specific Treewitness integration ID to prevent a check with the same name from another publisher satisfying policy.

## Deploy

The root of this repository is a Terraform module. Pin its Git source to a signed release tag or its full commit SHA. Download the matching release's `local-quality.zip` and validate its SHA-256 before deployment. Pass the local path and the base64-encoded raw digest as module inputs. The module checks the archive digest during planning. The example in `examples/` documents the inputs.

Use the public GitHub App manifest in `app-manifest.json` with the generated webhook URL in place of the placeholder. GitHub assigns the final App name and slug. Set up Secrets Manager entries for the App private key and webhook secret and pass only their ARNs to Terraform. Restrict administrative access to the App, signing key, verified-state table and Lambda code. The App needs read access to contents and write access to checks. GitHub grants metadata access automatically.

## Develop and release

Run `python -m unittest discover` with Python 3.11 or newer. Run `terraform init -backend=false` and `terraform validate` at the module root. Build the deployable Python 3.13 x86-64 archive with `python scripts/package.py`. A signed semantic-version tag triggers the release workflow to publish the archive and SHA256SUMS with the repository-scoped workflow token.

Released under the MIT License.

Check the released ZIP's GitHub artifact attestation with `gh attestation verify local-quality.zip --repo HikaruEgashira/treewitness`. Run `python scripts/check-history.py` with an authenticated GitHub CLI to verify the historical pleno-dlp fixture over the live API.

## Consumer input example

```hcl
module "treewitness" {
  source                     = "git::https://github.com/HikaruEgashira/treewitness.git?ref=v0.2.1"
  app_id                     = var.app_id
  app_private_key_secret_arn = var.app_private_key_secret_arn
  webhook_secret_arn         = var.webhook_secret_arn
  permissions_boundary       = var.permissions_boundary
  package_file               = "${path.root}/downloads/local-quality.zip"
  package_sha256             = var.reviewed_release_sha256_base64
  public_enrollment          = true
  repo_policies              = var.protected_repo_policies
}

output "webhook_url" {
  value = module.treewitness.webhook_url
}
```

The `repo_policies` map uses lowercase `owner/repo` keys. Each value has numeric `repository_id` and `installation_id` fields and a full lowercase `trusted_base` SHA. Set `public_enrollment = false` for an allowlist-only service. Deployments using customer-managed KMS keys can specify `app_private_key_kms_key_arn` and `webhook_kms_key_arn`.

Store the App private key as a PEM string and the webhook secret as raw text. Handlers read Secrets Manager's `AWSCURRENT` value. To rotate the App key, create a replacement in GitHub, update the secret, verify a delivery, then revoke the old key. For webhook-secret rotation, update GitHub and Secrets Manager together and redeliver any event rejected during the switch.

## Service limits and retries

Default admission is 60 jobs per installation and 600 jobs across the deployment per UTC hour. Quotas are shared across workers and apply to retries that acquire a fresh lease. An exhausted quota leaves a required check pending or absent. The SQS worker retries after the visibility timeout and moves exhausted messages to the dead-letter queue after six receives. Operators can redrive this queue after resolving a persistent fault. Admission limits bound verification work. AWS also bills the operator for ingress, rejected requests, storage and retries.

Each verification allows 250 GitHub verification API reads with a maximum of 12 MiB per response. A history longer than the budget needs a previously verified ancestor or, on an operator-managed installation, an explicitly reviewed trusted base. The scheduler reconciles configured repositories every 15 minutes and considers up to eight failed deliveries from the latest 100 webhook attempts per sweep. A public repository can trigger a fresh verification with another push to main. Check delivery is best-effort during service or GitHub outages.

## Client SDK and core

Each release contains the Linux Lambda deployment archive, the Python core wheel,
and a Python SDK wheel that depends on the matching core. Download both wheels
and SHA256SUMS from the same release. With all three artifacts in the current
directory, verify and install them in a Python 3.11+ virtual environment.

```sh
sha256sum -c SHA256SUMS
python -m pip install --no-index --find-links=. treewitness-sdk==0.2.1
```

After the client repository's quality suite passes on the tested commit, run
these commands from its root and sign the resulting record commit.

```sh
mkdir -p .github/local-runs
treewitness --revision HEAD > .github/local-runs/quality
```

Python callers can use `treewitness_sdk.record(repository, revision)` to obtain
the same bytes. To verify a pushed commit using the client's authenticated
GitHub CLI session, supply a read-only GitHub API transport.

```python
import json
import subprocess
from treewitness_sdk import verify

def github(path):
    return json.loads(subprocess.check_output(["gh", "api", path]))

digest = verify(github, "owner/repository", tip_commit_sha, trusted_base_sha)
```

Core-only consumers can install the core wheel and import
`treewitness_core.verify` directly.
