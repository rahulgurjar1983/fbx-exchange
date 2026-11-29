data "aws_caller_identity" "current" {
  provider = aws.primary
  lifecycle {
    postcondition {
      condition     = self.account_id == local.pilot_account
      error_message = "these credentials are not the pilot account's, 688090942172."
    }
  }
}

data "aws_vpc" "primary" {
  provider = aws.primary
  default  = true
}

data "aws_vpc" "backup" {
  count    = var.verifier_host ? 1 : 0
  provider = aws.backup
  default  = true
}

locals {
  pilot_account      = "688090942172"
  management_account = "361248982964"
  services           = ["fbx-exchange", "fbx-minio", "fbx-chrony", "fbx-front"]

  primary_bucket_arn = "arn:aws:s3:::${var.primary_bucket}"
  backup_bucket_arn  = "arn:aws:s3:::${var.backup_bucket}"
  primary_objects    = "${local.primary_bucket_arn}/*"
  backup_objects     = "${local.backup_bucket_arn}/*"

  record_retention_days  = 2555
  default_retention_days = local.record_retention_days + 2
  put_retention_floor    = local.record_retention_days - 1
  put_retention_ceiling  = local.record_retention_days + 1
  replication_minutes    = 15
  rule_id                = "pilot-records"
  replication_events     = ["s3:Replication:OperationFailedReplication", "s3:Replication:OperationMissedThreshold"]

  ec2_assume = jsonencode({
    Version = "2012-10-17"
    Statement = [
      {
        Effect    = "Allow"
        Action    = "sts:AssumeRole"
        Principal = { Service = "ec2.amazonaws.com" }
      },
    ]
  })

  account_assume = jsonencode({
    Version = "2012-10-17"
    Statement = [
      {
        Effect    = "Allow"
        Action    = "sts:AssumeRole"
        Principal = { AWS = "arn:aws:iam::${local.management_account}:root" }
        Condition = { Bool = { "aws:MultiFactorAuthPresent" = "true" } }
      },
    ]
  })

  replication_assume = jsonencode({
    Version = "2012-10-17"
    Statement = [
      {
        Effect    = "Allow"
        Action    = "sts:AssumeRole"
        Principal = { Service = "s3.amazonaws.com" }
        Condition = {
          StringEquals = { "aws:SourceAccount" = local.pilot_account }
          ArnLike      = { "aws:SourceArn" = local.primary_bucket_arn }
        }
      },
    ]
  })

  writer_role_arn      = "arn:aws:iam::${local.pilot_account}:role/fbx-pilot-writer"
  verifier_role_arn    = "arn:aws:iam::${local.pilot_account}:role/fbx-pilot-verifier"
  replication_role_arn = "arn:aws:iam::${local.pilot_account}:role/fbx-pilot-replication"
  operator_role_arn    = "arn:aws:iam::${local.pilot_account}:role/fbx-pilot-operator"

  alerts_topic_arn = "arn:aws:sns:${var.primary_region}:${local.pilot_account}:fbx-pilot-alerts"

  writer_policy = {
    Version = "2012-10-17"
    Statement = [
      {
        Sid      = "WritePrimary"
        Effect   = "Allow"
        Action   = ["s3:PutObject"]
        Resource = [local.primary_objects]
      },
      {
        Sid      = "LockInTheRetentionBand"
        Effect   = "Allow"
        Action   = ["s3:PutObjectRetention"]
        Resource = [local.primary_objects]
        Condition = {
          StringEquals             = { "s3:object-lock-mode" = "COMPLIANCE" }
          NumericGreaterThanEquals = { "s3:object-lock-remaining-retention-days" = tostring(local.put_retention_floor) }
          NumericLessThanEquals    = { "s3:object-lock-remaining-retention-days" = tostring(local.put_retention_ceiling) }
          Null                     = { "s3:object-lock-event-hold" = "true" }
        }
      },
      {
        Sid      = "ReadPrimary"
        Effect   = "Allow"
        Action   = ["s3:GetObject", "s3:GetObjectVersion", "s3:GetObjectRetention"]
        Resource = [local.primary_objects]
      },
      {
        Sid      = "ReadPrimaryConfiguration"
        Effect   = "Allow"
        Action   = ["s3:ListBucket", "s3:ListBucketVersions", "s3:GetBucketLocation", "s3:GetBucketVersioning", "s3:GetBucketObjectLockConfiguration", "s3:GetReplicationConfiguration"]
        Resource = [local.primary_bucket_arn]
      },
      {
        Sid      = "ReadBackupConfigurationForStartup"
        Effect   = "Allow"
        Action   = ["s3:ListBucket", "s3:GetBucketLocation", "s3:GetBucketVersioning", "s3:GetBucketObjectLockConfiguration"]
        Resource = [local.backup_bucket_arn]
      },
      {
        Sid      = "NeverTheTestBucket"
        Effect   = "Deny"
        Action   = "s3:*"
        Resource = ["arn:aws:s3:::${var.test_bucket}", "arn:aws:s3:::${var.test_bucket}/*"]
      },
    ]
  }

  verifier_policy = {
    Version = "2012-10-17"
    Statement = [
      {
        Sid      = "ReadBothRecordsBuckets"
        Effect   = "Allow"
        Action   = ["s3:GetObject", "s3:GetObjectVersion", "s3:GetObjectRetention", "s3:GetObjectLegalHold", "s3:GetObjectVersionTagging"]
        Resource = [local.primary_objects, local.backup_objects]
      },
      {
        Sid      = "ReadBothBucketConfigurations"
        Effect   = "Allow"
        Action   = ["s3:ListBucket", "s3:ListBucketVersions", "s3:GetBucketLocation", "s3:GetBucketVersioning", "s3:GetBucketObjectLockConfiguration", "s3:GetReplicationConfiguration"]
        Resource = [local.primary_bucket_arn, local.backup_bucket_arn]
      },
    ]
  }

  operator_policy = {
    Version = "2012-10-17"
    Statement = [
      {
        Sid      = "ManageHolds"
        Effect   = "Allow"
        Action   = ["s3:PutObjectLegalHold", "s3:GetObjectLegalHold", "s3:GetObjectRetention"]
        Resource = [local.primary_objects, local.backup_objects]
      },
      {
        Sid      = "FindVersions"
        Effect   = "Allow"
        Action   = ["s3:GetObjectVersion", "s3:ListBucket", "s3:ListBucketVersions", "s3:GetBucketLocation", "s3:GetBucketVersioning", "s3:GetBucketObjectLockConfiguration"]
        Resource = [local.primary_bucket_arn, local.backup_bucket_arn, local.primary_objects, local.backup_objects]
      },
    ]
  }

  replication_policy = {
    Version = "2012-10-17"
    Statement = [
      {
        Sid    = "ReadPrimaryForReplication"
        Effect = "Allow"
        Action = ["s3:GetReplicationConfiguration", "s3:ListBucket", "s3:GetObjectVersionForReplication", "s3:GetObjectVersionAcl", "s3:GetObjectVersionTagging", "s3:GetObjectRetention", "s3:GetObjectLegalHold"]
        Resource = [
          local.primary_bucket_arn,
          local.primary_objects,
        ]
      },
      {
        Sid      = "WriteReplicasToBackup"
        Effect   = "Allow"
        Action   = ["s3:ReplicateObject", "s3:ReplicateDelete", "s3:ReplicateTags"]
        Resource = [local.backup_objects]
      },
    ]
  }

  primary_bucket_policy = {
    Version = "2012-10-17"
    Statement = [
      {
        Sid       = "DenyInsecureTransport"
        Effect    = "Deny"
        Principal = "*"
        Action    = "s3:*"
        Resource  = [local.primary_bucket_arn, local.primary_objects]
        Condition = { Bool = { "aws:SecureTransport" = "false" } }
      },
      {
        Sid       = "DenyDeletes"
        Effect    = "Deny"
        Principal = "*"
        Action    = ["s3:DeleteObject", "s3:DeleteObjectVersion"]
        Resource  = [local.primary_objects]
      },
      {
        Sid       = "RequireIfNoneMatch"
        Effect    = "Deny"
        Principal = "*"
        Action    = "s3:PutObject"
        Resource  = [local.primary_objects]
        Condition = { StringNotEquals = { "s3:if-none-match" = "*" } }
      },
      {
        Sid       = "RequireComplianceLock"
        Effect    = "Deny"
        Principal = "*"
        Action    = ["s3:PutObject", "s3:PutObjectRetention"]
        Resource  = [local.primary_objects]
        Condition = { StringNotEquals = { "s3:object-lock-mode" = "COMPLIANCE" } }
      },
      {
        Sid       = "RequireSevenYearLock"
        Effect    = "Deny"
        Principal = "*"
        Action    = ["s3:PutObject", "s3:PutObjectRetention"]
        Resource  = [local.primary_objects]
        Condition = { NumericLessThanIfExists = { "s3:object-lock-remaining-retention-days" = tostring(local.put_retention_floor) } }
      },
      {
        Sid       = "DenyEventHolds"
        Effect    = "Deny"
        Principal = "*"
        Action    = ["s3:PutObject", "s3:PutObjectRetention"]
        Resource  = [local.primary_objects]
        Condition = { StringEquals = { "s3:object-lock-event-hold" = "ON" } }
      },
      {
        Sid       = "ReplicationReads"
        Effect    = "Allow"
        Principal = { AWS = local.replication_role_arn }
        Action    = ["s3:GetObjectVersionForReplication", "s3:GetObjectVersionAcl", "s3:GetObjectVersionTagging", "s3:GetObjectRetention", "s3:GetObjectLegalHold", "s3:ListBucket", "s3:GetBucketVersioning"]
        Resource  = [local.primary_bucket_arn, local.primary_objects]
      },
    ]
  }

  backup_bucket_policy = {
    Version = "2012-10-17"
    Statement = [
      {
        Sid       = "DenyInsecureTransport"
        Effect    = "Deny"
        Principal = "*"
        Action    = "s3:*"
        Resource  = [local.backup_bucket_arn, local.backup_objects]
        Condition = { Bool = { "aws:SecureTransport" = "false" } }
      },
      {
        Sid       = "DenyDeletes"
        Effect    = "Deny"
        Principal = "*"
        Action    = ["s3:DeleteObject", "s3:DeleteObjectVersion"]
        Resource  = [local.backup_objects]
      },
      {
        Sid       = "OnlyReplicasWrite"
        Effect    = "Deny"
        Principal = "*"
        Action    = ["s3:PutObject", "s3:PutObjectRetention", "s3:PutObjectTagging", "s3:PutObjectAcl"]
        Resource  = [local.backup_objects]
        Condition = { ArnNotEquals = { "aws:PrincipalArn" = local.replication_role_arn } }
      },
      {
        Sid       = "ReplicationWrites"
        Effect    = "Allow"
        Principal = { AWS = local.replication_role_arn }
        Action    = ["s3:ReplicateObject", "s3:ReplicateDelete", "s3:ReplicateTags"]
        Resource  = [local.backup_objects]
      },
    ]
  }

  alerts_topic_policy = {
    Version = "2012-10-17"
    Statement = [
      {
        Sid       = "CloudWatchAlarms"
        Effect    = "Allow"
        Principal = { Service = "cloudwatch.amazonaws.com" }
        Action    = "sns:Publish"
        Resource  = local.alerts_topic_arn
        Condition = { StringEquals = { "aws:SourceAccount" = local.pilot_account } }
      },
      {
        Sid       = "ReplicationEvents"
        Effect    = "Allow"
        Principal = { Service = "s3.amazonaws.com" }
        Action    = "sns:Publish"
        Resource  = local.alerts_topic_arn
        Condition = {
          StringEquals = { "aws:SourceAccount" = local.pilot_account }
          ArnLike      = { "aws:SourceArn" = local.primary_bucket_arn }
        }
      },
    ]
  }
}

resource "aws_s3_bucket" "primary" {
  provider            = aws.primary
  bucket              = var.primary_bucket
  bucket_namespace    = "account-regional"
  object_lock_enabled = true
  tags = {
    Name = var.primary_bucket
  }
  lifecycle {
    prevent_destroy = true
  }
}

resource "aws_s3_bucket" "backup" {
  provider            = aws.backup
  bucket              = var.backup_bucket
  bucket_namespace    = "account-regional"
  object_lock_enabled = true
  tags = {
    Name = var.backup_bucket
  }
  lifecycle {
    prevent_destroy = true
  }
}

resource "aws_s3_bucket_versioning" "primary" {
  provider = aws.primary
  bucket   = aws_s3_bucket.primary.id
  versioning_configuration {
    status = "Enabled"
  }
  lifecycle {
    prevent_destroy = true
  }
}

resource "aws_s3_bucket_versioning" "backup" {
  provider = aws.backup
  bucket   = aws_s3_bucket.backup.id
  versioning_configuration {
    status = "Enabled"
  }
  lifecycle {
    prevent_destroy = true
  }
}

resource "aws_s3_bucket_object_lock_configuration" "primary" {
  provider = aws.primary
  bucket   = aws_s3_bucket.primary.id
  rule {
    default_retention {
      mode = "COMPLIANCE"
      days = local.default_retention_days
    }
  }
  depends_on = [aws_s3_bucket_versioning.primary]
  lifecycle {
    prevent_destroy = true
  }
}

resource "aws_s3_bucket_object_lock_configuration" "backup" {
  provider = aws.backup
  bucket   = aws_s3_bucket.backup.id
  rule {
    default_retention {
      mode = "COMPLIANCE"
      days = local.default_retention_days
    }
  }
  depends_on = [aws_s3_bucket_versioning.backup]
  lifecycle {
    prevent_destroy = true
  }
}

resource "aws_s3_bucket_public_access_block" "primary" {
  provider                = aws.primary
  bucket                  = aws_s3_bucket.primary.id
  block_public_acls       = true
  block_public_policy     = true
  ignore_public_acls      = true
  restrict_public_buckets = true
  lifecycle {
    prevent_destroy = true
  }
}

resource "aws_s3_bucket_public_access_block" "backup" {
  provider                = aws.backup
  bucket                  = aws_s3_bucket.backup.id
  block_public_acls       = true
  block_public_policy     = true
  ignore_public_acls      = true
  restrict_public_buckets = true
  lifecycle {
    prevent_destroy = true
  }
}

resource "aws_s3_bucket_ownership_controls" "primary" {
  provider = aws.primary
  bucket   = aws_s3_bucket.primary.id
  rule {
    object_ownership = "BucketOwnerEnforced"
  }
}

resource "aws_s3_bucket_ownership_controls" "backup" {
  provider = aws.backup
  bucket   = aws_s3_bucket.backup.id
  rule {
    object_ownership = "BucketOwnerEnforced"
  }
}

resource "aws_s3_bucket_server_side_encryption_configuration" "primary" {
  provider = aws.primary
  bucket   = aws_s3_bucket.primary.id
  rule {
    apply_server_side_encryption_by_default {
      sse_algorithm = "AES256"
    }
  }
}

resource "aws_s3_bucket_server_side_encryption_configuration" "backup" {
  provider = aws.backup
  bucket   = aws_s3_bucket.backup.id
  rule {
    apply_server_side_encryption_by_default {
      sse_algorithm = "AES256"
    }
  }
}

resource "aws_iam_role" "writer" {
  provider           = aws.primary
  name               = "fbx-pilot-writer"
  assume_role_policy = local.ec2_assume
  tags = {
    Name = "fbx-pilot-writer"
  }
}

resource "aws_iam_role" "verifier" {
  provider           = aws.primary
  name               = "fbx-pilot-verifier"
  assume_role_policy = local.ec2_assume
  tags = {
    Name = "fbx-pilot-verifier"
  }
}

resource "aws_iam_role" "replication" {
  provider           = aws.primary
  name               = "fbx-pilot-replication"
  assume_role_policy = local.replication_assume
  tags = {
    Name = "fbx-pilot-replication"
  }
}

resource "aws_iam_role" "operator" {
  provider           = aws.primary
  name               = "fbx-pilot-operator"
  assume_role_policy = local.account_assume
  tags = {
    Name = "fbx-pilot-operator"
  }
}

resource "aws_iam_role_policy" "writer" {
  provider = aws.primary
  name     = "fbx-pilot-writer-primary"
  role     = aws_iam_role.writer.name
  policy   = jsonencode(local.writer_policy)
}

resource "aws_iam_role_policy" "verifier" {
  provider = aws.primary
  name     = "fbx-pilot-verifier-records"
  role     = aws_iam_role.verifier.name
  policy   = jsonencode(local.verifier_policy)
}

resource "aws_iam_role_policy" "replication" {
  provider = aws.primary
  name     = "fbx-pilot-replication-records"
  role     = aws_iam_role.replication.name
  policy   = jsonencode(local.replication_policy)
}

resource "aws_iam_role_policy" "operator" {
  provider = aws.primary
  name     = "fbx-pilot-operator-holds"
  role     = aws_iam_role.operator.name
  policy   = jsonencode(local.operator_policy)
}

resource "aws_iam_instance_profile" "writer" {
  provider = aws.primary
  name     = "fbx-pilot-writer"
  role     = aws_iam_role.writer.name
}

resource "aws_iam_instance_profile" "verifier" {
  count    = var.verifier_host ? 1 : 0
  provider = aws.primary
  name     = "fbx-pilot-verifier"
  role     = aws_iam_role.verifier.name
}

resource "aws_ecr_repository" "service" {
  for_each             = toset(local.services)
  provider             = aws.primary
  name                 = each.key
  image_tag_mutability = "IMMUTABLE"
  image_scanning_configuration {
    scan_on_push = true
  }
}

resource "aws_iam_role_policy_attachment" "writer_ecr" {
  provider   = aws.primary
  role       = aws_iam_role.writer.name
  policy_arn = "arn:aws:iam::aws:policy/AmazonEC2ContainerRegistryReadOnly"
}

resource "aws_iam_role_policy_attachment" "verifier_ecr" {
  provider   = aws.primary
  role       = aws_iam_role.verifier.name
  policy_arn = "arn:aws:iam::aws:policy/AmazonEC2ContainerRegistryReadOnly"
}

resource "aws_s3_bucket_policy" "primary" {
  provider = aws.primary
  bucket   = aws_s3_bucket.primary.id
  policy   = jsonencode(local.primary_bucket_policy)
  lifecycle {
    prevent_destroy = true
  }
}

resource "aws_s3_bucket_policy" "backup" {
  provider = aws.backup
  bucket   = aws_s3_bucket.backup.id
  policy   = jsonencode(local.backup_bucket_policy)
  lifecycle {
    prevent_destroy = true
  }
}

resource "aws_s3_bucket_replication_configuration" "primary" {
  provider = aws.primary
  bucket   = aws_s3_bucket.primary.id
  role     = local.replication_role_arn
  rule {
    id     = local.rule_id
    status = "Enabled"
    filter {
      prefix = ""
    }
    delete_marker_replication {
      status = "Enabled"
    }
    destination {
      bucket        = local.backup_bucket_arn
      storage_class = "STANDARD"
      replication_time {
        status = "Enabled"
        time {
          minutes = local.replication_minutes
        }
      }
      metrics {
        status = "Enabled"
        event_threshold {
          minutes = local.replication_minutes
        }
      }
    }
  }
  depends_on = [
    aws_s3_bucket_versioning.primary,
    aws_s3_bucket_versioning.backup,
    aws_s3_bucket_object_lock_configuration.backup,
    aws_s3_bucket_policy.primary,
    aws_s3_bucket_policy.backup,
    aws_iam_role_policy.replication,
  ]
  lifecycle {
    prevent_destroy = true
  }
}

resource "aws_sns_topic" "alerts" {
  provider = aws.primary
  name     = "fbx-pilot-alerts"
}

resource "aws_sns_topic_policy" "alerts" {
  provider = aws.primary
  arn      = aws_sns_topic.alerts.arn
  policy   = jsonencode(local.alerts_topic_policy)
}

resource "aws_sns_topic_subscription" "alerts" {
  provider   = aws.primary
  topic_arn  = local.alerts_topic_arn
  protocol   = "email"
  endpoint   = var.alert_email
  depends_on = [aws_sns_topic.alerts]
}

resource "aws_budgets_budget" "pilot" {
  provider     = aws.primary
  name         = "fbx-pilot-records-monthly"
  budget_type  = "COST"
  limit_amount = var.budget_usd
  limit_unit   = "USD"
  time_unit    = "MONTHLY"

  cost_filter {
    name   = "TagKeyValue"
    values = ["user:fbx-part$records"]
  }

  dynamic "notification" {
    for_each = [50, 80, 100]
    content {
      comparison_operator        = "GREATER_THAN"
      threshold                  = notification.value
      threshold_type             = "PERCENTAGE"
      notification_type          = "ACTUAL"
      subscriber_email_addresses = [var.alert_email]
    }
  }
}

resource "aws_s3_bucket_notification" "replication" {
  provider = aws.primary
  bucket   = aws_s3_bucket.primary.bucket
  topic {
    topic_arn = local.alerts_topic_arn
    events    = local.replication_events
  }
  depends_on = [aws_sns_topic_policy.alerts]
}

resource "aws_cloudwatch_metric_alarm" "replication_failure" {
  count             = var.phase == "production" ? 1 : 0
  provider          = aws.primary
  alarm_name        = "fbx-pilot-replication-failure"
  alarm_description = "S3 replication failed a copy to the backup bucket"
  namespace         = "AWS/S3"
  metric_name       = "OperationsFailedReplication"
  dimensions = {
    SourceBucket      = var.primary_bucket
    DestinationBucket = var.backup_bucket
    RuleId            = local.rule_id
  }
  statistic           = "Sum"
  period              = 300
  evaluation_periods  = 1
  threshold           = 1
  comparison_operator = "GreaterThanOrEqualToThreshold"
  treat_missing_data  = "breaching"
  alarm_actions       = [local.alerts_topic_arn]
  ok_actions          = [local.alerts_topic_arn]
  depends_on          = [aws_sns_topic_policy.alerts]
}

resource "aws_cloudwatch_metric_alarm" "replication_latency" {
  count             = var.phase == "production" ? 1 : 0
  provider          = aws.primary
  alarm_name        = "fbx-pilot-replication-latency"
  alarm_description = "S3 replication is behind the Replication Time Control threshold"
  namespace         = "AWS/S3"
  metric_name       = "ReplicationLatency"
  dimensions = {
    SourceBucket      = var.primary_bucket
    DestinationBucket = var.backup_bucket
    RuleId            = local.rule_id
  }
  statistic           = "Maximum"
  period              = 300
  evaluation_periods  = 1
  threshold           = 900
  comparison_operator = "GreaterThanThreshold"
  treat_missing_data  = "breaching"
  alarm_actions       = [local.alerts_topic_arn]
  ok_actions          = [local.alerts_topic_arn]
  depends_on          = [aws_sns_topic_policy.alerts]
}

moved {
  from = aws_cloudwatch_metric_alarm.replication_failure
  to   = aws_cloudwatch_metric_alarm.replication_failure[0]
}

moved {
  from = aws_cloudwatch_metric_alarm.replication_latency
  to   = aws_cloudwatch_metric_alarm.replication_latency[0]
}

resource "aws_route53_health_check" "exchange" {
  provider          = aws.primary
  type              = "HTTPS"
  ip_address        = aws_eip.exchange.public_ip
  fqdn              = var.pilot_domain
  port              = 443
  resource_path     = "/v1/markets"
  request_interval  = 30
  failure_threshold = 3
  regions           = ["us-east-1", "us-west-1", "us-west-2"]
  tags = {
    Name = "fbx-pilot-exchange"
  }
}

resource "aws_cloudwatch_metric_alarm" "exchange_down" {
  provider          = aws.primary
  alarm_name        = "fbx-pilot-exchange-down"
  alarm_description = "https://${var.pilot_domain}/v1/markets does not answer 2xx or 3xx from Route 53's checkers (plan 1zj)"
  namespace         = "AWS/Route53"
  metric_name       = "HealthCheckStatus"
  dimensions = {
    HealthCheckId = aws_route53_health_check.exchange.id
  }
  statistic           = "Minimum"
  period              = 60
  evaluation_periods  = 1
  threshold           = 1
  comparison_operator = "LessThanThreshold"
  treat_missing_data  = "breaching"
  alarm_actions       = [local.alerts_topic_arn]
  ok_actions          = [local.alerts_topic_arn]
  depends_on          = [aws_sns_topic_policy.alerts]
}

resource "aws_cloudwatch_metric_alarm" "exchange_system_check" {
  provider          = aws.primary
  alarm_name        = "fbx-pilot-exchange-system-check"
  alarm_description = "EC2's system status check of the exchange host failed (plan 1zj)"
  namespace         = "AWS/EC2"
  metric_name       = "StatusCheckFailed_System"
  dimensions = {
    InstanceId = aws_instance.exchange.id
  }
  statistic           = "Maximum"
  period              = 60
  evaluation_periods  = 2
  threshold           = 1
  comparison_operator = "GreaterThanOrEqualToThreshold"
  treat_missing_data  = "breaching"
  alarm_actions       = [local.alerts_topic_arn]
  ok_actions          = [local.alerts_topic_arn]
  depends_on          = [aws_sns_topic_policy.alerts]
}

resource "aws_cloudwatch_metric_alarm" "exchange_instance_check" {
  provider          = aws.primary
  alarm_name        = "fbx-pilot-exchange-instance-check"
  alarm_description = "EC2's instance status check of the exchange host failed (plan 1zj)"
  namespace         = "AWS/EC2"
  metric_name       = "StatusCheckFailed_Instance"
  dimensions = {
    InstanceId = aws_instance.exchange.id
  }
  statistic           = "Maximum"
  period              = 60
  evaluation_periods  = 2
  threshold           = 1
  comparison_operator = "GreaterThanOrEqualToThreshold"
  treat_missing_data  = "breaching"
  alarm_actions       = [local.alerts_topic_arn]
  ok_actions          = [local.alerts_topic_arn]
  depends_on          = [aws_sns_topic_policy.alerts]
}

resource "aws_security_group" "exchange" {
  provider    = aws.primary
  name        = "fbx-pilot-exchange"
  description = "fbx pilot exchange: HTTPS and the ACME challenge to all, SSH from the operator"
  vpc_id      = data.aws_vpc.primary.id
}

resource "aws_vpc_security_group_ingress_rule" "exchange_http" {
  provider          = aws.primary
  security_group_id = aws_security_group.exchange.id
  ip_protocol       = "tcp"
  from_port         = 80
  to_port           = 80
  cidr_ipv4         = "0.0.0.0/0"
}

resource "aws_vpc_security_group_ingress_rule" "exchange_https" {
  provider          = aws.primary
  security_group_id = aws_security_group.exchange.id
  ip_protocol       = "tcp"
  from_port         = 443
  to_port           = 443
  cidr_ipv4         = "0.0.0.0/0"
}

resource "aws_vpc_security_group_ingress_rule" "exchange_ssh" {
  provider          = aws.primary
  security_group_id = aws_security_group.exchange.id
  ip_protocol       = "tcp"
  from_port         = 22
  to_port           = 22
  cidr_ipv4         = var.operator_cidr
}

resource "aws_vpc_security_group_egress_rule" "exchange_all" {
  provider          = aws.primary
  security_group_id = aws_security_group.exchange.id
  ip_protocol       = "-1"
  cidr_ipv4         = "0.0.0.0/0"
}

resource "aws_security_group" "verifier" {
  count       = var.verifier_host ? 1 : 0
  provider    = aws.backup
  name        = "fbx-pilot-verifier"
  description = "fbx pilot verifier: SSH from the operator alone"
  vpc_id      = data.aws_vpc.backup[0].id
}

resource "aws_vpc_security_group_ingress_rule" "verifier_ssh" {
  count             = var.verifier_host ? 1 : 0
  provider          = aws.backup
  security_group_id = aws_security_group.verifier[0].id
  ip_protocol       = "tcp"
  from_port         = 22
  to_port           = 22
  cidr_ipv4         = var.operator_cidr
}

resource "aws_vpc_security_group_egress_rule" "verifier_all" {
  count             = var.verifier_host ? 1 : 0
  provider          = aws.backup
  security_group_id = aws_security_group.verifier[0].id
  ip_protocol       = "-1"
  cidr_ipv4         = "0.0.0.0/0"
}

resource "aws_key_pair" "exchange" {
  provider   = aws.primary
  key_name   = "fbx-pilot-exchange-operator"
  public_key = var.ssh_public_key
}

resource "aws_key_pair" "verifier" {
  count      = var.verifier_host ? 1 : 0
  provider   = aws.backup
  key_name   = "fbx-pilot-verifier-operator"
  public_key = var.ssh_public_key
}

resource "aws_instance" "exchange" {
  provider               = aws.primary
  ami                    = var.exchange_ami
  instance_type          = var.exchange_instance_type
  key_name               = aws_key_pair.exchange.key_name
  vpc_security_group_ids = [aws_security_group.exchange.id]
  iam_instance_profile   = var.phase == "certification" ? aws_iam_instance_profile.cert_writer.name : aws_iam_instance_profile.writer.name

  metadata_options {
    http_tokens                 = "required"
    http_put_response_hop_limit = 2
  }

  root_block_device {
    volume_type = "gp3"
    volume_size = 20
    encrypted   = true
  }

  tags = {
    Name = "fbx-pilot-exchange"
  }

  lifecycle {
    prevent_destroy = true
    ignore_changes  = [ami]
  }
}

resource "aws_instance" "verifier" {
  count                  = var.verifier_host ? 1 : 0
  provider               = aws.backup
  ami                    = var.verifier_ami
  instance_type          = var.verifier_instance_type
  key_name               = aws_key_pair.verifier[0].key_name
  vpc_security_group_ids = [aws_security_group.verifier[0].id]
  iam_instance_profile   = aws_iam_instance_profile.verifier[0].name

  metadata_options {
    http_tokens                 = "required"
    http_put_response_hop_limit = 2
  }

  root_block_device {
    volume_type = "gp3"
    volume_size = 20
    encrypted   = true
  }

  tags = {
    Name = "fbx-pilot-verifier"
  }
}

resource "aws_eip" "exchange" {
  provider = aws.primary
  domain   = "vpc"
  instance = aws_instance.exchange.id
}

resource "aws_eip" "verifier" {
  count    = var.verifier_host ? 1 : 0
  provider = aws.backup
  domain   = "vpc"
  instance = aws_instance.verifier[0].id
}
