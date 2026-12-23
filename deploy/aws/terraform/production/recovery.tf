locals {
  database_backup_bucket  = "fbx-production-database-backup-${local.account}-${var.backup_region}-an"
  database_backup_arn     = "arn:aws:s3:::${local.database_backup_bucket}"
  database_backup_objects = "${local.database_backup_arn}/*"
  database_backup_lock    = 35

  backup_alerts_topic_arn    = "arn:aws:sns:${var.backup_region}:${local.account}:fbx-production-alerts-backup-region"
  database_backup_events_arn = "arn:aws:sns:${var.backup_region}:${local.account}:fbx-production-database-backup-events"

  database_backup_writer_policy = {
    Version = "2012-10-17"
    Statement = [
      {
        Sid      = "DatabaseBackupObjects"
        Effect   = "Allow"
        Action   = ["s3:PutObject", "s3:GetObject", "s3:GetObjectVersion", "s3:DeleteObject"]
        Resource = [local.database_backup_objects]
      },
      {
        Sid      = "DatabaseBackupBucket"
        Effect   = "Allow"
        Action   = ["s3:ListBucket", "s3:ListBucketVersions", "s3:GetBucketLocation"]
        Resource = [local.database_backup_arn]
      },
      {
        Sid       = "DatabaseBackupMetrics"
        Effect    = "Allow"
        Action    = ["cloudwatch:PutMetricData"]
        Resource  = ["*"]
        Condition = { StringEquals = { "cloudwatch:namespace" = "FBX/DatabaseBackup" } }
      },
    ]
  }
}

resource "aws_s3_bucket" "database_backup" {
  provider            = aws.backup
  bucket              = local.database_backup_bucket
  bucket_namespace    = "account-regional"
  object_lock_enabled = true
  force_destroy       = false
  tags = {
    Name = local.database_backup_bucket
  }
  lifecycle {
    prevent_destroy = true
  }
}

resource "aws_s3_bucket_versioning" "database_backup" {
  provider = aws.backup
  bucket   = aws_s3_bucket.database_backup.id
  versioning_configuration {
    status = "Enabled"
  }
  lifecycle {
    prevent_destroy = true
  }
}

resource "aws_s3_bucket_object_lock_configuration" "database_backup" {
  provider = aws.backup
  bucket   = aws_s3_bucket.database_backup.id
  rule {
    default_retention {
      mode = "COMPLIANCE"
      days = local.database_backup_lock
    }
  }
  depends_on = [aws_s3_bucket_versioning.database_backup]
  lifecycle {
    prevent_destroy = true
  }
}

resource "aws_s3_bucket_lifecycle_configuration" "database_backup" {
  provider = aws.backup
  bucket   = aws_s3_bucket.database_backup.id
  rule {
    id     = "remove-noncurrent-after-the-lock"
    status = "Enabled"
    filter {}
    noncurrent_version_expiration {
      noncurrent_days = local.database_backup_lock + 5
    }
  }
  rule {
    id     = "remove-expired-delete-markers"
    status = "Enabled"
    filter {}
    expiration {
      expired_object_delete_marker = true
    }
  }
  rule {
    id     = "abort-stale-uploads"
    status = "Enabled"
    filter {}
    abort_incomplete_multipart_upload {
      days_after_initiation = 7
    }
  }
  depends_on = [aws_s3_bucket_versioning.database_backup]
}

resource "aws_s3_bucket_public_access_block" "database_backup" {
  provider                = aws.backup
  bucket                  = aws_s3_bucket.database_backup.id
  block_public_acls       = true
  ignore_public_acls      = true
  block_public_policy     = true
  restrict_public_buckets = true
  lifecycle {
    prevent_destroy = true
  }
}

resource "aws_s3_bucket_ownership_controls" "database_backup" {
  provider = aws.backup
  bucket   = aws_s3_bucket.database_backup.id
  rule {
    object_ownership = "BucketOwnerEnforced"
  }
}

resource "aws_s3_bucket_server_side_encryption_configuration" "database_backup" {
  provider = aws.backup
  bucket   = aws_s3_bucket.database_backup.id
  rule {
    apply_server_side_encryption_by_default {
      sse_algorithm = "AES256"
    }
  }
}

resource "aws_s3_bucket_policy" "database_backup" {
  provider = aws.backup
  bucket   = aws_s3_bucket.database_backup.id
  policy = jsonencode({
    Version = "2012-10-17"
    Statement = [
      {
        Sid       = "DenyOtherAccounts"
        Effect    = "Deny"
        Principal = "*"
        Action    = "s3:*"
        Resource  = [local.database_backup_arn, local.database_backup_objects]
        Condition = local.other_accounts_denied
      },
      {
        Sid       = "DenyInsecureTransport"
        Effect    = "Deny"
        Principal = "*"
        Action    = "s3:*"
        Resource  = [local.database_backup_arn, local.database_backup_objects]
        Condition = { Bool = { "aws:SecureTransport" = "false" } }
      },
      {
        Sid       = "DenyVersionDeletesAndRetentionChanges"
        Effect    = "Deny"
        Principal = "*"
        Action    = ["s3:DeleteObjectVersion", "s3:PutObjectRetention", "s3:BypassGovernanceRetention"]
        Resource  = [local.database_backup_objects]
      },
    ]
  })
  depends_on = [aws_s3_bucket_public_access_block.database_backup]
  lifecycle {
    prevent_destroy = true
  }
}

resource "aws_iam_role_policy" "writer_database_backup" {
  provider = aws.primary
  name     = "fbx-production-writer-database-backup"
  role     = aws_iam_role.writer.name
  policy   = jsonencode(local.database_backup_writer_policy)
}

resource "aws_cloudwatch_metric_alarm" "database_backup_wal_age" {
  provider            = aws.primary
  alarm_name          = "fbx-production-database-backup-wal-age"
  alarm_description   = "The newest WAL in the production database backup is older than 5 minutes, or the host stopped reporting"
  namespace           = "FBX/DatabaseBackup"
  metric_name         = "WalAgeSeconds"
  statistic           = "Maximum"
  period              = 300
  evaluation_periods  = 1
  threshold           = 300
  comparison_operator = "GreaterThanThreshold"
  treat_missing_data  = var.alarms_armed ? "breaching" : "missing"
  actions_enabled     = var.alarms_armed
  alarm_actions       = [local.alerts_topic_arn]
  ok_actions          = [local.alerts_topic_arn]
  depends_on          = [aws_sns_topic_policy.alerts]
}

resource "aws_cloudwatch_metric_alarm" "database_backup_full_age" {
  provider            = aws.primary
  alarm_name          = "fbx-production-database-backup-full-age"
  alarm_description   = "The newest full production database backup is older than 8 days, or the host stopped reporting"
  namespace           = "FBX/DatabaseBackup"
  metric_name         = "FullAgeSeconds"
  statistic           = "Maximum"
  period              = 3600
  evaluation_periods  = 1
  threshold           = 691200
  comparison_operator = "GreaterThanThreshold"
  treat_missing_data  = var.alarms_armed ? "breaching" : "missing"
  actions_enabled     = var.alarms_armed
  alarm_actions       = [local.alerts_topic_arn]
  ok_actions          = [local.alerts_topic_arn]
  depends_on          = [aws_sns_topic_policy.alerts]
}

resource "aws_cloudwatch_metric_alarm" "database_backup_disk_exhaustion" {
  provider            = aws.primary
  alarm_name          = "fbx-production-database-backup-disk-exhaustion"
  alarm_description   = "At the recent WAL growth the production host's free disk lasts under 12 hours, or the host stopped reporting; restore S3 access (docs/pilot-runbook.md) before it fills"
  namespace           = "FBX/DatabaseBackup"
  metric_name         = "WalExhaustionHours"
  statistic           = "Minimum"
  period              = 300
  evaluation_periods  = 1
  threshold           = 12
  comparison_operator = "LessThanThreshold"
  treat_missing_data  = var.alarms_armed ? "breaching" : "missing"
  actions_enabled     = var.alarms_armed
  alarm_actions       = [local.alerts_topic_arn]
  ok_actions          = [local.alerts_topic_arn]
  depends_on          = [aws_sns_topic_policy.alerts]
}

resource "aws_iam_role" "dlm" {
  provider = aws.primary
  name     = "fbx-production-dlm"
  assume_role_policy = jsonencode({
    Version = "2012-10-17"
    Statement = [{
      Effect    = "Allow"
      Action    = "sts:AssumeRole"
      Principal = { Service = "dlm.amazonaws.com" }
    }]
  })
}

resource "aws_iam_role_policy" "dlm" {
  provider = aws.primary
  name     = "fbx-production-dlm-snapshots"
  role     = aws_iam_role.dlm.name
  policy = jsonencode({
    Version = "2012-10-17"
    Statement = [
      {
        Sid      = "Snapshots"
        Effect   = "Allow"
        Action   = ["ec2:CreateSnapshot", "ec2:CreateSnapshots", "ec2:DeleteSnapshot", "ec2:DescribeInstances", "ec2:DescribeVolumes", "ec2:DescribeSnapshots"]
        Resource = ["*"]
      },
      {
        Sid      = "TagSnapshots"
        Effect   = "Allow"
        Action   = ["ec2:CreateTags"]
        Resource = ["arn:aws:ec2:*::snapshot/*"]
      },
    ]
  })
}

resource "aws_dlm_lifecycle_policy" "exchange_disk" {
  provider           = aws.primary
  description        = "fbx-production exchange disk daily keep 7"
  execution_role_arn = "arn:aws:iam::${local.account}:role/${aws_iam_role.dlm.name}"
  state              = "ENABLED"
  policy_details {
    resource_types = ["VOLUME"]
    target_tags = {
      "fbx-backup" = "daily"
    }
    schedule {
      name      = "daily"
      copy_tags = true
      create_rule {
        interval      = 24
        interval_unit = "HOURS"
        times         = ["05:00"]
      }
      retain_rule {
        count = 7
      }
    }
  }
  depends_on = [aws_iam_role_policy.dlm]
  lifecycle {
    prevent_destroy = true
  }
}

resource "aws_sns_topic" "backup_alerts" {
  provider = aws.backup
  name     = "fbx-production-alerts-backup-region"
}

resource "aws_sns_topic_subscription" "backup_alerts" {
  count      = var.alert_subscription == null ? 0 : 1
  provider   = aws.backup
  topic_arn  = local.backup_alerts_topic_arn
  protocol   = var.alert_subscription.protocol
  endpoint   = var.alert_subscription.endpoint
  depends_on = [aws_sns_topic.backup_alerts]
}

resource "aws_sns_topic_policy" "backup_alerts" {
  provider = aws.backup
  arn      = aws_sns_topic.backup_alerts.arn
  policy = jsonencode({
    Version = "2012-10-17"
    Statement = [
      {
        Sid       = "CloudWatchAlarms"
        Effect    = "Allow"
        Principal = { Service = "cloudwatch.amazonaws.com" }
        Action    = "sns:Publish"
        Resource  = local.backup_alerts_topic_arn
        Condition = { StringEquals = { "aws:SourceAccount" = local.account } }
      },
    ]
  })
}

resource "aws_sns_topic" "database_backup_events" {
  provider = aws.backup
  name     = "fbx-production-database-backup-events"
}

resource "aws_sns_topic_policy" "database_backup_events" {
  provider = aws.backup
  arn      = aws_sns_topic.database_backup_events.arn
  policy = jsonencode({
    Version = "2012-10-17"
    Statement = [
      {
        Sid       = "DeleteMarkersOfB1"
        Effect    = "Allow"
        Principal = { Service = "s3.amazonaws.com" }
        Action    = "sns:Publish"
        Resource  = local.database_backup_events_arn
        Condition = {
          StringEquals = { "aws:SourceAccount" = local.account }
          ArnLike      = { "aws:SourceArn" = local.database_backup_arn }
        }
      },
    ]
  })
}

resource "aws_s3_bucket_notification" "database_backup" {
  provider = aws.backup
  bucket   = aws_s3_bucket.database_backup.id
  topic {
    topic_arn = local.database_backup_events_arn
    events    = ["s3:ObjectRemoved:DeleteMarkerCreated"]
  }
  depends_on = [aws_sns_topic_policy.database_backup_events]
}

resource "aws_cloudwatch_metric_alarm" "database_backup_delete_markers" {
  provider            = aws.backup
  alarm_name          = "fbx-production-database-backup-delete-markers"
  alarm_description   = "S3 reported more than 20,000 delete markers on the production database backup in an hour; the writer cannot feed this signal (plan 1zze section 6c)"
  namespace           = "AWS/SNS"
  metric_name         = "NumberOfMessagesPublished"
  dimensions          = { TopicName = "fbx-production-database-backup-events" }
  statistic           = "Sum"
  period              = 3600
  evaluation_periods  = 1
  threshold           = 20000
  comparison_operator = "GreaterThanThreshold"
  treat_missing_data  = "notBreaching"
  actions_enabled     = var.alarms_armed
  alarm_actions       = [local.backup_alerts_topic_arn]
  ok_actions          = [local.backup_alerts_topic_arn]
  depends_on          = [aws_sns_topic_policy.backup_alerts]
}
