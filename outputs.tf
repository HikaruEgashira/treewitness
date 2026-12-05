output "webhook_url" {
  description = "GitHub App webhook URL. Select application/json when configuring the App."
  value       = "${aws_apigatewayv2_api.webhook.api_endpoint}/webhook"
}

output "dead_letter_queue_url" {
  description = "Queue containing verification jobs that exhausted retries."
  value       = aws_sqs_queue.failed.url
}
