mock_provider "aws" {
  alias = "primary"
  override_data {
    target = data.aws_caller_identity.current
    values = {
      account_id = "688090942172"
    }
  }
  mock_resource "aws_ses_domain_dkim" {
    defaults = {
      dkim_tokens = ["dkimonetoken", "dkimtwotoken", "dkimthreetoken"]
    }
  }
}

mock_provider "aws" {
  alias = "backup"
}

variables {
  operator_cidr    = "203.0.113.7/32"
  ssh_public_key   = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIEexampleexampleexampleexampleexampleexample test"
  exchange_ami     = "ami-0123456789abcdef0"
  alert_email      = "alerts@example.invalid"
  budget_usd       = "60"
  phase            = "certification"
  tester_addresses = ["tester-a@example.test", "tester-b@example.test"]
}

run "database_backup_bucket_is_locked_versioned_and_private_in_the_backup_region" {
  command = plan
  assert {
    condition = (
      aws_s3_bucket.database_backup.bucket == "fbx-pilot-database-backup-688090942172-us-west-2-an" &&
      aws_s3_bucket.database_backup.object_lock_enabled &&
      !aws_s3_bucket.database_backup.force_destroy &&
      aws_s3_bucket_versioning.database_backup.versioning_configuration[0].status == "Enabled" &&
      aws_s3_bucket_object_lock_configuration.database_backup.rule[0].default_retention[0].mode == "COMPLIANCE" &&
      aws_s3_bucket_object_lock_configuration.database_backup.rule[0].default_retention[0].days == 35
    )
    error_message = "the database backup bucket is not in the backup region's namespace, versioned and locked in compliance mode for 35 days."
  }
  assert {
    condition = (
      aws_s3_bucket_public_access_block.database_backup.block_public_acls && aws_s3_bucket_public_access_block.database_backup.ignore_public_acls &&
      aws_s3_bucket_public_access_block.database_backup.block_public_policy && aws_s3_bucket_public_access_block.database_backup.restrict_public_buckets &&
      aws_s3_bucket_ownership_controls.database_backup.rule[0].object_ownership == "BucketOwnerEnforced" &&
      one(one(aws_s3_bucket_server_side_encryption_configuration.database_backup.rule).apply_server_side_encryption_by_default).sse_algorithm == "AES256"
    )
    error_message = "the database backup bucket allows public access, object ACLs, or is not encrypted at rest."
  }
}

run "database_backup_lifecycle_removes_only_noncurrent_versions_after_the_lock" {
  command = plan
  assert {
    condition = alltrue([
      for rule in aws_s3_bucket_lifecycle_configuration.database_backup.rule :
      length(rule.expiration) == 0 || try(rule.expiration[0].expired_object_delete_marker, false) == true
    ])
    error_message = "a database backup lifecycle rule expires current objects; only noncurrent versions and expired markers may go."
  }
  assert {
    condition = anytrue([
      for rule in aws_s3_bucket_lifecycle_configuration.database_backup.rule :
      rule.status == "Enabled" && try(rule.noncurrent_version_expiration[0].noncurrent_days, 0) == 40
    ])
    error_message = "noncurrent database backup versions must go 40 days after they stop being current, past the 35-day lock."
  }
  assert {
    condition = anytrue([
      for rule in aws_s3_bucket_lifecycle_configuration.database_backup.rule :
      rule.status == "Enabled" && try(rule.expiration[0].expired_object_delete_marker, false) == true
    ])
    error_message = "the database backup bucket does not remove expired delete markers."
  }
  assert {
    condition = anytrue([
      for rule in aws_s3_bucket_lifecycle_configuration.database_backup.rule :
      rule.status == "Enabled" && try(rule.abort_incomplete_multipart_upload[0].days_after_initiation, 0) == 7
    ])
    error_message = "the database backup bucket does not abort uploads left incomplete for 7 days."
  }
}

run "database_backup_policy_denies_insecure_transport_and_every_version_delete" {
  command = plan
  assert {
    condition = (
      contains([for s in jsondecode(aws_s3_bucket_policy.database_backup.policy).Statement : s.Sid if s.Effect == "Deny" && try(s.Condition.Bool["aws:SecureTransport"], "") == "false"], "DenyInsecureTransport") &&
      anytrue([for s in jsondecode(aws_s3_bucket_policy.database_backup.policy).Statement : s.Effect == "Deny" && s.Principal == "*" && contains(flatten([s.Action]), "s3:DeleteObjectVersion") && contains(flatten([s.Action]), "s3:BypassGovernanceRetention") && contains(flatten([s.Action]), "s3:PutObjectRetention")])
    )
    error_message = "the database backup bucket policy must deny insecure transport, and deny version deletes, retention changes and governance bypass to every principal."
  }
}

run "writer_roles_may_put_get_list_and_mark_deleted_only" {
  command = plan
  assert {
    condition = alltrue([
      for p in [aws_iam_role_policy.writer_database_backup, aws_iam_role_policy.cert_writer_database_backup] :
      sort(distinct(flatten([for s in jsondecode(p.policy).Statement : flatten([s.Action]) if s.Effect == "Allow" && anytrue([for r in flatten([s.Resource]) : startswith(r, "arn:aws:s3:::fbx-pilot-database-backup-")])]))) ==
      sort(["s3:DeleteObject", "s3:GetBucketLocation", "s3:GetObject", "s3:GetObjectVersion", "s3:ListBucket", "s3:ListBucketVersions", "s3:PutObject"])
    ])
    error_message = "each writer role must hold exactly put, get, get-version, list, list-versions, location and delete (a marker) on the database backup bucket."
  }
  assert {
    condition = alltrue([
      for p in [aws_iam_role_policy.writer_database_backup, aws_iam_role_policy.cert_writer_database_backup] :
      anytrue([for s in jsondecode(p.policy).Statement : s.Effect == "Allow" && flatten([s.Action]) == ["cloudwatch:PutMetricData"] && try(s.Condition.StringEquals["cloudwatch:namespace"], "") == "FBX/DatabaseBackup"]) &&
      !anytrue([for s in jsondecode(p.policy).Statement : s.Effect == "Allow" && contains(flatten([s.Action]), "s3:DeleteObjectVersion")])
    ])
    error_message = "each writer role must put metrics only in FBX/DatabaseBackup and never delete an object version."
  }
  assert {
    condition = (
      aws_iam_role_policy.writer_database_backup.role == aws_iam_role.writer.name &&
      aws_iam_role_policy.cert_writer_database_backup.role == aws_iam_role.cert_writer.name
    )
    error_message = "the database backup policies are not on the production and certification writer roles."
  }
}

run "freshness_alarms_page_the_alerts_topic_and_treat_silence_as_breaching" {
  command = plan
  assert {
    condition = (
      aws_cloudwatch_metric_alarm.database_backup_wal_age.alarm_name == "fbx-pilot-database-backup-wal-age" &&
      aws_cloudwatch_metric_alarm.database_backup_wal_age.namespace == "FBX/DatabaseBackup" &&
      aws_cloudwatch_metric_alarm.database_backup_wal_age.metric_name == "WalAgeSeconds" &&
      aws_cloudwatch_metric_alarm.database_backup_wal_age.threshold == 300 &&
      aws_cloudwatch_metric_alarm.database_backup_wal_age.comparison_operator == "GreaterThanThreshold" &&
      aws_cloudwatch_metric_alarm.database_backup_wal_age.treat_missing_data == "breaching" &&
      aws_cloudwatch_metric_alarm.database_backup_full_age.alarm_name == "fbx-pilot-database-backup-full-age" &&
      aws_cloudwatch_metric_alarm.database_backup_full_age.metric_name == "FullAgeSeconds" &&
      aws_cloudwatch_metric_alarm.database_backup_full_age.threshold == 691200 &&
      aws_cloudwatch_metric_alarm.database_backup_full_age.treat_missing_data == "breaching"
    )
    error_message = "the backup freshness alarms must fire on WAL older than 300 s and a full backup older than 8 days, and on silence."
  }
  assert {
    condition = alltrue([
      for a in [aws_cloudwatch_metric_alarm.database_backup_wal_age, aws_cloudwatch_metric_alarm.database_backup_full_age] :
      a.alarm_actions == toset(["arn:aws:sns:us-east-1:688090942172:fbx-pilot-alerts"]) && a.ok_actions == toset(["arn:aws:sns:us-east-1:688090942172:fbx-pilot-alerts"])
    ])
    error_message = "the backup freshness alarms do not page the alerts topic on alarm and on recovery."
  }
}

run "daily_snapshots_of_the_exchange_disk_keep_seven" {
  command = plan
  assert {
    condition = (
      aws_dlm_lifecycle_policy.exchange_disk.state == "ENABLED" &&
      aws_dlm_lifecycle_policy.exchange_disk.policy_details[0].resource_types == tolist(["VOLUME"]) &&
      aws_dlm_lifecycle_policy.exchange_disk.policy_details[0].target_tags == tomap({ "fbx-backup" = "daily" }) &&
      aws_dlm_lifecycle_policy.exchange_disk.policy_details[0].schedule[0].create_rule[0].interval == 24 &&
      aws_dlm_lifecycle_policy.exchange_disk.policy_details[0].schedule[0].retain_rule[0].count == 7 &&
      aws_dlm_lifecycle_policy.exchange_disk.execution_role_arn == "arn:aws:iam::688090942172:role/fbx-pilot-dlm" && aws_iam_role.dlm.name == "fbx-pilot-dlm" && aws_iam_role_policy.dlm.role == "fbx-pilot-dlm" &&
      toset(flatten([for st in jsondecode(aws_iam_role_policy.dlm.policy).Statement : flatten([st.Action]) if st.Effect == "Allow"])) == toset(["ec2:CreateSnapshot", "ec2:CreateSnapshots", "ec2:DeleteSnapshot", "ec2:DescribeInstances", "ec2:DescribeVolumes", "ec2:DescribeSnapshots", "ec2:CreateTags"])
    )
    error_message = "Data Lifecycle Manager must snapshot volumes tagged fbx-backup=daily every 24 hours and keep seven, with an inline policy of exactly the snapshot actions (no AWS-managed policy the IAM check cannot judge)."
  }
  assert {
    condition     = aws_instance.exchange.root_block_device[0].tags["fbx-backup"] == "daily"
    error_message = "the exchange host's root volume is not tagged for the daily snapshot."
  }
}

run "the_database_backup_bucket_is_an_output_for_the_play" {
  command = plan
  assert {
    condition     = output.database_backup_bucket == "fbx-pilot-database-backup-688090942172-us-west-2-an"
    error_message = "terraform output database_backup_bucket, which pilot-play.sh reads for host.env, is missing or wrong."
  }
}

run "the_disk_exhaustion_alarm_pages_before_the_disk_fills" {
  command = plan
  assert {
    condition = (
      aws_cloudwatch_metric_alarm.database_backup_disk_exhaustion.alarm_name == "fbx-pilot-database-backup-disk-exhaustion" &&
      aws_cloudwatch_metric_alarm.database_backup_disk_exhaustion.namespace == "FBX/DatabaseBackup" &&
      aws_cloudwatch_metric_alarm.database_backup_disk_exhaustion.metric_name == "WalExhaustionHours" &&
      aws_cloudwatch_metric_alarm.database_backup_disk_exhaustion.statistic == "Minimum" &&
      aws_cloudwatch_metric_alarm.database_backup_disk_exhaustion.threshold == 12 &&
      aws_cloudwatch_metric_alarm.database_backup_disk_exhaustion.comparison_operator == "LessThanThreshold" &&
      aws_cloudwatch_metric_alarm.database_backup_disk_exhaustion.treat_missing_data == "breaching" &&
      strcontains(aws_cloudwatch_metric_alarm.database_backup_disk_exhaustion.alarm_description, "recent WAL growth")
    )
    error_message = "the disk exhaustion alarm must fire below 12 hours at the recent WAL growth, on the least headroom, and on silence."
  }
  assert {
    condition = (
      aws_cloudwatch_metric_alarm.database_backup_disk_exhaustion.alarm_actions == toset(["arn:aws:sns:us-east-1:688090942172:fbx-pilot-alerts"]) &&
      aws_cloudwatch_metric_alarm.database_backup_disk_exhaustion.ok_actions == toset(["arn:aws:sns:us-east-1:688090942172:fbx-pilot-alerts"])
    )
    error_message = "the disk exhaustion alarm does not page the alerts topic on alarm and on recovery."
  }
}

