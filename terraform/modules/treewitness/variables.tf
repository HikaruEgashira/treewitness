variable "name" {
  description = "Prefix for resources. Use a distinct name for each deployment."
  type        = string
  default     = "treewitness"
  validation {
    condition     = can(regex("^[a-zA-Z0-9_-]{1,44}$", var.name))
    error_message = "Use 1–44 letters, numbers, hyphens or underscores."
  }
}

variable "app_id" {
  type        = string
  description = "Numeric GitHub App ID."
  validation {
    condition     = can(regex("^[1-9][0-9]*$", var.app_id))
    error_message = "The GitHub App ID must be a positive decimal integer."
  }
}

variable "app_private_key_secret_arn" {
  type        = string
  description = "Full ARN of the Secrets Manager secret containing the GitHub App private key."
  validation {
    condition     = can(regex("^arn:aws[a-z0-9-]*:secretsmanager:[a-z0-9-]+:[0-9]{12}:secret:[a-zA-Z0-9/_+=.@-]+-[a-zA-Z0-9]{6}$", var.app_private_key_secret_arn))
    error_message = "Specify a full resource ARN with an exact resource identifier."
  }
}

variable "webhook_secret_arn" {
  type        = string
  description = "Full ARN of the Secrets Manager webhook signing secret."
  validation {
    condition     = can(regex("^arn:aws[a-z0-9-]*:secretsmanager:[a-z0-9-]+:[0-9]{12}:secret:[a-zA-Z0-9/_+=.@-]+-[a-zA-Z0-9]{6}$", var.webhook_secret_arn))
    error_message = "Specify a full resource ARN with an exact resource identifier."
  }
}

variable "app_private_key_kms_key_arn" {
  type        = string
  default     = null
  description = "Customer-managed KMS key ARN for the App key secret, if applicable."
  validation {
    condition     = var.app_private_key_kms_key_arn == null || can(regex("^arn:aws[a-z0-9-]*:kms:[a-z0-9-]+:[0-9]{12}:key/[a-zA-Z0-9-]+$", var.app_private_key_kms_key_arn))
    error_message = "Specify a full resource ARN with an exact resource identifier."
  }
}

variable "webhook_kms_key_arn" {
  type        = string
  default     = null
  description = "Customer-managed KMS key ARN for the webhook secret, if applicable."
  validation {
    condition     = var.webhook_kms_key_arn == null || can(regex("^arn:aws[a-z0-9-]*:kms:[a-z0-9-]+:[0-9]{12}:key/[a-zA-Z0-9-]+$", var.webhook_kms_key_arn))
    error_message = "Specify a full resource ARN with an exact resource identifier."
  }
}

variable "repo_policies" {
  description = "Immutable repository and installation identities and trusted first-parent baseline, keyed by case-insensitive owner/repo."
  type = map(object({
    repository_id   = number
    installation_id = number
    trusted_base    = string
  }))
  default = {}
  validation {
    condition     = length(distinct([for name in keys(var.repo_policies) : lower(name)])) == length(var.repo_policies)
    error_message = "Repository names must be unique after lowercasing."
  }
  validation {
    condition = alltrue([for name, policy in var.repo_policies :
      can(regex("^[a-zA-Z0-9-]+/[a-zA-Z0-9_.-]+$", name)) &&
      can(regex("^[0-9a-f]{40}$", policy.trusted_base)) &&
      policy.repository_id > 0 && floor(policy.repository_id) == policy.repository_id &&
      policy.installation_id > 0 && floor(policy.installation_id) == policy.installation_id
    ]) && length(distinct([for policy in values(var.repo_policies) : policy.repository_id])) == length(var.repo_policies)
    error_message = "Use owner/repo, a full lowercase commit SHA, positive integer IDs, and one policy per repository ID."
  }
}

variable "public_enrollment" {
  type        = bool
  default     = false
  description = "Accept eligible repositories outside repo_policies. Enable for a public hosted App."
}

variable "package_file" {
  type        = string
  description = "Path on the Terraform runner to the Lambda deployment zip from the pinned release."
}

variable "package_sha256" {
  type        = string
  description = "Independently pinned base64-encoded SHA-256 digest of the release zip."
  validation {
    condition     = can(regex("^[A-Za-z0-9+/]{43}=$", var.package_sha256))
    error_message = "Set the base64-encoded 32-byte SHA-256 digest of the release zip."
  }
}

variable "installation_hourly_limit" {
  type        = number
  default     = 60
  description = "Maximum admitted jobs per installation per UTC hour."
  validation {
    condition     = var.installation_hourly_limit >= 1 && floor(var.installation_hourly_limit) == var.installation_hourly_limit
    error_message = "Specify a positive integer."
  }
}

variable "global_hourly_limit" {
  type        = number
  default     = 600
  description = "Maximum admitted jobs across installations per UTC hour."
  validation {
    condition     = var.global_hourly_limit >= 1 && floor(var.global_hourly_limit) == var.global_hourly_limit
    error_message = "Specify a positive integer."
  }
}

variable "permissions_boundary" {
  type        = string
  default     = null
  description = "IAM managed policy ARN to apply as the permissions boundary on every Lambda execution role."
  validation {
    condition     = var.permissions_boundary == null || can(regex("^arn:aws[a-z0-9-]*:iam::(aws|[0-9]{12}):policy/[^[:space:]*?]+$", var.permissions_boundary))
    error_message = "Set permissions_boundary to the ARN of an IAM managed policy."
  }
}

variable "policy_layer" {
  type        = bool
  description = "Load repository policies from a private, versioned Lambda layer to support policy maps larger than the environment variable limit."
  default     = false
}

variable "emit_legacy_check" {
  type    = bool
  default = false
}

variable "legacy_check_repositories" {
  type        = set(string)
  default     = []
  description = "Exact owner/repository names that also need the legacy check, matched case-insensitively."
  validation {
    condition     = alltrue([for repo in var.legacy_check_repositories : can(regex("^[a-zA-Z0-9-]+/[a-zA-Z0-9_.-]+$", repo))])
    error_message = "Use owner/repository names without wildcards."
  }
}

variable "sweep_excluded_repository_ids" {
  description = "Repository IDs omitted from periodic default branch checks only. Push verification keeps all policies."
  type        = set(number)
  default     = []
}
