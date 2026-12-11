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

output "primary_bucket_arn" {
  value = aws_s3_bucket.primary.arn
}

output "backup_bucket_arn" {
  value = aws_s3_bucket.backup.arn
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

output "replication_failure_alarm" {
  value = aws_cloudwatch_metric_alarm.replication_failure.alarm_name
}

output "exchange_instance_id" {
  value = aws_instance.exchange.id
}

output "exchange_public_ip" {
  value = aws_eip.exchange.public_ip
}

output "verifier_instance_id" {
  value = one(aws_instance.verifier[*].id)
}

output "verifier_public_ip" {
  value = one(aws_eip.verifier[*].public_ip)
}

output "verifier_host" {
  value = var.verifier_host
}

output "registry" {
  value = "${local.pilot_account}.dkr.ecr.${var.primary_region}.amazonaws.com"
}

output "test_bucket" {
  value = aws_s3_bucket.test.bucket
}

output "mail_bucket" {
  value = aws_s3_bucket.mail.bucket
}

output "pilot_name_servers" {
  value = aws_route53_zone.pilot.name_servers
}

output "cert_writer_role_arn" {
  value = aws_iam_role.cert_writer.arn
}

output "ses_smtp_user" {
  value = aws_iam_user.ses_smtp.name
}

output "database_backup_bucket" {
  value = aws_s3_bucket.database_backup.bucket
}
