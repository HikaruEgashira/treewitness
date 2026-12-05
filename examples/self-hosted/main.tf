# Download local-quality.zip for the provided.al2023 x86_64 runtime from the pinned release.
variable "package_file" { type = string }
variable "package_sha256" { type = string }
variable "app_id" { type = string }
variable "app_private_key_secret_arn" { type = string }
variable "webhook_secret_arn" { type = string }
variable "repo_policies" {
  type = map(object({
    repository_id   = number
    installation_id = number
    trusted_base    = string
  }))
}

module "quality" {
  source                     = "../../terraform/modules/treewitness"
  app_id                     = var.app_id
  app_private_key_secret_arn = var.app_private_key_secret_arn
  webhook_secret_arn         = var.webhook_secret_arn
  repo_policies              = var.repo_policies
  public_enrollment          = false
  package_file               = var.package_file
  package_sha256             = var.package_sha256
}

output "webhook_url" {
  value = module.quality.webhook_url
}
