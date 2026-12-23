output "phase" {
  value = "production"
}

output "primary_region" {
  value = var.primary_region
}

output "backup_region" {
  value = var.backup_region
}

output "primary_bucket" {
  value = aws_s3_bucket.primary.bucket
}

output "backup_bucket" {
  value = aws_s3_bucket.backup.bucket
}

output "database_backup_bucket" {
  value = aws_s3_bucket.database_backup.bucket
}

output "writer_role_arn" {
  value = aws_iam_role.writer.arn
}

output "verifier_role_arn" {
  value = aws_iam_role.verifier.arn
}

output "operator_role_arn" {
  value = aws_iam_role.operator.arn
}

output "replication_role_arn" {
  value = aws_iam_role.replication.arn
}

output "alerts_topic_arn" {
  value = aws_sns_topic.alerts.arn
}

output "registry" {
  value = "${local.account}.dkr.ecr.${var.primary_region}.amazonaws.com"
}

output "origin" {
  value = "https://${var.production_domain}"
}

output "rollout_target" {
  value = aws_instance.exchange.tags.Name
}

output "exchange_instance_id" {
  value = aws_instance.exchange.id
}

output "exchange_public_ip" {
  value = aws_eip.exchange.public_ip
}

output "verifier_host" {
  value = var.verifier_host
}

output "verifier_instance_id" {
  value = one(aws_instance.verifier[*].id)
}

output "verifier_public_ip" {
  value = one(aws_eip.verifier[*].public_ip)
}

output "backup_alerts_topic_arn" {
  value = aws_sns_topic.backup_alerts.arn
}

output "database_backup_events_topic_arn" {
  value = aws_sns_topic.database_backup_events.arn
}
