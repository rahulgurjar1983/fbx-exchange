mock_provider "aws" {
  alias = "primary"
  override_data {
    target = data.aws_caller_identity.current
    values = {
      account_id = "111122223333"
    }
  }
}

mock_provider "aws" {
  alias = "backup"
}

variables {
  production_account = "111122223333"
  operator_cidr      = "203.0.113.7/32"
  ssh_public_key     = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIEexampleexampleexampleexampleexampleexample test"
  exchange_ami       = "ami-0123456789abcdef0"
  budget_email       = "budget@example.invalid"
  alert_subscription = null
  budget_usd         = "80"
  production_domain  = "exchange.example.test"
}

run "database_backup_bucket_is_locked_35_days_in_the_backup_region" {
  command = plan
  assert {
    condition = (
      aws_s3_bucket.database_backup.bucket == "fbx-production-database-backup-111122223333-us-west-2-an" &&
      aws_s3_bucket.database_backup.bucket_namespace == "account-regional" &&
      aws_s3_bucket.database_backup.object_lock_enabled &&
      !aws_s3_bucket.database_backup.force_destroy &&
      aws_s3_bucket_versioning.database_backup.versioning_configuration[0].status == "Enabled" &&
      aws_s3_bucket_object_lock_configuration.database_backup.rule[0].default_retention[0].mode == "COMPLIANCE" &&
      aws_s3_bucket_object_lock_configuration.database_backup.rule[0].default_retention[0].days == 35 &&
      aws_s3_bucket_public_access_block.database_backup.block_public_acls && aws_s3_bucket_public_access_block.database_backup.ignore_public_acls &&
      aws_s3_bucket_public_access_block.database_backup.block_public_policy && aws_s3_bucket_public_access_block.database_backup.restrict_public_buckets &&
      aws_s3_bucket_ownership_controls.database_backup.rule[0].object_ownership == "BucketOwnerEnforced" &&
      output.database_backup_bucket == aws_s3_bucket.database_backup.bucket
    )
    error_message = "B1/B2's production bucket must be fbx-production-database-backup-<account>-us-west-2-an, versioned, private and locked in COMPLIANCE for 35 days."
  }
}

run "database_backup_lifecycle_removes_only_noncurrent_versions" {
  command = plan
  assert {
    condition = alltrue([
      for rule in aws_s3_bucket_lifecycle_configuration.database_backup.rule :
      length(rule.expiration) == 0 || try(rule.expiration[0].expired_object_delete_marker, false) == true
      ]) && anytrue([
      for rule in aws_s3_bucket_lifecycle_configuration.database_backup.rule :
      rule.status == "Enabled" && try(rule.noncurrent_version_expiration[0].noncurrent_days, 0) == 40
    ])
    error_message = "the production database backup lifecycle may remove only noncurrent versions 40 days on and expired markers, never a current object."
  }
}

run "database_backup_policy_denies_version_deletes_retention_changes_and_other_accounts" {
  command = plan
  assert {
    condition = (
      anytrue([for s in jsondecode(aws_s3_bucket_policy.database_backup.policy).Statement : s.Effect == "Deny" && s.Principal == "*" && contains(flatten([s.Action]), "s3:DeleteObjectVersion") && contains(flatten([s.Action]), "s3:PutObjectRetention") && contains(flatten([s.Action]), "s3:BypassGovernanceRetention")]) &&
      anytrue([for s in jsondecode(aws_s3_bucket_policy.database_backup.policy).Statement : s.Effect == "Deny" && try(s.Condition.Bool["aws:SecureTransport"], "") == "false"])
    )
    error_message = "the production database backup bucket must deny plain HTTP, version deletes, retention changes and governance bypass to everyone."
  }
}

run "the_writer_backs_up_with_put_get_list_and_markers_only" {
  command = plan
  assert {
    condition = (
      sort(distinct(flatten([for s in jsondecode(aws_iam_role_policy.writer_database_backup.policy).Statement : flatten([s.Action]) if s.Effect == "Allow" && anytrue([for r in flatten([s.Resource]) : startswith(r, "arn:aws:s3:::fbx-production-database-backup-111122223333-us-west-2-an")])]))) ==
      sort(["s3:DeleteObject", "s3:GetBucketLocation", "s3:GetObject", "s3:GetObjectVersion", "s3:ListBucket", "s3:ListBucketVersions", "s3:PutObject"]) &&
      anytrue([for s in jsondecode(aws_iam_role_policy.writer_database_backup.policy).Statement : s.Effect == "Allow" && flatten([s.Action]) == ["cloudwatch:PutMetricData"] && try(s.Condition.StringEquals["cloudwatch:namespace"], "") == "FBX/DatabaseBackup"]) &&
      aws_iam_role_policy.writer_database_backup.role == aws_iam_role.writer.name && aws_iam_role.writer.name == "fbx-production-writer"
    )
    error_message = "the production writer must hold exactly put, get, list and delete-marker rights on its database backup bucket, and metrics in FBX/DatabaseBackup alone."
  }
}

run "backup_freshness_alarms_page_on_age_disk_and_silence" {
  command = plan
  variables {
    alarms_armed = true
  }
  assert {
    condition = (
      aws_cloudwatch_metric_alarm.database_backup_wal_age.metric_name == "WalAgeSeconds" && aws_cloudwatch_metric_alarm.database_backup_wal_age.threshold == 300 &&
      aws_cloudwatch_metric_alarm.database_backup_full_age.metric_name == "FullAgeSeconds" && aws_cloudwatch_metric_alarm.database_backup_full_age.threshold == 691200 &&
      aws_cloudwatch_metric_alarm.database_backup_disk_exhaustion.metric_name == "WalExhaustionHours" && aws_cloudwatch_metric_alarm.database_backup_disk_exhaustion.threshold == 12 &&
      aws_cloudwatch_metric_alarm.database_backup_disk_exhaustion.comparison_operator == "LessThanThreshold" &&
      alltrue([
        for a in [aws_cloudwatch_metric_alarm.database_backup_wal_age, aws_cloudwatch_metric_alarm.database_backup_full_age, aws_cloudwatch_metric_alarm.database_backup_disk_exhaustion] :
        a.namespace == "FBX/DatabaseBackup" && a.treat_missing_data == "breaching" && startswith(a.alarm_name, "fbx-production-") &&
        a.alarm_actions == toset(["arn:aws:sns:us-east-1:111122223333:fbx-production-alerts"]) && a.ok_actions == toset(["arn:aws:sns:us-east-1:111122223333:fbx-production-alerts"])
      ])
    )
    error_message = "production backup alarms must page fbx-production-alerts on WAL over 300 s, a full over 8 days, under 12 h of disk, and on silence."
  }
}

run "daily_snapshots_keep_seven_of_the_encrypted_exchange_disk" {
  command = plan
  assert {
    condition = (
      aws_dlm_lifecycle_policy.exchange_disk.state == "ENABLED" &&
      aws_dlm_lifecycle_policy.exchange_disk.policy_details[0].target_tags == tomap({ "fbx-backup" = "daily" }) &&
      aws_dlm_lifecycle_policy.exchange_disk.policy_details[0].schedule[0].create_rule[0].interval == 24 &&
      aws_dlm_lifecycle_policy.exchange_disk.policy_details[0].schedule[0].retain_rule[0].count == 7 &&
      aws_dlm_lifecycle_policy.exchange_disk.execution_role_arn == "arn:aws:iam::111122223333:role/fbx-production-dlm" &&
      aws_instance.exchange.root_block_device[0].tags["fbx-backup"] == "daily" &&
      aws_instance.exchange.root_block_device[0].encrypted &&
      aws_instance.exchange.tags.Name == "fbx-production-exchange" &&
      aws_instance.exchange.iam_instance_profile == "fbx-production-writer" &&
      aws_instance.exchange.disable_api_termination &&
      !aws_instance.exchange.root_block_device[0].delete_on_termination
    )
    error_message = "B3 must snapshot the encrypted, tagged fbx-production-exchange disk daily and keep seven; the host runs as the production writer, refuses API termination and keeps its disk if terminated."
  }
}

run "each_disk_key_denies_other_accounts_and_its_own_deletion" {
  command = plan
  assert {
    condition = alltrue([
      for k in [aws_kms_key.disk_primary, aws_kms_key.disk_backup] :
      k.enable_key_rotation && k.deletion_window_in_days == 30 &&
      anytrue([for s in jsondecode(k.policy).Statement : s.Effect == "Deny" && s.Principal == "*" && contains(flatten([s.Action]), "kms:ScheduleKeyDeletion") && contains(flatten([s.Action]), "kms:DisableKey") && !can(s.Condition)]) &&
      anytrue([for s in jsondecode(k.policy).Statement : s.Effect == "Deny" && s.Principal == "*" && flatten([s.Action]) == ["kms:*"] && try(s.Condition.StringNotEquals["aws:PrincipalAccount"], "") == "111122223333" && try(s.Condition.Null["aws:PrincipalAccount"], "") == "false"]) &&
      alltrue([for s in jsondecode(k.policy).Statement : try(s.Principal.AWS, "") == "arn:aws:iam::111122223333:root" if s.Effect == "Allow"])
    ]) && aws_kms_alias.disk_primary.name == "alias/fbx-production-disk" && aws_kms_alias.disk_backup.name == "alias/fbx-production-disk"
    error_message = "each production disk key must rotate, wait 30 days to delete, deny its own deletion and disabling to everyone, deny callers of any other account, and be administered by the production account alone."
  }
}

run "s3_reports_every_b1_delete_marker_to_an_alarm_the_writer_cannot_feed" {
  command = plan
  variables {
    alarms_armed = true
  }
  assert {
    condition = (
      aws_sns_topic.database_backup_events.name == "fbx-production-database-backup-events" &&
      one(aws_s3_bucket_notification.database_backup.topic).topic_arn == "arn:aws:sns:us-west-2:111122223333:fbx-production-database-backup-events" &&
      toset(one(aws_s3_bucket_notification.database_backup.topic).events) == toset(["s3:ObjectRemoved:DeleteMarkerCreated"]) &&
      anytrue([for s in jsondecode(aws_sns_topic_policy.database_backup_events.policy).Statement : s.Effect == "Allow" && try(s.Principal.Service, "") == "s3.amazonaws.com" && try(s.Condition.ArnLike["aws:SourceArn"], "") == "arn:aws:s3:::fbx-production-database-backup-111122223333-us-west-2-an" && try(s.Condition.StringEquals["aws:SourceAccount"], "") == "111122223333"]) &&
      aws_cloudwatch_metric_alarm.database_backup_delete_markers.namespace == "AWS/SNS" &&
      aws_cloudwatch_metric_alarm.database_backup_delete_markers.metric_name == "NumberOfMessagesPublished" &&
      aws_cloudwatch_metric_alarm.database_backup_delete_markers.dimensions.TopicName == "fbx-production-database-backup-events" &&
      aws_cloudwatch_metric_alarm.database_backup_delete_markers.statistic == "Sum" &&
      aws_cloudwatch_metric_alarm.database_backup_delete_markers.period == 3600 &&
      aws_cloudwatch_metric_alarm.database_backup_delete_markers.threshold == 20000 &&
      aws_cloudwatch_metric_alarm.database_backup_delete_markers.comparison_operator == "GreaterThanThreshold" &&
      aws_cloudwatch_metric_alarm.database_backup_delete_markers.alarm_actions == toset(["arn:aws:sns:us-west-2:111122223333:fbx-production-alerts-backup-region"]) &&
      aws_sns_topic.backup_alerts.name == "fbx-production-alerts-backup-region"
    )
    error_message = "S3 must send every B1 delete marker to fbx-production-database-backup-events, and an AWS/SNS alarm above 20,000 an hour must report to the backup-region alerts topic (plan 1zze section 6c)."
  }
}
