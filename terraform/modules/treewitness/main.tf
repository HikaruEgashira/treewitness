data "aws_partition" "current" {}
data "aws_region" "current" {}

locals {
  functions = {
    webhook   = { timeout = 15, concurrency = 4, memory = 256 }
    worker    = { timeout = 300, concurrency = 2, memory = 512 }
    reconcile = { timeout = 120, concurrency = 1, memory = 256 }
  }
  legacy_repositories = join(",", sort(tolist(var.legacy_check_repositories)))
  worker_env = merge({
    EMIT_LEGACY_CHECK         = tostring(var.emit_legacy_check)
    APP_ID                    = var.app_id
    PRIVATE_KEY_SECRET_ARN    = var.app_private_key_secret_arn
    STATE_TABLE               = aws_dynamodb_table.state.name
    INSTALLATION_HOURLY_LIMIT = tostring(var.installation_hourly_limit)
    GLOBAL_HOURLY_LIMIT       = tostring(var.global_hourly_limit)
  }, var.policy_layer ? { LEGACY_CHECK_REPOSITORIES_FILE = "/opt/treewitness/legacy-repositories" } : { LEGACY_CHECK_REPOSITORIES = local.legacy_repositories })
  policy_json = jsonencode({ for name, policy in var.repo_policies : lower(name) => policy })
  sweep_json  = jsonencode({ for name, policy in var.repo_policies : lower(name) => policy if !contains(var.sweep_excluded_repository_ids, policy.repository_id) })
  split_sweep = local.sweep_json != local.policy_json
  sweep_env   = var.policy_layer ? { REPO_POLICIES_FILE = "/opt/treewitness/sweep.json" } : { REPO_POLICIES = local.sweep_json }
  common_env = merge(
    { PUBLIC_ENROLLMENT = tostring(var.public_enrollment) },
    var.policy_layer ? { REPO_POLICIES_FILE = "/opt/treewitness/policies.json" } : { REPO_POLICIES = local.policy_json }
  )
  function_env = {
    worker = local.worker_env
    webhook = {
      STATE_TABLE        = aws_dynamodb_table.state.name
      WEBHOOK_SECRET_ARN = var.webhook_secret_arn
      QUEUE_URL          = aws_sqs_queue.jobs.url
    }
    reconcile = merge({
      INSTALLATION_HOURLY_LIMIT = tostring(var.installation_hourly_limit)
      APP_ID                    = var.app_id
      PRIVATE_KEY_SECRET_ARN    = var.app_private_key_secret_arn
      QUEUE_URL                 = aws_sqs_queue.jobs.url
    }, local.split_sweep ? local.sweep_env : {})
  }
}

resource "aws_dynamodb_table" "state" {
  name         = "${var.name}-state"
  billing_mode = "PAY_PER_REQUEST"
  hash_key     = "pk"
  attribute {
    name = "pk"
    type = "S"
  }
  ttl {
    attribute_name = "expires_at"
    enabled        = true
  }
}

resource "aws_sqs_queue" "failed" {
  name                      = "${var.name}-failed"
  message_retention_seconds = 1209600
  sqs_managed_sse_enabled   = true
}

resource "aws_sqs_queue" "jobs" {
  name                       = "${var.name}-jobs"
  visibility_timeout_seconds = 6 * local.functions.worker.timeout
  message_retention_seconds  = 345600
  sqs_managed_sse_enabled    = true
  redrive_policy = jsonencode({
    deadLetterTargetArn = aws_sqs_queue.failed.arn
    maxReceiveCount     = 6
  })
}

resource "aws_sqs_queue_redrive_allow_policy" "failed" {
  queue_url = aws_sqs_queue.failed.url
  redrive_allow_policy = jsonencode({
    redrivePermission = "byQueue"
    sourceQueueArns   = [aws_sqs_queue.jobs.arn]
  })
}

resource "aws_cloudwatch_log_group" "function" {
  for_each          = local.functions
  name              = "/aws/lambda/${var.name}-${each.key}"
  retention_in_days = 14
}

resource "aws_iam_role" "function" {
  for_each             = local.functions
  name                 = "${var.name}-${each.key}"
  permissions_boundary = var.permissions_boundary
  assume_role_policy = jsonencode({
    Version = "2012-10-17"
    Statement = [{
      Effect = "Allow", Action = "sts:AssumeRole", Principal = { Service = "lambda.amazonaws.com" }
    }]
  })
}

locals {
  secret_arns = {
    webhook   = var.webhook_secret_arn
    worker    = var.app_private_key_secret_arn
    reconcile = var.app_private_key_secret_arn
  }
  kms_keys = {
    webhook   = var.webhook_kms_key_arn
    worker    = var.app_private_key_kms_key_arn
    reconcile = var.app_private_key_kms_key_arn
  }
}

resource "aws_iam_role_policy" "function" {
  for_each = local.functions
  role     = aws_iam_role.function[each.key].id
  name     = "runtime"
  policy = jsonencode({
    Version = "2012-10-17"
    Statement = concat([
      {
        Effect   = "Allow"
        Action   = ["logs:CreateLogStream", "logs:PutLogEvents"]
        Resource = "${aws_cloudwatch_log_group.function[each.key].arn}:*"
      },
      {
        Effect   = "Allow"
        Action   = ["secretsmanager:GetSecretValue"]
        Resource = local.secret_arns[each.key]
      },
      {
        Effect   = "Allow"
        Action   = each.key == "worker" ? ["sqs:ReceiveMessage", "sqs:DeleteMessage", "sqs:GetQueueAttributes"] : ["sqs:SendMessage"]
        Resource = aws_sqs_queue.jobs.arn
      }
      ], each.key != "reconcile" ? [{
        Effect   = "Allow"
        Action   = each.key == "worker" ? ["dynamodb:GetItem", "dynamodb:PutItem", "dynamodb:UpdateItem"] : ["dynamodb:GetItem", "dynamodb:PutItem"]
        Resource = aws_dynamodb_table.state.arn
        }] : [], local.kms_keys[each.key] == null ? [] : [{
        Effect   = "Allow"
        Action   = ["kms:Decrypt"]
        Resource = local.kms_keys[each.key]
        Condition = {
          StringEquals = {
            "kms:ViaService"                  = "secretsmanager.${data.aws_region.current.name}.${data.aws_partition.current.dns_suffix}"
            "kms:EncryptionContext:SecretARN" = local.secret_arns[each.key]
          }
        }
    }])
  })
}

data "archive_file" "policies" {
  count       = var.policy_layer ? 1 : 0
  type        = "zip"
  output_path = "${path.root}/.terraform/treewitness-${var.name}-${sha256(jsonencode(concat([local.policy_json, local.legacy_repositories], local.split_sweep ? [local.sweep_json] : [])))}.zip"
  dynamic "source" {
    for_each = local.split_sweep ? [local.sweep_json] : []
    content {
      content  = source.value
      filename = "treewitness/sweep.json"
    }
  }
  source {
    content  = local.policy_json
    filename = "treewitness/policies.json"
  }
  source {
    content  = "${local.legacy_repositories}\n"
    filename = "treewitness/legacy-repositories"
  }
}

resource "aws_lambda_layer_version" "policies" {
  count            = var.policy_layer ? 1 : 0
  layer_name       = "${var.name}-policies"
  filename         = data.archive_file.policies[0].output_path
  source_code_hash = data.archive_file.policies[0].output_base64sha256

  lifecycle {
    create_before_destroy = true
  }
}

moved {
  from = aws_lambda_function.function["worker"]
  to   = aws_lambda_function.worker
}

resource "aws_lambda_function" "worker" {
  function_name                  = "${var.name}-worker"
  role                           = aws_iam_role.function["worker"].arn
  runtime                        = "provided.al2023"
  layers                         = aws_lambda_layer_version.policies[*].arn
  handler                        = "app.worker"
  architectures                  = ["x86_64"]
  filename                       = var.package_file
  source_code_hash               = var.package_sha256
  timeout                        = local.functions.worker.timeout
  memory_size                    = local.functions.worker.memory
  reserved_concurrent_executions = local.functions.worker.concurrency

  environment {
    variables = merge(local.common_env, local.function_env.worker)
  }

  lifecycle {
    precondition {
      condition     = var.policy_layer || length(base64encode(jsonencode(merge(local.common_env, local.worker_env)))) <= 5460
      error_message = "Worker environment exceeds the inline budget. Set policy_layer = true."
    }
    precondition {
      condition     = filebase64sha256(var.package_file) == var.package_sha256
      error_message = "Package bytes do not match the pinned release checksum."
    }
  }
  depends_on = [aws_iam_role_policy.function]
}

resource "aws_lambda_function" "function" {
  for_each                       = { for name, config in local.functions : name => config if name != "worker" }
  function_name                  = "${var.name}-${each.key}"
  role                           = aws_iam_role.function[each.key].arn
  runtime                        = "provided.al2023"
  layers                         = aws_lambda_layer_version.policies[*].arn
  handler                        = "app.${each.key}"
  architectures                  = ["x86_64"]
  filename                       = var.package_file
  source_code_hash               = var.package_sha256
  timeout                        = each.value.timeout
  memory_size                    = each.value.memory
  reserved_concurrent_executions = each.value.concurrency

  environment {
    variables = merge(local.common_env, local.function_env[each.key])
  }

  lifecycle {
    precondition {
      condition     = filebase64sha256(var.package_file) == var.package_sha256
      error_message = "Package bytes do not match the pinned release checksum."
    }
  }
  depends_on = [aws_iam_role_policy.function, aws_lambda_function.worker]
}

resource "aws_lambda_event_source_mapping" "jobs" {
  event_source_arn = aws_sqs_queue.jobs.arn
  function_name    = aws_lambda_function.worker.arn
  batch_size       = 1
  scaling_config {
    maximum_concurrency = local.functions.worker.concurrency
  }
}

resource "aws_apigatewayv2_api" "webhook" {
  name          = "${var.name}-webhook"
  protocol_type = "HTTP"
}

resource "aws_apigatewayv2_integration" "webhook" {
  api_id                 = aws_apigatewayv2_api.webhook.id
  integration_type       = "AWS_PROXY"
  integration_uri        = aws_lambda_function.function["webhook"].invoke_arn
  payload_format_version = "2.0"
}

resource "aws_apigatewayv2_route" "webhook" {
  api_id    = aws_apigatewayv2_api.webhook.id
  route_key = "POST /webhook"
  target    = "integrations/${aws_apigatewayv2_integration.webhook.id}"
}

resource "aws_apigatewayv2_stage" "webhook" {
  api_id      = aws_apigatewayv2_api.webhook.id
  name        = "$default"
  auto_deploy = true
  default_route_settings {
    throttling_burst_limit = 20
    throttling_rate_limit  = 5
  }
}

resource "aws_lambda_permission" "webhook" {
  statement_id  = "ApiGatewayWebhook"
  action        = "lambda:InvokeFunction"
  function_name = aws_lambda_function.function["webhook"].function_name
  principal     = "apigateway.amazonaws.com"
  source_arn    = "${aws_apigatewayv2_api.webhook.execution_arn}/$default/POST/webhook"
}

resource "aws_cloudwatch_event_rule" "reconcile" {
  name                = "${var.name}-reconcile"
  schedule_expression = "rate(15 minutes)"
}

resource "aws_cloudwatch_event_target" "reconcile" {
  rule = aws_cloudwatch_event_rule.reconcile.name
  arn  = aws_lambda_function.function["reconcile"].arn
}

resource "aws_lambda_permission" "reconcile" {
  statement_id  = "ReconcileSchedule"
  action        = "lambda:InvokeFunction"
  function_name = aws_lambda_function.function["reconcile"].function_name
  principal     = "events.amazonaws.com"
  source_arn    = aws_cloudwatch_event_rule.reconcile.arn
}
