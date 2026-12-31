# Treewitness GitHub App usage and operations

This guide covers the GitHub App and its quality-v1 record. They stay available to repositories that already use them and get no new features. New setups should [verify signed test results](verify.md) instead.

Treewitness publishes the GitHub check **Treewitness** on the exact commit pushed to any branch in the installation repository. Work branches can read ancestry checkpoints but never write them or change the trusted base. Separate deduplication keys allow default-branch verification of the same commit. It reads Git objects through the GitHub API. Repository scripts, binaries, symlinks and submodules are never executed or followed. The check attests that the signed history contains a matching quality record. The signer is responsible for running the suite before creating that record.

## Deployment gate for GitHub Free private repositories

The official App must already cover the private repository under an operator-approved policy. This action does not enroll repositories or prevent merges. It stops subsequent deployment steps in this workflow only. Protect workflow edits and deploy exactly the verified SHA. Use a trusted runner with Python 3 and GitHub CLI and pin the action to a reviewed release commit in production.

```yaml
on:
  push:
    branches: [main]
permissions:
  checks: read
jobs:
  gate:
    runs-on: ubuntu-latest
    steps:
      - uses: HikaruEgashira/treewitness/app-gate@v0.6.0
        with:
          sha: ${{ github.sha }}
  deploy:
    needs: gate
    runs-on: ubuntu-latest
    steps:
      - run: echo "Deploy $GITHUB_SHA here"
```

Before v0.6.0 this action was `HikaruEgashira/treewitness` without `/app-gate`. The SHA defaults to `github.sha` (a synthetic merge commit on many PR events). Only the highest-ID `Treewitness` run from App 6070083 for this repository and SHA can pass. Missing or pending results wait up to 120 seconds; API errors and completed non-success results fail the job.

Set `legacy_check_repositories = ["Example/code"]` to publish both `Treewitness` and `Treewitness / local-quality` only for listed repositories. Names match the entire owner/repository pair without regard to case. The default set is empty. `emit_legacy_check = true` overrides the list and enables both names everywhere. Confirm both checks on a fresh push, migrate workflows and required checks to the new name and App, then remove the repository from the set.

## Use in a repository

Install the operator's public GitHub App for the selected repository and commit a `.github/local-runs/quality` record. The hosted design supports free, quota-limited checks for public repositories. This module can also be self-hosted in an AWS account. Hosted availability and the installation URL depend on the operator's registered App.

To produce a record, run the repository's quality suite on a clean checkout of the intended commit. After it passes, compute the digest of that commit with the following commands, commit the record with a verified signature, and push. Every other tracked file must match the tested tree.

```bash
set -euo pipefail
mkdir -p .github/local-runs
treewitness --revision HEAD --output .github/local-runs/quality
```

The format uses the NUL-delimited output of `git ls-tree -rz --full-tree`. Modes, object types, blob or submodule IDs and full path bytes contribute to the digest. Only the record path is excluded. Treewitness reconstructs all tree object IDs to detect lossy API path decoding. A truncated or inconsistent tree fails verification.

Public onboarding verifies GitHub's signature verdict for every commit on the first-parent path, including the root. A failed check states the reason in its output: the digest of the committed tree if the record does not match, or the commit SHA and GitHub's `verification.reason` if a signature is unverified. For an explicitly configured repository, the operator pins the installation ID, repository ID and trusted base commit. Each commit after that base must be verified and the base must be reachable through first parents. Repository content cannot override the operator's base. Configure GitHub rulesets to require this check from the specific Treewitness integration ID to prevent a check with the same name from another publisher satisfying policy.

### When GitHub withdraws a signature verdict

GitHub can later change a commit from `verified=true` to, for example, `unknown_key`. Treewitness records each `verified=true` verdict that it reads while it verifies a default branch, per repository and commit. An ancestor with such a record still counts as signed. Its own ancestors are still checked. Successful default-branch tips are recorded separately as ancestry checkpoints, and verification stops there. Both records are kept for ten years.

The commit under verification always needs a current `verified=true` verdict. If the verdict changed before Treewitness read it, the history keeps failing. The operator must then configure a reviewed `trusted_base` after that commit.

A record mismatch often means that the record was computed on a different tree than the pushed one. For example, an environment that drops symbolic links gives another digest. To compare, run `treewitness --revision <sha>` in a full clone of the pushed commit.

## Deploy

The Terraform module lives in `terraform/modules/treewitness`. Pin its Git source to a signed release tag or its full commit SHA. Download the matching release's `local-quality.zip` and validate its SHA-256 before deployment. Pass the local path and the base64-encoded raw digest as module inputs. The module checks the archive digest during planning.

Use the public GitHub App manifest in `app-manifest.json` with the generated webhook URL in place of the placeholder. GitHub assigns the final App name and slug. Set up Secrets Manager entries for the App private key and webhook secret and pass only their ARNs to Terraform. Restrict administrative access to the App, signing key, verified-state table and Lambda code. The App needs read access to contents and write access to checks. GitHub grants metadata access automatically.

## Develop and release

Use Nix with flakes enabled from the repository root. The committed `flake.lock` pins the developer shell used by the release workflow.

```sh
nix flake check
nix develop --command cargo test --locked --workspace
nix develop --command terraform -chdir=terraform/modules/treewitness init -backend=false
nix develop --command terraform -chdir=terraform/modules/treewitness validate
```

On x86-64 Linux the flake supplies the Rust musl target and C linker. Build the static musl client and Lambda archive together. On macOS, pass `aarch64-apple-darwin` or `x86_64-apple-darwin` to build the corresponding client.

```sh
nix develop --command cargo run --locked -p xtask -- distribution x86_64-unknown-linux-musl
```

Merging a change of `version` in `Cargo.toml` to main releases it: after the build passes, `release.yml` tags the commit and runs again on the tag. The release requires a signed commit on main. It publishes the native Lambda archive, standalone clients, crate archives and SHA256SUMS in an immutable GitHub release. Verify the archive with `gh attestation verify local-quality.zip --repo HikaruEgashira/treewitness`. Run `treewitness check-history` with an authenticated GitHub CLI to verify the historical pleno-dlp fixture over the live API.

## Consumer input example

```hcl
module "treewitness" {
  source                     = "git::https://github.com/HikaruEgashira/treewitness.git//terraform/modules/treewitness?ref=v0.3.0"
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

The module normalizes `owner/repo` keys to lowercase and rejects entries that differ only by case. Each value has numeric `repository_id` and `installation_id` fields and a full lowercase `trusted_base` SHA. Set `public_enrollment = false` for an allowlist-only service. Deployments using customer-managed KMS keys can specify `app_private_key_kms_key_arn` and `webhook_kms_key_arn`.

Store the App private key as a PEM string and the webhook secret as raw text. Handlers read Secrets Manager's `AWSCURRENT` value. To rotate the App key, create a replacement in GitHub, update the secret, verify a delivery, then revoke the old key. For webhook-secret rotation, update GitHub and Secrets Manager together and redeliver any event rejected during the switch.

## Service limits and retries

Default admission is 60 jobs per installation and 600 jobs across the deployment per UTC hour. Quotas are shared across workers and apply to retries that acquire a fresh lease. An exhausted quota leaves a required check pending or absent. The SQS worker retries after the visibility timeout and moves exhausted messages to the dead-letter queue after six receives. Operators can redrive this queue after resolving a persistent fault. Admission limits bound verification work. AWS also bills the operator for ingress, rejected requests, storage and retries.

Each verification allows 250 GitHub verification API reads with a maximum of 12 MiB per response. A history longer than the budget needs a previously verified ancestor or, on an operator-managed installation, an explicitly reviewed trusted base. Every 15 minutes the scheduler rotates through each installation’s configured repositories. Under a stable configuration these background checks consume at most one quarter of its hourly quota. Each sweep also considers up to eight failed deliveries from the last three days. A public repository can trigger a fresh verification with another branch push. Check delivery is best-effort during service or GitHub outages.

## Client SDK and core

Use the [setup instructions](../skills/setup-treewitness/SKILL.md) to install the native CLI for Linux x86-64 or macOS on Intel and Apple Silicon. Run the quality suite on a clean checkout of the tested commit, then create the record.

```sh
mkdir -p .github/local-runs
treewitness --revision HEAD --output .github/local-runs/quality
```

Rust callers can depend on `treewitness-sdk` to generate a record, or on `treewitness-core` to verify a commit with their own authenticated GitHub transport. Both are available from the signed Git tag.

```toml
[dependencies]
treewitness-sdk = { git = "https://github.com/HikaruEgashira/treewitness", tag = "v0.3.0" }
```

```rust
let bytes = treewitness_sdk::record(".", "HEAD")?;
```

The verifier accepts a `Backend` implementation, repository name, head SHA and optional trusted base. The backend fetches GitHub API objects and can persist verified ancestors. The App crate supplies the hosted handlers and the native Lambda bootstrap.

Release downloads also include the three Cargo source archives. To install the CLI from those archives, download and attest the SDK and core archives from the same release. Cargo obtains third-party dependencies from crates.io.

```sh
version=0.3.0
tar xf "treewitness-core-$version.crate"
tar xf "treewitness-sdk-$version.crate"
cargo install --locked --path "treewitness-sdk-$version" \
  --config "patch.crates-io.treewitness-core.path='$PWD/treewitness-core-$version'"
```

## CLI performance

These are medians of 31 fresh processes per client and fixture on an Apple M5 Ultra running macOS 27.2, Git 2.56.0, CPython 3.13.17 (published v0.2.1 CLI) and rustc 1.99.0 (release profile). A warm-up run populated the filesystem cache and checked identical record bytes. Trials alternated client order and used local Git objects. Wall time uses a monotonic clock. CPU is user plus system time and RSS is the kernel peak from wait4. Each table entry gives the v0.2.1 value followed by the Rust value.

| Input | Wall (ms) | CPU (ms) | Peak RSS (MiB) |
| --- | ---: | ---: | ---: |
| CLI help | 24.739 → 2.534 | 22.440 → 1.734 | 21.688 → 2.359 |
| Treewitness at bc08ce4, 23 leaves | 22.995 → 6.429 | 21.169 → 5.467 | 21.500 → 8.344 |
| pleno-dlp at 66f6f5f, 2,184 leaves | 26.135 → 9.074 | 24.298 → 8.138 | 22.891 → 10.016 |
| Synthetic tree, 100,000 leaves | 58.892 → 25.793 | 58.461 → 27.072 | 65.375 → 10.938 |

For larger installations, set the Terraform module input `policy_layer = true`. Terraform packages the operator's repository policies and legacy check repository list in separate files in a private Lambda layer. All three functions mount the same immutable version. The worker reads the list at startup without a network request. Inline deployments check the serialized worker environment against a conservative size budget before applying. The deployment role needs permission to publish, read and delete versions of the module's `<name>-policies` layer.
