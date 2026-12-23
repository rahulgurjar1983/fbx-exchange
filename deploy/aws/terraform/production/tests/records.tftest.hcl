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

run "records_buckets_are_named_in_the_production_accounts_regional_namespace" {
  command = plan
  assert {
    condition = (
      aws_s3_bucket.primary.bucket == "fbx-production-records-primary-111122223333-us-east-1-an" &&
      aws_s3_bucket.backup.bucket == "fbx-production-records-backup-111122223333-us-west-2-an" &&
      aws_s3_bucket.primary.bucket_namespace == "account-regional" &&
      aws_s3_bucket.backup.bucket_namespace == "account-regional" &&
      output.primary_bucket == aws_s3_bucket.primary.bucket &&
      output.backup_bucket == aws_s3_bucket.backup.bucket
    )
    error_message = "a production records bucket is not fbx-production-records-<primary|backup>-<account>-<region>-an in the account regional namespace."
  }
}

run "records_buckets_lock_in_compliance_for_2557_days" {
  command = plan
  assert {
    condition = alltrue([
      for lock in [aws_s3_bucket_object_lock_configuration.primary, aws_s3_bucket_object_lock_configuration.backup] :
      lock.rule[0].default_retention[0].mode == "COMPLIANCE" && lock.rule[0].default_retention[0].days == 2557
    ]) && aws_s3_bucket.primary.object_lock_enabled && aws_s3_bucket.backup.object_lock_enabled
    error_message = "both production records buckets must have Object Lock on, with a COMPLIANCE default of 2557 days."
  }
}

run "records_buckets_are_versioned_private_and_owner_enforced" {
  command = plan
  assert {
    condition = alltrue([
      for v in [aws_s3_bucket_versioning.primary, aws_s3_bucket_versioning.backup] : v.versioning_configuration[0].status == "Enabled"
      ]) && alltrue([
      for b in [aws_s3_bucket_public_access_block.primary, aws_s3_bucket_public_access_block.backup] :
      b.block_public_acls && b.block_public_policy && b.ignore_public_acls && b.restrict_public_buckets
      ]) && alltrue([
      for o in [aws_s3_bucket_ownership_controls.primary, aws_s3_bucket_ownership_controls.backup] : o.rule[0].object_ownership == "BucketOwnerEnforced"
      ]) && alltrue([
      for e in [aws_s3_bucket_server_side_encryption_configuration.primary, aws_s3_bucket_server_side_encryption_configuration.backup] :
      one(one(e.rule).apply_server_side_encryption_by_default).sse_algorithm == "AES256"
    ])
    error_message = "a production records bucket is not versioned, private, owner-enforced and encrypted at rest with S3-managed keys."
  }
}

run "the_writer_band_is_one_day_around_the_rule" {
  command = plan
  assert {
    condition = anytrue([
      for statement in jsondecode(aws_iam_role_policy.writer.policy).Statement :
      statement.Effect == "Allow" && flatten([statement.Action]) == ["s3:PutObjectRetention"] &&
      flatten([statement.Resource]) == ["arn:aws:s3:::fbx-production-records-primary-111122223333-us-east-1-an/*"] &&
      try(statement.Condition.StringEquals["s3:object-lock-mode"], "") == "COMPLIANCE" &&
      try(tonumber(statement.Condition.NumericGreaterThanEquals["s3:object-lock-remaining-retention-days"]), 0) == floor(tonumber(replace(regex("pub const RECORD_RETENTION: Duration = ms\\(([0-9_]+)\\);", file("../../../../crates/fbx-budget/src/lib.rs"))[0], "_", "")) / 86400000) - 1 &&
      try(tonumber(statement.Condition.NumericLessThanEquals["s3:object-lock-remaining-retention-days"]), 0) == floor(tonumber(replace(regex("pub const RECORD_RETENTION: Duration = ms\\(([0-9_]+)\\);", file("../../../../crates/fbx-budget/src/lib.rs"))[0], "_", "")) / 86400000) + 1 &&
      try(statement.Condition.Null["s3:object-lock-event-hold"], "") == "true"
    ])
    error_message = "the production writer may lock records only in COMPLIANCE, one day either side of RECORD_RETENTION, with no event hold."
  }
}

run "the_primary_takes_only_seven_year_compliance_locks_and_new_keys" {
  command = plan
  assert {
    condition = (
      anytrue([for s in jsondecode(aws_s3_bucket_policy.primary.policy).Statement : s.Effect == "Deny" && s.Principal == "*" && try(s.Condition.StringNotEquals["s3:object-lock-mode"], "") == "COMPLIANCE"]) &&
      anytrue([for s in jsondecode(aws_s3_bucket_policy.primary.policy).Statement : s.Effect == "Deny" && s.Principal == "*" && try(tonumber(s.Condition.NumericLessThanIfExists["s3:object-lock-remaining-retention-days"]), 0) == floor(tonumber(replace(regex("pub const RECORD_RETENTION: Duration = ms\\(([0-9_]+)\\);", file("../../../../crates/fbx-budget/src/lib.rs"))[0], "_", "")) / 86400000) - 1]) &&
      anytrue([for s in jsondecode(aws_s3_bucket_policy.primary.policy).Statement : s.Effect == "Deny" && s.Principal == "*" && try(s.Condition.StringEquals["s3:object-lock-event-hold"], "") == "ON"]) &&
      anytrue([for s in jsondecode(aws_s3_bucket_policy.primary.policy).Statement : s.Effect == "Deny" && s.Principal == "*" && try(s.Condition.StringNotEquals["s3:if-none-match"], "") == "*"]) &&
      alltrue([
        for p in [aws_s3_bucket_policy.primary.policy, aws_s3_bucket_policy.backup.policy] :
        anytrue([for s in jsondecode(p).Statement : s.Effect == "Deny" && s.Principal == "*" && contains(flatten([s.Action]), "s3:DeleteObjectVersion") && contains(flatten([s.Action]), "s3:DeleteObject") && !can(s.Condition)]) &&
        anytrue([for s in jsondecode(p).Statement : s.Effect == "Deny" && try(s.Condition.Bool["aws:SecureTransport"], "") == "false"])
      ])
    )
    error_message = "the production primary must refuse a put without a COMPLIANCE lock of at least the floor, with an event hold, or over an existing key; both buckets must deny every delete and plain HTTP."
  }
}

run "the_backup_takes_only_replicas" {
  command = plan
  assert {
    condition = anytrue([
      for s in jsondecode(aws_s3_bucket_policy.backup.policy).Statement :
      s.Effect == "Deny" && contains(flatten([s.Action]), "s3:PutObject") &&
      try(s.Condition.ArnNotEquals["aws:PrincipalArn"], "") == "arn:aws:iam::111122223333:role/fbx-production-replication"
    ])
    error_message = "the production backup bucket accepts writes from a principal other than its replication role."
  }
}

run "replication_copies_every_key_with_rtc_in_15_minutes" {
  command = plan
  assert {
    condition = (
      length(aws_s3_bucket_replication_configuration.primary.rule) == 1 &&
      aws_s3_bucket_replication_configuration.primary.role == "arn:aws:iam::111122223333:role/fbx-production-replication" &&
      one(aws_s3_bucket_replication_configuration.primary.rule).status == "Enabled" &&
      one(one(aws_s3_bucket_replication_configuration.primary.rule).filter).prefix == "" &&
      one(one(aws_s3_bucket_replication_configuration.primary.rule).delete_marker_replication).status == "Enabled" &&
      one(one(aws_s3_bucket_replication_configuration.primary.rule).destination).bucket == "arn:aws:s3:::fbx-production-records-backup-111122223333-us-west-2-an" &&
      one(one(aws_s3_bucket_replication_configuration.primary.rule).destination).storage_class == "STANDARD" &&
      one(one(one(aws_s3_bucket_replication_configuration.primary.rule).destination).replication_time).status == "Enabled" &&
      one(one(one(one(aws_s3_bucket_replication_configuration.primary.rule).destination).replication_time).time).minutes == 15 &&
      one(one(one(aws_s3_bucket_replication_configuration.primary.rule).destination).metrics).status == "Enabled" &&
      one(one(one(one(aws_s3_bucket_replication_configuration.primary.rule).destination).metrics).event_threshold).minutes == 15
    )
    error_message = "production replication must copy every key and delete marker to the backup bucket in STANDARD with Replication Time Control and metrics at 15 minutes."
  }
}

run "the_verifier_reads_the_backup_and_only_lock_metadata_of_the_primary" {
  command = plan
  assert {
    condition = (
      aws_iam_role.verifier.name == "fbx-production-verifier" &&
      sort(distinct(flatten([for s in jsondecode(aws_iam_role_policy.verifier.policy).Statement : flatten([s.Action]) if s.Effect == "Allow" && contains(flatten([s.Resource]), "arn:aws:s3:::fbx-production-records-backup-111122223333-us-west-2-an/*")]))) ==
      sort(["s3:GetObject", "s3:GetObjectLegalHold", "s3:GetObjectRetention", "s3:GetObjectVersion"]) &&
      sort(distinct(flatten([for s in jsondecode(aws_iam_role_policy.verifier.policy).Statement : flatten([s.Action]) if s.Effect == "Allow" && anytrue([for r in flatten([s.Resource]) : startswith(r, "arn:aws:s3:::fbx-production-records-primary-")])]))) ==
      sort(["s3:GetObjectLegalHold", "s3:GetObjectRetention", "s3:GetReplicationConfiguration", "s3:ListBucket", "s3:ListBucketVersions"]) &&
      anytrue([for s in jsondecode(aws_iam_role_policy.verifier.policy).Statement : s.Effect == "Allow" && flatten([s.Action]) == ["cloudwatch:PutMetricData"] && try(s.Condition.StringEquals["cloudwatch:namespace"], "") == "FBX/Verifier"]) &&
      alltrue([for s in jsondecode(aws_iam_role_policy.verifier.policy).Statement : alltrue([for a in flatten([s.Action]) : startswith(a, "s3:Get") || startswith(a, "s3:List") || a == "cloudwatch:PutMetricData"]) if s.Effect == "Allow"])
    )
    error_message = "the production verifier must read objects of the backup bucket only, list and read lock metadata of the primary without s3:GetObject (plan 1zzd D1), and put metrics in FBX/Verifier alone."
  }
}

run "the_verifier_role_denies_ssm_secrets_and_the_database_backup_bucket" {
  command = plan
  assert {
    condition = (
      anytrue([for s in jsondecode(aws_iam_role_policy.verifier.policy).Statement : s.Effect == "Deny" && contains(flatten([s.Action]), "ssm:*") && contains(flatten([s.Action]), "secretsmanager:*") && contains(flatten([s.Action]), "kms:Decrypt") && flatten([s.Resource]) == ["*"]]) &&
      anytrue([for s in jsondecode(aws_iam_role_policy.verifier.policy).Statement : s.Effect == "Deny" && flatten([s.Action]) == ["s3:*"] && toset(flatten([s.Resource])) == toset(["arn:aws:s3:::fbx-production-database-backup-111122223333-us-west-2-an", "arn:aws:s3:::fbx-production-database-backup-111122223333-us-west-2-an/*"])]) &&
      anytrue([for s in jsondecode(aws_iam_role_policy.verifier.policy).Statement : s.Effect == "Deny" && toset(flatten([s.Action])) == toset(["s3:Put*", "s3:Delete*", "s3:BypassGovernanceRetention", "s3:Replicate*"]) && flatten([s.Resource]) == ["*"]]) &&
      toset(flatten([for s in jsondecode(aws_iam_role_policy.verifier_ecr.policy).Statement : flatten([s.Resource]) if contains(flatten([s.Action]), "ecr:BatchGetImage")])) == toset(["arn:aws:ecr:us-east-1:111122223333:repository/fbx-exchange"]) &&
      aws_iam_role_policy.verifier_ecr.role == aws_iam_role.verifier.name
    )
    error_message = "the production verifier role must deny SSM, Secrets Manager, kms:Decrypt, the database-backup bucket and every S3 write, and pull only the fbx-exchange image (plan 1zzd D9)."
  }
}

run "the_operator_alone_manages_holds" {
  command = plan
  assert {
    condition = (
      contains(flatten([for s in jsondecode(aws_iam_role_policy.operator.policy).Statement : flatten([s.Action]) if s.Effect == "Allow"]), "s3:PutObjectLegalHold") &&
      alltrue([
        for p in [aws_iam_role_policy.writer.policy, aws_iam_role_policy.verifier.policy, aws_iam_role_policy.replication.policy, aws_iam_role_policy.writer_database_backup.policy] :
        !contains(flatten([for s in jsondecode(p).Statement : flatten([s.Action]) if s.Effect == "Allow"]), "s3:PutObjectLegalHold")
      ])
    )
    error_message = "a production role other than the operator can set a legal hold."
  }
}

run "replication_failure_and_latency_report_to_the_production_topic" {
  command = plan
  assert {
    condition = alltrue([
      for a in [aws_cloudwatch_metric_alarm.replication_failure, aws_cloudwatch_metric_alarm.replication_latency] :
      a.alarm_actions == toset(["arn:aws:sns:us-east-1:111122223333:fbx-production-alerts"]) &&
      a.ok_actions == toset(["arn:aws:sns:us-east-1:111122223333:fbx-production-alerts"]) &&
      a.dimensions.SourceBucket == "fbx-production-records-primary-111122223333-us-east-1-an" &&
      a.dimensions.DestinationBucket == "fbx-production-records-backup-111122223333-us-west-2-an"
    ]) && aws_cloudwatch_metric_alarm.replication_latency.threshold == 900 && aws_sns_topic.alerts.name == "fbx-production-alerts"
    error_message = "production replication failure and latency past 15 minutes must report to fbx-production-alerts."
  }
}

run "unarmed_alarms_sit_in_insufficient_data_and_page_nothing" {
  command = plan
  assert {
    condition = alltrue([
      for a in [aws_cloudwatch_metric_alarm.replication_failure, aws_cloudwatch_metric_alarm.replication_latency, aws_cloudwatch_metric_alarm.database_backup_wal_age,
      aws_cloudwatch_metric_alarm.database_backup_full_age, aws_cloudwatch_metric_alarm.database_backup_disk_exhaustion, aws_cloudwatch_metric_alarm.database_backup_delete_markers] :
      a.treat_missing_data != "breaching" && !a.actions_enabled
    ]) && length(aws_sns_topic_subscription.alerts) == 0 && length(aws_sns_topic_subscription.backup_alerts) == 0
    error_message = "by default no production alarm may go to ALARM for missing data or act, and nothing subscribes to the alerts topic: before any data exists each alarm sits in INSUFFICIENT_DATA (plan 1zze section 6b)."
  }
}

run "armed_alarms_treat_silence_as_breaching" {
  command = plan
  variables {
    alarms_armed = true
  }
  assert {
    condition = alltrue([
      for a in [aws_cloudwatch_metric_alarm.replication_failure, aws_cloudwatch_metric_alarm.replication_latency, aws_cloudwatch_metric_alarm.database_backup_wal_age,
      aws_cloudwatch_metric_alarm.database_backup_full_age, aws_cloudwatch_metric_alarm.database_backup_disk_exhaustion] :
      a.treat_missing_data == "breaching" && a.actions_enabled
    ]) && aws_cloudwatch_metric_alarm.database_backup_delete_markers.actions_enabled
    error_message = "armed production alarms must act and treat missing data as breaching (spec 1n section 4)."
  }
}

run "the_alerts_go_to_the_agent_endpoint_slice_28_sets" {
  command = plan
  variables {
    alert_subscription = { protocol = "https", endpoint = "https://agent.example.invalid/alerts" }
  }
  assert {
    condition = (
      length(aws_sns_topic_subscription.alerts) == 1 && aws_sns_topic_subscription.alerts[0].protocol == "https" && aws_sns_topic_subscription.alerts[0].topic_arn == "arn:aws:sns:us-east-1:111122223333:fbx-production-alerts" &&
      length(aws_sns_topic_subscription.backup_alerts) == 1 && aws_sns_topic_subscription.backup_alerts[0].protocol == "https" && aws_sns_topic_subscription.backup_alerts[0].topic_arn == "arn:aws:sns:us-west-2:111122223333:fbx-production-alerts-backup-region"
    )
    error_message = "alert_subscription must subscribe its one endpoint to both production alerts topics, so every alarm reaches it."
  }
}

run "an_email_alert_subscription_is_refused" {
  command = plan
  variables {
    alert_subscription = { protocol = "email", endpoint = "owner@example.invalid" }
  }
  expect_failures = [var.alert_subscription]
}

run "no_records_bucket_takes_a_lifecycle_rule_by_policy" {
  command = plan
  assert {
    condition = alltrue([
      for p in [aws_s3_bucket_policy.primary.policy, aws_s3_bucket_policy.backup.policy] :
      anytrue([for s in jsondecode(p).Statement : s.Effect == "Deny" && s.Principal == "*" && contains(flatten([s.Action]), "s3:PutLifecycleConfiguration") && !can(s.Condition)])
    ])
    error_message = "both production records bucket policies must deny s3:PutLifecycleConfiguration to everyone, so no expiry can be added out of band."
  }
}

run "the_records_have_their_own_production_budget" {
  command = plan
  assert {
    condition = (
      aws_budgets_budget.production.name == "fbx-production-records-monthly" && aws_budgets_budget.production.limit_amount == "80" &&
      length(aws_budgets_budget.production.notification) == 3 && length(aws_budgets_budget.production.cost_filter) == 0 &&
      alltrue([for n in aws_budgets_budget.production.notification : n.subscriber_email_addresses == toset(["budget@example.invalid"])])
    )
    error_message = "the production budget must count the whole account (no tag filter, which reads zero in a new account) at budget_usd and mail budget_email three times."
  }
}

run "the_verifier_host_is_off_by_default" {
  command = plan
  assert {
    condition     = length(aws_instance.verifier) == 0 && length(aws_iam_instance_profile.verifier) == 0 && output.verifier_host == false
    error_message = "the production verifier host is built by default; no verifier binary exists yet."
  }
}

run "the_verifier_host_switch_builds_it_in_the_backup_region" {
  command = plan
  variables {
    verifier_host      = true
    verifier_ami       = "ami-0fedcba9876543210"
    alarms_armed       = true
    alert_subscription = { protocol = "https", endpoint = "https://agent.example.invalid/alerts" }
  }
  assert {
    condition = (
      length(aws_instance.verifier) == 1 &&
      aws_instance.verifier[0].tags.Name == "fbx-production-verifier" &&
      aws_instance.verifier[0].root_block_device[0].encrypted &&
      aws_vpc_security_group_ingress_rule.verifier_ssh[0].cidr_ipv4 == "203.0.113.7/32" &&
      aws_iam_instance_profile.verifier[0].role == "fbx-production-verifier"
    )
    error_message = "verifier_host = true does not build fbx-production-verifier with an encrypted disk, SSH from the operator alone and the verifier identity."
  }
}

run "the_verifier_host_needs_its_ami" {
  command = plan
  variables {
    verifier_host      = true
    verifier_ami       = null
    alarms_armed       = true
    alert_subscription = { protocol = "https", endpoint = "https://agent.example.invalid/alerts" }
  }
  expect_failures = [var.verifier_ami]
}

run "the_images_come_from_the_production_accounts_own_registry" {
  command = plan
  assert {
    condition = (
      toset(keys(aws_ecr_repository.service)) == toset(["fbx-exchange", "fbx-minio", "fbx-chrony", "fbx-front", "fbx-postgres"]) &&
      alltrue([for name, r in aws_ecr_repository.service : r.image_tag_mutability == "IMMUTABLE" && r.image_scanning_configuration[0].scan_on_push]) &&
      output.registry == "111122223333.dkr.ecr.us-east-1.amazonaws.com" &&
      toset(flatten([for s in jsondecode(aws_iam_role_policy.writer_ecr.policy).Statement : flatten([s.Resource]) if contains(flatten([s.Action]), "ecr:BatchGetImage")])) ==
      toset([for n in ["fbx-exchange", "fbx-minio", "fbx-chrony", "fbx-front", "fbx-postgres"] : "arn:aws:ecr:us-east-1:111122223333:repository/${n}"])
    )
    error_message = "the production host does not pull immutable images from the production account's own five repositories alone."
  }
}

run "s3_reports_failed_and_late_replication_to_the_alerts_topic" {
  command = plan
  assert {
    condition = (
      aws_s3_bucket_notification.replication.bucket == "fbx-production-records-primary-111122223333-us-east-1-an" &&
      one(aws_s3_bucket_notification.replication.topic).topic_arn == "arn:aws:sns:us-east-1:111122223333:fbx-production-alerts" &&
      toset(one(aws_s3_bucket_notification.replication.topic).events) == toset(["s3:Replication:OperationFailedReplication", "s3:Replication:OperationMissedThreshold"]) &&
      anytrue([for s in jsondecode(aws_sns_topic_policy.alerts.policy).Statement : s.Effect == "Allow" && try(s.Principal.Service, "") == "s3.amazonaws.com" && try(s.Condition.ArnLike["aws:SourceArn"], "") == "arn:aws:s3:::fbx-production-records-primary-111122223333-us-east-1-an" && try(s.Condition.StringEquals["aws:SourceAccount"], "") == "111122223333"])
    )
    error_message = "S3 must send failed and late replication to fbx-production-alerts, the primary page spec 1n section 4 names."
  }
}
