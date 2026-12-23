data "aws_caller_identity" "current" {
  provider = aws.primary
  lifecycle {
    postcondition {
      condition     = self.account_id == var.production_account
      error_message = "these credentials are not the production account's; pilot and management credentials never reach production."
    }
  }
}

locals {
  account  = var.production_account
  services = ["fbx-exchange", "fbx-minio", "fbx-chrony", "fbx-front", "fbx-postgres"]

  primary_bucket     = "fbx-production-records-primary-${local.account}-${var.primary_region}-an"
  backup_bucket      = "fbx-production-records-backup-${local.account}-${var.backup_region}-an"
  primary_bucket_arn = "arn:aws:s3:::${local.primary_bucket}"
  backup_bucket_arn  = "arn:aws:s3:::${local.backup_bucket}"
  primary_objects    = "${local.primary_bucket_arn}/*"
  backup_objects     = "${local.backup_bucket_arn}/*"

  record_retention_days  = 2555
  default_retention_days = local.record_retention_days + 2
  put_retention_floor    = local.record_retention_days - 1
  put_retention_ceiling  = local.record_retention_days + 1
  replication_minutes    = 15
  rule_id                = "production-records"

  writer_role_arn      = "arn:aws:iam::${local.account}:role/fbx-production-writer"
  verifier_role_arn    = "arn:aws:iam::${local.account}:role/fbx-production-verifier"
  replication_role_arn = "arn:aws:iam::${local.account}:role/fbx-production-replication"
  operator_role_arn    = "arn:aws:iam::${local.account}:role/fbx-production-operator"
  alerts_topic_arn     = "arn:aws:sns:${var.primary_region}:${local.account}:fbx-production-alerts"

  other_accounts_denied = {
    StringNotEquals = { "aws:PrincipalAccount" = local.account }
    Null            = { "aws:PrincipalAccount" = "false" }
  }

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

  operator_assume = jsonencode({
    Version = "2012-10-17"
    Statement = [
      {
        Effect    = "Allow"
        Action    = "sts:AssumeRole"
        Principal = { AWS = "arn:aws:iam::${local.account}:root" }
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
          StringEquals = { "aws:SourceAccount" = local.account }
          ArnLike      = { "aws:SourceArn" = local.primary_bucket_arn }
        }
      },
    ]
  })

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
    ]
  }

  writer_ecr_policy = {
    Version = "2012-10-17"
    Statement = [
      {
        Sid      = "EcrToken"
        Effect   = "Allow"
        Action   = ["ecr:GetAuthorizationToken"]
        Resource = "*"
      },
      {
        Sid      = "PullTheProductionImages"
        Effect   = "Allow"
        Action   = ["ecr:BatchGetImage", "ecr:GetDownloadUrlForLayer", "ecr:BatchCheckLayerAvailability"]
        Resource = [for s in local.services : "arn:aws:ecr:${var.primary_region}:${local.account}:repository/${s}"]
      },
    ]
  }

  verifier_policy = {
    Version = "2012-10-17"
    Statement = [
      {
        Sid      = "ReadBackup"
        Effect   = "Allow"
        Action   = ["s3:GetObject", "s3:GetObjectVersion", "s3:GetObjectRetention", "s3:GetObjectLegalHold"]
        Resource = [local.backup_objects]
      },
      {
        Sid      = "ListBackup"
        Effect   = "Allow"
        Action   = ["s3:ListBucket", "s3:ListBucketVersions", "s3:GetBucketLocation", "s3:GetBucketVersioning", "s3:GetBucketObjectLockConfiguration"]
        Resource = [local.backup_bucket_arn]
      },
      {
        Sid      = "AuditPrimary"
        Effect   = "Allow"
        Action   = ["s3:ListBucket", "s3:ListBucketVersions", "s3:GetObjectRetention", "s3:GetObjectLegalHold", "s3:GetReplicationConfiguration"]
        Resource = [local.primary_bucket_arn, local.primary_objects]
      },
      {
        Sid       = "Metrics"
        Effect    = "Allow"
        Action    = ["cloudwatch:PutMetricData"]
        Resource  = ["*"]
        Condition = { StringEquals = { "cloudwatch:namespace" = "FBX/Verifier" } }
      },
      {
        Sid      = "NeverSecrets"
        Effect   = "Deny"
        Action   = ["ssm:*", "secretsmanager:*", "kms:Decrypt"]
        Resource = ["*"]
      },
      {
        Sid      = "NeverDatabaseBackup"
        Effect   = "Deny"
        Action   = ["s3:*"]
        Resource = [local.database_backup_arn, local.database_backup_objects]
      },
      {
        Sid      = "NeverWrite"
        Effect   = "Deny"
        Action   = ["s3:Put*", "s3:Delete*", "s3:BypassGovernanceRetention", "s3:Replicate*"]
        Resource = ["*"]
      },
    ]
  }

  verifier_ecr_policy = {
    Version = "2012-10-17"
    Statement = [
      {
        Sid      = "EcrToken"
        Effect   = "Allow"
        Action   = ["ecr:GetAuthorizationToken"]
        Resource = "*"
      },
      {
        Sid      = "PullTheExchangeImage"
        Effect   = "Allow"
        Action   = ["ecr:BatchGetImage", "ecr:GetDownloadUrlForLayer", "ecr:BatchCheckLayerAvailability"]
        Resource = ["arn:aws:ecr:${var.primary_region}:${local.account}:repository/fbx-exchange"]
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
        Sid      = "ReadPrimaryForReplication"
        Effect   = "Allow"
        Action   = ["s3:GetReplicationConfiguration", "s3:ListBucket", "s3:GetObjectVersionForReplication", "s3:GetObjectVersionAcl", "s3:GetObjectVersionTagging", "s3:GetObjectRetention", "s3:GetObjectLegalHold"]
        Resource = [local.primary_bucket_arn, local.primary_objects]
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
        Sid       = "DenyOtherAccounts"
        Effect    = "Deny"
        Principal = "*"
        Action    = "s3:*"
        Resource  = [local.primary_bucket_arn, local.primary_objects]
        Condition = local.other_accounts_denied
      },
      {
        Sid       = "DenyInsecureTransport"
        Effect    = "Deny"
        Principal = "*"
        Action    = "s3:*"
        Resource  = [local.primary_bucket_arn, local.primary_objects]
        Condition = { Bool = { "aws:SecureTransport" = "false" } }
      },
      {
        Sid       = "DenyLifecycleRules"
        Effect    = "Deny"
        Principal = "*"
        Action    = "s3:PutLifecycleConfiguration"
        Resource  = [local.primary_bucket_arn]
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
        Sid       = "DenyOtherAccounts"
        Effect    = "Deny"
        Principal = "*"
        Action    = "s3:*"
        Resource  = [local.backup_bucket_arn, local.backup_objects]
        Condition = local.other_accounts_denied
      },
      {
        Sid       = "DenyInsecureTransport"
        Effect    = "Deny"
        Principal = "*"
        Action    = "s3:*"
        Resource  = [local.backup_bucket_arn, local.backup_objects]
        Condition = { Bool = { "aws:SecureTransport" = "false" } }
      },
      {
        Sid       = "DenyLifecycleRules"
        Effect    = "Deny"
        Principal = "*"
        Action    = "s3:PutLifecycleConfiguration"
        Resource  = [local.backup_bucket_arn]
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
        Condition = { StringEquals = { "aws:SourceAccount" = local.account } }
      },
      {
        Sid       = "ReplicationEvents"
        Effect    = "Allow"
        Principal = { Service = "s3.amazonaws.com" }
        Action    = "sns:Publish"
        Resource  = local.alerts_topic_arn
        Condition = {
          StringEquals = { "aws:SourceAccount" = local.account }
          ArnLike      = { "aws:SourceArn" = local.primary_bucket_arn }
        }
      },
    ]
  }
}

resource "aws_s3_bucket" "primary" {
  provider            = aws.primary
  bucket              = local.primary_bucket
  bucket_namespace    = "account-regional"
  object_lock_enabled = true
  force_destroy       = false
  tags = {
    Name = local.primary_bucket
  }
  lifecycle {
    prevent_destroy = true
  }
}

resource "aws_s3_bucket" "backup" {
  provider            = aws.backup
  bucket              = local.backup_bucket
  bucket_namespace    = "account-regional"
  object_lock_enabled = true
  force_destroy       = false
  tags = {
    Name = local.backup_bucket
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

resource "aws_iam_role" "writer" {
  provider           = aws.primary
  name               = "fbx-production-writer"
  assume_role_policy = local.ec2_assume
  tags = {
    Name = "fbx-production-writer"
  }
}

resource "aws_iam_role" "verifier" {
  provider           = aws.primary
  name               = "fbx-production-verifier"
  assume_role_policy = local.ec2_assume
  tags = {
    Name = "fbx-production-verifier"
  }
}

resource "aws_iam_role" "replication" {
  provider           = aws.primary
  name               = "fbx-production-replication"
  assume_role_policy = local.replication_assume
  tags = {
    Name = "fbx-production-replication"
  }
}

resource "aws_iam_role" "operator" {
  provider           = aws.primary
  name               = "fbx-production-operator"
  assume_role_policy = local.operator_assume
  tags = {
    Name = "fbx-production-operator"
  }
}

resource "aws_iam_role_policy" "writer" {
  provider = aws.primary
  name     = "fbx-production-writer-primary"
  role     = aws_iam_role.writer.name
  policy   = jsonencode(local.writer_policy)
}

resource "aws_iam_role_policy" "writer_ecr" {
  provider = aws.primary
  name     = "fbx-production-writer-images"
  role     = aws_iam_role.writer.name
  policy   = jsonencode(local.writer_ecr_policy)
}

resource "aws_iam_role_policy" "verifier" {
  provider = aws.primary
  name     = "fbx-production-verifier-records"
  role     = aws_iam_role.verifier.name
  policy   = jsonencode(local.verifier_policy)
}

resource "aws_iam_role_policy" "verifier_ecr" {
  provider = aws.primary
  name     = "fbx-production-verifier-image"
  role     = aws_iam_role.verifier.name
  policy   = jsonencode(local.verifier_ecr_policy)
}

resource "aws_iam_role_policy" "replication" {
  provider = aws.primary
  name     = "fbx-production-replication-records"
  role     = aws_iam_role.replication.name
  policy   = jsonencode(local.replication_policy)
}

resource "aws_iam_role_policy" "operator" {
  provider = aws.primary
  name     = "fbx-production-operator-holds"
  role     = aws_iam_role.operator.name
  policy   = jsonencode(local.operator_policy)
}

resource "aws_iam_instance_profile" "writer" {
  provider = aws.primary
  name     = "fbx-production-writer"
  role     = aws_iam_role.writer.name
}

resource "aws_iam_instance_profile" "verifier" {
  count    = var.verifier_host ? 1 : 0
  provider = aws.primary
  name     = "fbx-production-verifier"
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
  name     = "fbx-production-alerts"
}

resource "aws_sns_topic_policy" "alerts" {
  provider = aws.primary
  arn      = aws_sns_topic.alerts.arn
  policy   = jsonencode(local.alerts_topic_policy)
}

resource "aws_sns_topic_subscription" "alerts" {
  count      = var.alert_subscription == null ? 0 : 1
  provider   = aws.primary
  topic_arn  = local.alerts_topic_arn
  protocol   = var.alert_subscription.protocol
  endpoint   = var.alert_subscription.endpoint
  depends_on = [aws_sns_topic.alerts]
}

resource "aws_budgets_budget" "production" {
  provider     = aws.primary
  name         = "fbx-production-records-monthly"
  budget_type  = "COST"
  limit_amount = var.budget_usd
  limit_unit   = "USD"
  time_unit    = "MONTHLY"

  dynamic "notification" {
    for_each = [50, 80, 100]
    content {
      comparison_operator        = "GREATER_THAN"
      threshold                  = notification.value
      threshold_type             = "PERCENTAGE"
      notification_type          = "ACTUAL"
      subscriber_email_addresses = [var.budget_email]
    }
  }
}

resource "aws_s3_bucket_notification" "replication" {
  provider = aws.primary
  bucket   = aws_s3_bucket.primary.bucket
  topic {
    topic_arn = local.alerts_topic_arn
    events    = ["s3:Replication:OperationFailedReplication", "s3:Replication:OperationMissedThreshold"]
  }
  depends_on = [aws_sns_topic_policy.alerts]
}

resource "aws_cloudwatch_metric_alarm" "replication_failure" {
  provider          = aws.primary
  alarm_name        = "fbx-production-replication-failure"
  alarm_description = "S3 replication failed a copy to the production backup bucket"
  namespace         = "AWS/S3"
  metric_name       = "OperationsFailedReplication"
  dimensions = {
    SourceBucket      = local.primary_bucket
    DestinationBucket = local.backup_bucket
    RuleId            = local.rule_id
  }
  statistic           = "Sum"
  period              = 300
  evaluation_periods  = 1
  threshold           = 1
  comparison_operator = "GreaterThanOrEqualToThreshold"
  treat_missing_data  = var.alarms_armed ? "breaching" : "missing"
  actions_enabled     = var.alarms_armed
  alarm_actions       = [local.alerts_topic_arn]
  ok_actions          = [local.alerts_topic_arn]
  depends_on          = [aws_sns_topic_policy.alerts]
}

resource "aws_cloudwatch_metric_alarm" "replication_latency" {
  provider          = aws.primary
  alarm_name        = "fbx-production-replication-latency"
  alarm_description = "S3 replication is behind the Replication Time Control threshold"
  namespace         = "AWS/S3"
  metric_name       = "ReplicationLatency"
  dimensions = {
    SourceBucket      = local.primary_bucket
    DestinationBucket = local.backup_bucket
    RuleId            = local.rule_id
  }
  statistic           = "Maximum"
  period              = 300
  evaluation_periods  = 1
  threshold           = local.replication_minutes * 60
  comparison_operator = "GreaterThanThreshold"
  treat_missing_data  = var.alarms_armed ? "breaching" : "missing"
  actions_enabled     = var.alarms_armed
  alarm_actions       = [local.alerts_topic_arn]
  ok_actions          = [local.alerts_topic_arn]
  depends_on          = [aws_sns_topic_policy.alerts]
}
