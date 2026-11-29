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
  phase            = "production"
  tester_addresses = ["tester-a@example.test"]
}

run "buckets_are_private" {
  command = plan
  assert {
    condition = alltrue([
      for bucket in [aws_s3_bucket_public_access_block.primary, aws_s3_bucket_public_access_block.backup] :
      bucket.block_public_acls && bucket.ignore_public_acls && bucket.block_public_policy && bucket.restrict_public_buckets
    ])
    error_message = "a records bucket allows public access."
  }
}

run "buckets_keep_every_version" {
  command = plan
  assert {
    condition = (
      aws_s3_bucket_versioning.primary.versioning_configuration[0].status == "Enabled" &&
      aws_s3_bucket_versioning.backup.versioning_configuration[0].status == "Enabled"
    )
    error_message = "a records bucket does not keep every version."
  }
}

run "buckets_lock_records_for_seven_years" {
  command = plan
  assert {
    condition = (
      aws_s3_bucket.primary.object_lock_enabled &&
      aws_s3_bucket.backup.object_lock_enabled &&
      aws_s3_bucket_object_lock_configuration.primary.rule[0].default_retention[0].mode == "COMPLIANCE" &&
      aws_s3_bucket_object_lock_configuration.backup.rule[0].default_retention[0].mode == "COMPLIANCE" &&
      aws_s3_bucket_object_lock_configuration.primary.rule[0].default_retention[0].days == 2557 &&
      aws_s3_bucket_object_lock_configuration.backup.rule[0].default_retention[0].days == 2557
    )
    error_message = "a records bucket is not locked in compliance mode for seven years."
  }
}

run "buckets_use_s3_managed_encryption" {
  command = plan
  assert {
    condition = alltrue([
      for config in [
        aws_s3_bucket_server_side_encryption_configuration.primary,
        aws_s3_bucket_server_side_encryption_configuration.backup,
        ] : alltrue([
          for rule in config.rule : alltrue([
            for encryption in rule.apply_server_side_encryption_by_default :
            encryption.sse_algorithm == "AES256"
          ])
      ])
    ])
    error_message = "a records bucket is not encrypted with an S3-managed key."
  }
}

run "buckets_require_tls_and_conditional_writes" {
  command = plan
  assert {
    condition = (
      alltrue([
        for policy in [jsondecode(aws_s3_bucket_policy.primary.policy), jsondecode(aws_s3_bucket_policy.backup.policy)] :
        anytrue([
          for statement in policy.Statement :
          statement.Effect == "Deny" &&
          try(statement.Condition.Bool["aws:SecureTransport"], null) == "false"
        ])
      ]) &&
      anytrue([
        for statement in jsondecode(aws_s3_bucket_policy.primary.policy).Statement :
        statement.Effect == "Deny" &&
        try(statement.Condition.StringNotEquals["s3:if-none-match"], null) == "*"
      ]) &&
      anytrue([
        for statement in jsondecode(aws_s3_bucket_policy.primary.policy).Statement :
        statement.Effect == "Deny" &&
        contains(
          can(tolist(statement.Action)) ? tolist(statement.Action) : [tostring(statement.Action)],
          "s3:DeleteObjectVersion"
        )
      ])
    )
    error_message = "the bucket policy does not require TLS, create-only puts and no deletes."
  }
}

run "replication_is_enabled_to_the_backup" {
  command = plan
  assert {
    condition = (
      aws_s3_bucket_replication_configuration.primary.rule[0].status == "Enabled" &&
      aws_s3_bucket_replication_configuration.primary.rule[0].destination[0].bucket == "arn:aws:s3:::${var.backup_bucket}" &&
      aws_s3_bucket_replication_configuration.primary.rule[0].filter[0].prefix == "" &&
      aws_s3_bucket_replication_configuration.primary.role == "arn:aws:iam::688090942172:role/fbx-pilot-replication"
    )
    error_message = "replication is not enabled for every key to the backup bucket."
  }
}

run "replication_copies_delete_markers_with_rtc_and_metrics" {
  command = plan
  assert {
    condition = (
      aws_s3_bucket_replication_configuration.primary.rule[0].delete_marker_replication[0].status == "Enabled" &&
      aws_s3_bucket_replication_configuration.primary.rule[0].destination[0].replication_time[0].status == "Enabled" &&
      aws_s3_bucket_replication_configuration.primary.rule[0].destination[0].replication_time[0].time[0].minutes == 15 &&
      aws_s3_bucket_replication_configuration.primary.rule[0].destination[0].metrics[0].status == "Enabled" &&
      aws_s3_bucket_replication_configuration.primary.rule[0].destination[0].metrics[0].event_threshold[0].minutes == 15
    )
    error_message = "replication does not copy delete markers with replication time control and metrics."
  }
}

run "the_writer_cannot_delete_or_bypass_retention" {
  command = plan
  assert {
    condition = alltrue(flatten([
      for statement in jsondecode(aws_iam_role_policy.writer.policy).Statement : statement.Effect == "Allow" ? [
        for action in(can(tolist(statement.Action)) ? tolist(statement.Action) : [tostring(statement.Action)]) :
        !startswith(action, "s3:Delete") && action != "s3:BypassGovernanceRetention"
      ] : []
    ]))
    error_message = "the writer role grants a delete or a retention bypass."
  }
}

run "the_writer_writes_and_reads_the_primary_alone" {
  command = plan
  assert {
    condition = (
      anytrue([
        for statement in jsondecode(aws_iam_role_policy.writer.policy).Statement :
        statement.Effect == "Allow" &&
        contains(
          can(tolist(statement.Resource)) ? tolist(statement.Resource) : [tostring(statement.Resource)],
          "arn:aws:s3:::${var.primary_bucket}/*"
        ) &&
        contains(
          can(tolist(statement.Action)) ? tolist(statement.Action) : [tostring(statement.Action)],
          "s3:PutObject"
        )
      ]) &&
      anytrue([
        for statement in jsondecode(aws_iam_role_policy.writer.policy).Statement :
        statement.Effect == "Allow" &&
        contains(
          can(tolist(statement.Resource)) ? tolist(statement.Resource) : [tostring(statement.Resource)],
          "arn:aws:s3:::${var.primary_bucket}/*"
        ) &&
        contains(
          can(tolist(statement.Action)) ? tolist(statement.Action) : [tostring(statement.Action)],
          "s3:GetObject"
        )
      ]) &&
      anytrue([
        for statement in jsondecode(aws_iam_role_policy.writer.policy).Statement :
        statement.Effect == "Allow" &&
        contains(
          can(tolist(statement.Resource)) ? tolist(statement.Resource) : [tostring(statement.Resource)],
          "arn:aws:s3:::${var.backup_bucket}"
        ) &&
        length(can(tolist(statement.Action)) ? tolist(statement.Action) : [tostring(statement.Action)]) == 4 &&
        alltrue([
          for action in(can(tolist(statement.Action)) ? tolist(statement.Action) : [tostring(statement.Action)]) :
          contains(["s3:ListBucket", "s3:GetBucketLocation", "s3:GetBucketVersioning", "s3:GetBucketObjectLockConfiguration"], action)
        ])
      ]) &&
      alltrue(flatten([
        for statement in jsondecode(aws_iam_role_policy.writer.policy).Statement : [
          for resource in(can(tolist(statement.Resource)) ? tolist(statement.Resource) : [tostring(statement.Resource)]) :
          !strcontains(resource, var.backup_bucket) || (
            statement.Effect == "Allow" &&
            alltrue([
              for action in(can(tolist(statement.Action)) ? tolist(statement.Action) : [tostring(statement.Action)]) :
              contains(["s3:ListBucket", "s3:GetBucketLocation", "s3:GetBucketVersioning", "s3:GetBucketObjectLockConfiguration"], action)
            ])
          )
        ]
      ]))
    )
    error_message = "the writer does not write and read the primary while being limited to configuration reads on the backup."
  }
}

run "the_verifier_cannot_write_or_delete" {
  command = plan
  assert {
    condition = alltrue(flatten([
      for statement in jsondecode(aws_iam_role_policy.verifier.policy).Statement : statement.Effect == "Allow" ? [
        for action in(can(tolist(statement.Action)) ? tolist(statement.Action) : [tostring(statement.Action)]) :
        !startswith(action, "s3:Put") && !startswith(action, "s3:Delete") && action != "s3:BypassGovernanceRetention"
      ] : []
    ]))
    error_message = "the verifier role grants a write, a delete or a retention bypass."
  }
}

run "the_verifier_reads_both_buckets" {
  command = plan
  assert {
    condition = alltrue([
      for bucket in [var.primary_bucket, var.backup_bucket] : alltrue([
        for action in ["s3:GetObject", "s3:GetObjectVersion", "s3:GetObjectRetention", "s3:GetObjectLegalHold", "s3:ListBucketVersions", "s3:GetReplicationConfiguration"] :
        contains(flatten([
          for statement in jsondecode(aws_iam_role_policy.verifier.policy).Statement : statement.Effect == "Allow" ? [
            for granted in(can(tolist(statement.Action)) ? tolist(statement.Action) : [tostring(statement.Action)]) : granted
          ] : []
        ]), action)
      ])
    ])
    error_message = "the verifier role cannot read versions and retention from both buckets."
  }
}

run "the_operator_alone_manages_holds" {
  command = plan
  assert {
    condition = (
      contains(flatten([
        for statement in jsondecode(aws_iam_role_policy.operator.policy).Statement : statement.Effect == "Allow" ? [
          for action in(can(tolist(statement.Action)) ? tolist(statement.Action) : [tostring(statement.Action)]) : action
        ] : []
      ]), "s3:PutObjectLegalHold") &&
      contains(flatten([
        for statement in jsondecode(aws_iam_role_policy.operator.policy).Statement : statement.Effect == "Allow" ? [
          for action in(can(tolist(statement.Action)) ? tolist(statement.Action) : [tostring(statement.Action)]) : action
        ] : []
      ]), "s3:GetObjectLegalHold") &&
      alltrue([
        for bucket in [var.primary_bucket, var.backup_bucket] : strcontains(aws_iam_role_policy.operator.policy, bucket)
      ]) &&
      alltrue(flatten([
        for policy in [
          aws_iam_role_policy.writer.policy,
          aws_iam_role_policy.verifier.policy,
          aws_iam_role_policy.replication.policy,
          aws_s3_bucket_policy.primary.policy,
          aws_s3_bucket_policy.backup.policy,
          ] : [
          for statement in jsondecode(policy).Statement : [
            for action in(can(tolist(statement.Action)) ? tolist(statement.Action) : [tostring(statement.Action)]) :
            !contains(["s3:PutObjectLegalHold", "s3:*", "*"], action) && !(endswith(action, "*") && startswith("s3:PutObjectLegalHold", trimsuffix(action, "*")))
          ] if statement.Effect == "Allow"
        ]
      ]))
    )
    error_message = "the operator role does not apply and release holds in both buckets, or another role can."
  }
}

run "the_replication_failure_alarm_pages" {
  command = plan
  assert {
    condition = (
      aws_cloudwatch_metric_alarm.replication_failure[0].namespace == "AWS/S3" &&
      aws_cloudwatch_metric_alarm.replication_failure[0].metric_name == "OperationsFailedReplication" &&
      aws_cloudwatch_metric_alarm.replication_failure[0].comparison_operator == "GreaterThanOrEqualToThreshold" &&
      aws_cloudwatch_metric_alarm.replication_failure[0].threshold == 1 &&
      aws_cloudwatch_metric_alarm.replication_failure[0].dimensions["RuleId"] == aws_s3_bucket_replication_configuration.primary.rule[0].id &&
      aws_cloudwatch_metric_alarm.replication_failure[0].dimensions["SourceBucket"] == var.primary_bucket &&
      aws_cloudwatch_metric_alarm.replication_failure[0].dimensions["DestinationBucket"] == var.backup_bucket &&
      contains(aws_cloudwatch_metric_alarm.replication_failure[0].alarm_actions, "arn:aws:sns:${var.primary_region}:688090942172:fbx-pilot-alerts")
    )
    error_message = "the replication failure alarm does not watch failed copies and page."
  }
}

run "replication_failure_and_threshold_are_events" {
  command = plan
  assert {
    condition = (
      aws_s3_bucket_notification.replication.bucket == var.primary_bucket &&
      length(aws_s3_bucket_notification.replication.topic) == 1 &&
      aws_s3_bucket_notification.replication.topic[0].topic_arn == "arn:aws:sns:${var.primary_region}:688090942172:fbx-pilot-alerts" &&
      contains(aws_s3_bucket_notification.replication.topic[0].events, "s3:Replication:OperationFailedReplication") &&
      contains(aws_s3_bucket_notification.replication.topic[0].events, "s3:Replication:OperationMissedThreshold") &&
      anytrue([
        for statement in jsondecode(aws_sns_topic_policy.alerts.policy).Statement :
        statement.Effect == "Allow" &&
        try(statement.Principal.Service, null) == "s3.amazonaws.com" &&
        try(statement.Condition.ArnLike["aws:SourceArn"], null) == "arn:aws:s3:::${var.primary_bucket}"
      ])
    )
    error_message = "a replication failure or a missed 15-minute threshold does not reach the alerts topic."
  }
}

run "missing_alarm_data_pages" {
  command = plan
  assert {
    condition = (
      aws_cloudwatch_metric_alarm.replication_failure[0].treat_missing_data == "breaching" &&
      aws_cloudwatch_metric_alarm.replication_latency[0].treat_missing_data == "breaching"
    )
    error_message = "a replication alarm stays quiet when its data is missing."
  }
}

run "the_replication_latency_alarm_watches_rtc" {
  command = plan
  assert {
    condition = (
      aws_cloudwatch_metric_alarm.replication_latency[0].namespace == "AWS/S3" &&
      aws_cloudwatch_metric_alarm.replication_latency[0].metric_name == "ReplicationLatency" &&
      aws_cloudwatch_metric_alarm.replication_latency[0].comparison_operator == "GreaterThanThreshold" &&
      aws_cloudwatch_metric_alarm.replication_latency[0].threshold == 900 &&
      aws_cloudwatch_metric_alarm.replication_latency[0].dimensions["SourceBucket"] == var.primary_bucket &&
      aws_cloudwatch_metric_alarm.replication_latency[0].dimensions["DestinationBucket"] == var.backup_bucket &&
      aws_cloudwatch_metric_alarm.replication_latency[0].dimensions["RuleId"] == aws_s3_bucket_replication_configuration.primary.rule[0].id &&
      contains(aws_cloudwatch_metric_alarm.replication_latency[0].alarm_actions, "arn:aws:sns:${var.primary_region}:688090942172:fbx-pilot-alerts")
    )
    error_message = "the replication latency alarm does not watch the RTC threshold and page."
  }
}

run "the_verifier_runs_on_the_spec_instance" {
  command = plan
  variables {
    verifier_host = true
    verifier_ami  = "ami-0fedcba9876543210"
  }
  assert {
    condition = (
      aws_instance.verifier[0].instance_type == "t4g.small" &&
      aws_instance.verifier[0].iam_instance_profile == "fbx-pilot-verifier" &&
      aws_instance.verifier[0].metadata_options[0].http_tokens == "required" &&
      aws_instance.verifier[0].root_block_device[0].encrypted &&
      aws_instance.exchange.iam_instance_profile == "fbx-pilot-writer" &&
      aws_instance.exchange.metadata_options[0].http_tokens == "required" &&
      aws_instance.exchange.root_block_device[0].encrypted
    )
    error_message = "a pilot instance does not run with its scoped instance profile and hardened settings."
  }
}

run "the_pilot_instances_pull_their_images" {
  command = plan
  assert {
    condition = (
      aws_iam_role_policy_attachment.writer_ecr.policy_arn == "arn:aws:iam::aws:policy/AmazonEC2ContainerRegistryReadOnly" &&
      aws_iam_role_policy_attachment.verifier_ecr.policy_arn == "arn:aws:iam::aws:policy/AmazonEC2ContainerRegistryReadOnly" &&
      aws_iam_role_policy_attachment.writer_ecr.role == aws_iam_role.writer.name &&
      aws_iam_role_policy_attachment.verifier_ecr.role == aws_iam_role.verifier.name
    )
    error_message = "a pilot instance role cannot pull its images from ECR."
  }
}

run "the_roles_match_their_names" {
  command = plan
  assert {
    condition = (
      aws_iam_role.writer.name == "fbx-pilot-writer" &&
      aws_iam_role.verifier.name == "fbx-pilot-verifier" &&
      aws_iam_role.replication.name == "fbx-pilot-replication" &&
      aws_iam_role.operator.name == "fbx-pilot-operator"
    )
    error_message = "a pilot role does not carry its spec name."
  }
}

run "the_writer_locks_records_only_in_the_compliance_band" {
  command = plan
  assert {
    condition = (
      anytrue([
        for statement in jsondecode(aws_iam_role_policy.writer.policy).Statement :
        statement.Effect == "Allow" && contains(flatten([statement.Action]), "s3:PutObjectRetention")
      ]) &&
      alltrue([
        for statement in jsondecode(aws_iam_role_policy.writer.policy).Statement :
        jsonencode(try(statement.Condition, null)) == jsonencode({
          Null                     = { "s3:object-lock-event-hold" = "true" }
          NumericGreaterThanEquals = { "s3:object-lock-remaining-retention-days" = tostring(floor(tonumber(replace(regex("pub const RECORD_RETENTION: Duration = ms\\(([0-9_]+)\\);", file("../../../../crates/fbx-budget/src/lib.rs"))[0], "_", "")) / 86400000) - 1) }
          NumericLessThanEquals    = { "s3:object-lock-remaining-retention-days" = tostring(floor(tonumber(replace(regex("pub const RECORD_RETENTION: Duration = ms\\(([0-9_]+)\\);", file("../../../../crates/fbx-budget/src/lib.rs"))[0], "_", "")) / 86400000) + 1) }
          StringEquals             = { "s3:object-lock-mode" = "COMPLIANCE" }
        })
        if statement.Effect == "Allow" && contains(flatten([statement.Action]), "s3:PutObjectRetention")
      ])
    )
    error_message = "the writer cannot set a COMPLIANCE lock inside the 2554-2556 day band without an event hold, or may set another."
  }
  assert {
    condition = alltrue([
      for statement in jsondecode(aws_iam_role_policy.writer.policy).Statement :
      !strcontains(jsonencode(try(statement.Condition, {})), "s3:ObjectCreationOperation")
      if contains(flatten([statement.Action]), "s3:PutObjectRetention")
    ])
    error_message = "a statement on s3:PutObjectRetention uses s3:ObjectCreationOperation, which AWS lists for s3:PutObject only, so it never matches."
  }
  assert {
    condition = (
      alltrue([
        for statement in jsondecode(aws_iam_role_policy.writer.policy).Statement :
        try(statement.Condition, null) == null
        if statement.Effect == "Allow" && contains(flatten([statement.Action]), "s3:PutObject")
      ]) &&
      alltrue(flatten([
        for statement in jsondecode(aws_iam_role_policy.writer.policy).Statement : statement.Effect == "Allow" ? [
          for action in flatten([statement.Action]) :
          contains(["s3:PutObject", "s3:PutObjectRetention"], action) || !startswith(action, "s3:Put")
        ] : []
      ]))
    )
    error_message = "the writer cannot create a plain object, or can change holds or bucket settings."
  }
}

run "the_backup_takes_only_replicas" {
  command = plan
  assert {
    condition = (
      alltrue(flatten([
        for statement in jsondecode(aws_iam_role_policy.replication.policy).Statement : [
          for action in(can(tolist(statement.Action)) ? tolist(statement.Action) : [tostring(statement.Action)]) :
          startswith(action, "s3:Replicate")
        ] if contains(can(tolist(statement.Resource)) ? tolist(statement.Resource) : [tostring(statement.Resource)], "arn:aws:s3:::${var.backup_bucket}/*")
      ])) &&
      anytrue([
        for statement in jsondecode(aws_s3_bucket_policy.backup.policy).Statement :
        statement.Effect == "Deny" &&
        contains(can(tolist(statement.Action)) ? tolist(statement.Action) : [tostring(statement.Action)], "s3:PutObject") &&
        try(statement.Condition.ArnNotEquals["aws:PrincipalArn"], null) == "arn:aws:iam::688090942172:role/fbx-pilot-replication"
      ]) &&
      anytrue([
        for statement in jsondecode(aws_s3_bucket_policy.backup.policy).Statement :
        statement.Effect == "Deny" &&
        contains(can(tolist(statement.Action)) ? tolist(statement.Action) : [tostring(statement.Action)], "s3:DeleteObjectVersion")
      ])
    )
    error_message = "the backup bucket takes writes other than replicas, or allows deletes."
  }
}


run "the_primary_takes_only_seven_year_compliance_locks" {
  command = plan
  assert {
    condition = (
      anytrue([
        for statement in jsondecode(aws_s3_bucket_policy.primary.policy).Statement :
        try(
          statement.Effect == "Deny" && statement.Principal == "*" &&
          contains(tolist(statement.Action), "s3:PutObject") && contains(tolist(statement.Action), "s3:PutObjectRetention") &&
          contains(can(tolist(statement.Resource)) ? tolist(statement.Resource) : [tostring(statement.Resource)], "arn:aws:s3:::${var.primary_bucket}/*") &&
          jsonencode(keys(statement.Condition)) == jsonencode(["StringNotEquals"]) &&
          statement.Condition.StringNotEquals == { "s3:object-lock-mode" = "COMPLIANCE" }
        , false)
      ]) &&
      anytrue([
        for statement in jsondecode(aws_s3_bucket_policy.primary.policy).Statement :
        try(
          statement.Effect == "Deny" && statement.Principal == "*" &&
          contains(tolist(statement.Action), "s3:PutObject") && contains(tolist(statement.Action), "s3:PutObjectRetention") &&
          contains(can(tolist(statement.Resource)) ? tolist(statement.Resource) : [tostring(statement.Resource)], "arn:aws:s3:::${var.primary_bucket}/*") &&
          jsonencode(keys(statement.Condition)) == jsonencode(["NumericLessThanIfExists"]) &&
          jsonencode(keys(statement.Condition.NumericLessThanIfExists)) == jsonencode(["s3:object-lock-remaining-retention-days"]) &&
          tonumber(statement.Condition.NumericLessThanIfExists["s3:object-lock-remaining-retention-days"]) == floor(tonumber(replace(regex("pub const RECORD_RETENTION: Duration = ms\\(([0-9_]+)\\);", file("../../../../crates/fbx-budget/src/lib.rs"))[0], "_", "")) / 86400000) - 1 &&
          tonumber(statement.Condition.NumericLessThanIfExists["s3:object-lock-remaining-retention-days"]) <= aws_s3_bucket_object_lock_configuration.primary.rule[0].default_retention[0].days
        , false)
      ]) &&
      anytrue([
        for statement in jsondecode(aws_s3_bucket_policy.primary.policy).Statement :
        try(
          statement.Effect == "Deny" && statement.Principal == "*" &&
          contains(tolist(statement.Action), "s3:PutObject") && contains(tolist(statement.Action), "s3:PutObjectRetention") &&
          try(statement.Condition.StringEquals["s3:object-lock-event-hold"], null) == "ON"
        , false)
      ])
    )
    error_message = "the primary takes a put without a compliance lock, with less than the exchange's retention, or with an event hold."
  }
}

run "buckets_deny_deletes_of_objects_and_versions" {
  command = plan
  assert {
    condition = alltrue([
      for pair in [
        [jsondecode(aws_s3_bucket_policy.primary.policy), "arn:aws:s3:::${var.primary_bucket}/*"],
        [jsondecode(aws_s3_bucket_policy.backup.policy), "arn:aws:s3:::${var.backup_bucket}/*"],
        ] : anytrue([
          for statement in pair[0].Statement :
          statement.Effect == "Deny" && statement.Principal == "*" && try(statement.Condition, null) == null &&
          contains(can(tolist(statement.Resource)) ? tolist(statement.Resource) : [tostring(statement.Resource)], pair[1]) &&
          contains(can(tolist(statement.Action)) ? tolist(statement.Action) : [tostring(statement.Action)], "s3:DeleteObject") &&
          contains(can(tolist(statement.Action)) ? tolist(statement.Action) : [tostring(statement.Action)], "s3:DeleteObjectVersion")
      ])
    ])
    error_message = "a records bucket does not deny every delete of an object and of a version."
  }
}

run "only_this_account_publishes_alerts" {
  command = plan
  assert {
    condition = (
      anytrue([
        for statement in jsondecode(aws_sns_topic_policy.alerts.policy).Statement :
        statement.Effect == "Allow" &&
        try(statement.Principal.Service, null) == "cloudwatch.amazonaws.com" &&
        statement.Action == "sns:Publish" &&
        try(statement.Condition.StringEquals["aws:SourceAccount"], null) == "688090942172"
      ]) &&
      alltrue([
        for statement in jsondecode(aws_sns_topic_policy.alerts.policy).Statement :
        try(statement.Condition.StringEquals["aws:SourceAccount"], null) == "688090942172"
        if statement.Effect == "Allow"
      ])
    )
    error_message = "the alerts topic takes alarms from CloudWatch without this account's condition, or another statement lacks it."
  }
}

run "the_exchange_host_is_open_only_to_web_and_operator_ssh" {
  command = plan
  assert {
    condition = (
      aws_vpc_security_group_ingress_rule.exchange_ssh.cidr_ipv4 == var.operator_cidr &&
      aws_vpc_security_group_ingress_rule.exchange_ssh.from_port == 22 &&
      aws_vpc_security_group_ingress_rule.exchange_ssh.to_port == 22 &&
      aws_vpc_security_group_ingress_rule.exchange_ssh.ip_protocol == "tcp" &&
      alltrue([
        for pair in [[aws_vpc_security_group_ingress_rule.exchange_http, 80], [aws_vpc_security_group_ingress_rule.exchange_https, 443]] :
        pair[0].cidr_ipv4 == "0.0.0.0/0" && pair[0].from_port == pair[1] && pair[0].to_port == pair[1] && pair[0].ip_protocol == "tcp"
      ]) &&
      length(aws_instance.exchange.vpc_security_group_ids) == 1
    )
    error_message = "the exchange host opens more than 80 and 443 to all, or SSH beyond the operator's /32."
  }
}

run "alerts_reach_the_owner_by_email" {
  command = plan
  assert {
    condition = (
      aws_sns_topic_subscription.alerts.protocol == "email" &&
      aws_sns_topic_subscription.alerts.endpoint == var.alert_email &&
      aws_sns_topic_subscription.alerts.topic_arn == "arn:aws:sns:${var.primary_region}:688090942172:fbx-pilot-alerts"
    )
    error_message = "no one is subscribed to the alerts topic by email."
  }
}

run "an_alert_email_is_required" {
  command = plan
  variables {
    alert_email = ""
  }
  expect_failures = [var.alert_email]
}

run "the_records_have_their_own_monthly_budget_alerting_at_50_80_and_100" {
  command = plan
  assert {
    condition = (
      aws_budgets_budget.pilot.name == "fbx-pilot-records-monthly" &&
      aws_budgets_budget.pilot.budget_type == "COST" &&
      aws_budgets_budget.pilot.limit_amount == var.budget_usd &&
      aws_budgets_budget.pilot.limit_unit == "USD" &&
      aws_budgets_budget.pilot.time_unit == "MONTHLY" &&
      anytrue([for filter in aws_budgets_budget.pilot.cost_filter : filter.name == "TagKeyValue" && tolist(filter.values) == tolist(["user:fbx-part$records"])]) &&
      length(aws_budgets_budget.pilot.notification) == 3 &&
      sort([for n in aws_budgets_budget.pilot.notification : format("%03d", n.threshold)]) == tolist(["050", "080", "100"]) &&
      alltrue([
        for n in aws_budgets_budget.pilot.notification :
        n.threshold_type == "PERCENTAGE" && n.notification_type == "ACTUAL" && n.comparison_operator == "GREATER_THAN" &&
        tolist(n.subscriber_email_addresses) == tolist([var.alert_email])
      ])
    )
    error_message = "the pilot has no monthly cost budget alerting the owner at 50, 80 and 100%."
  }
}

run "a_budget_is_required" {
  command = plan
  variables {
    budget_usd = "0"
  }
  expect_failures = [var.budget_usd]
}

run "the_operator_role_needs_mfa" {
  command = plan
  assert {
    condition = alltrue([
      for statement in jsondecode(aws_iam_role.operator.assume_role_policy).Statement :
      try(statement.Condition.Bool["aws:MultiFactorAuthPresent"], null) == "true"
      if statement.Effect == "Allow"
    ])
    error_message = "the operator role can be assumed without MFA."
  }
}

run "the_verifier_host_is_off_by_default" {
  command = plan
  assert {
    condition = (
      length(aws_instance.verifier) == 0 &&
      length(aws_eip.verifier) == 0 &&
      length(aws_key_pair.verifier) == 0 &&
      length(aws_security_group.verifier) == 0 &&
      length(aws_vpc_security_group_ingress_rule.verifier_ssh) == 0 &&
      length(aws_iam_instance_profile.verifier) == 0 &&
      aws_iam_role.verifier.name == "fbx-pilot-verifier" &&
      aws_s3_bucket.primary.bucket == var.primary_bucket &&
      aws_s3_bucket.backup.bucket == var.backup_bucket &&
      aws_s3_bucket_replication_configuration.primary.rule[0].id == "pilot-records" &&
      aws_cloudwatch_metric_alarm.replication_failure[0].alarm_name == "fbx-pilot-replication-failure" &&
      aws_cloudwatch_metric_alarm.replication_latency[0].alarm_name == "fbx-pilot-replication-latency" &&
      aws_instance.exchange.instance_type == "t3.small"
    )
    error_message = "the default plan builds a verifier host, or leaves out the buckets, roles, replication or alarms."
  }
}

run "the_verifier_host_switch_builds_it" {
  command = plan
  variables {
    verifier_host = true
    verifier_ami  = "ami-0fedcba9876543210"
  }
  assert {
    condition = (
      length(aws_instance.verifier) == 1 &&
      length(aws_eip.verifier) == 1 &&
      length(aws_key_pair.verifier) == 1 &&
      length(aws_security_group.verifier) == 1 &&
      length(aws_iam_instance_profile.verifier) == 1 &&
      aws_instance.verifier[0].root_block_device[0].volume_size == 20 &&
      aws_vpc_security_group_ingress_rule.verifier_ssh[0].cidr_ipv4 == var.operator_cidr &&
      aws_vpc_security_group_ingress_rule.verifier_ssh[0].from_port == 22 &&
      aws_vpc_security_group_ingress_rule.verifier_ssh[0].to_port == 22 &&
      length(aws_instance.verifier[0].vpc_security_group_ids) == 1
    )
    error_message = "verifier_host = true does not build the verifier host with SSH from the operator alone."
  }
}

run "every_s3_condition_key_is_a_real_s3_key" {
  command = plan
  assert {
    condition = (
      length([
        for key in flatten([
          for policy in [
            aws_iam_role_policy.writer.policy,
            aws_iam_role_policy.verifier.policy,
            aws_iam_role_policy.replication.policy,
            aws_iam_role_policy.operator.policy,
            aws_iam_role.writer.assume_role_policy,
            aws_iam_role.verifier.assume_role_policy,
            aws_iam_role.replication.assume_role_policy,
            aws_iam_role.operator.assume_role_policy,
            aws_s3_bucket_policy.primary.policy,
            aws_s3_bucket_policy.backup.policy,
            aws_sns_topic_policy.alerts.policy,
            ] : [
            for statement in jsondecode(policy).Statement : [
              for operator, keys in try(statement.Condition, {}) : [for key, value in keys : key]
            ]
          ]
        ]) : key if startswith(lower(key), "s3:")
      ]) >= 5 &&
      alltrue([
        for key in flatten([
          for policy in [
            aws_iam_role_policy.writer.policy,
            aws_iam_role_policy.verifier.policy,
            aws_iam_role_policy.replication.policy,
            aws_iam_role_policy.operator.policy,
            aws_iam_role.writer.assume_role_policy,
            aws_iam_role.verifier.assume_role_policy,
            aws_iam_role.replication.assume_role_policy,
            aws_iam_role.operator.assume_role_policy,
            aws_s3_bucket_policy.primary.policy,
            aws_s3_bucket_policy.backup.policy,
            aws_sns_topic_policy.alerts.policy,
            ] : [
            for statement in jsondecode(policy).Statement : [
              for operator, keys in try(statement.Condition, {}) : [for key, value in keys : key]
            ]
          ]
        ]) :
        contains([
          "s3:AccessGrantScope", "s3:AccessGrantsInstanceArn", "s3:AccessGrantsLocationScope",
          "s3:AccessPointNetworkOrigin", "s3:AccessPointTag/$${TagKey}", "s3:BucketTag/$${TagKey}",
          "s3:DataAccessPointAccount", "s3:DataAccessPointArn", "s3:ExistingJobOperation", "s3:ExistingJobPriority",
          "s3:ExistingObjectTag/<key>", "s3:InventoryAccessibleOptionalFields", "s3:JobSuspendedCause",
          "s3:ObjectCreationOperation", "s3:RequestJobOperation", "s3:RequestJobPriority", "s3:RequestObjectTag/<key>",
          "s3:RequestObjectTagKeys", "s3:ResourceAccount", "s3:TlsVersion", "s3:annotation-prefix", "s3:authType",
          "s3:delimiter", "s3:deliverySourceArn", "s3:destinationRegion", "s3:if-match", "s3:if-none-match",
          "s3:isReplicationPauseRequest", "s3:locationconstraint", "s3:logType", "s3:max-annotation-results",
          "s3:max-keys", "s3:object-lock-event-hold", "s3:object-lock-event-hold-duration-days",
          "s3:object-lock-legal-hold", "s3:object-lock-mode", "s3:object-lock-remaining-retention-days",
          "s3:object-lock-retain-until-date", "s3:prefix", "s3:resourceArnBeingAuthorized", "s3:signatureAge",
          "s3:signatureversion", "s3:versionid", "s3:x-amz-acl", "s3:x-amz-bucket-namespace",
          "s3:x-amz-content-sha256", "s3:x-amz-copy-source", "s3:x-amz-grant-full-control", "s3:x-amz-grant-read",
          "s3:x-amz-grant-read-acp", "s3:x-amz-grant-write", "s3:x-amz-grant-write-acp", "s3:x-amz-metadata-directive",
          "s3:x-amz-object-annotation-directive", "s3:x-amz-object-if-match", "s3:x-amz-object-ownership",
          "s3:x-amz-server-side-encryption", "s3:x-amz-server-side-encryption-aws-kms-key-id",
          "s3:x-amz-server-side-encryption-customer-algorithm", "s3:x-amz-storage-class",
          "s3:x-amz-website-redirect-location"
        ], key)
        if startswith(lower(key), "s3:")
      ])
    )
    error_message = "a policy uses an s3: condition key that the AWS Service Authorization Reference for Amazon S3 does not list."
  }
}

run "the_default_plan_needs_no_verifier_ami" {
  command = plan
  assert {
    condition     = length(aws_instance.verifier) == 0
    error_message = "the default plan, with no verifier host, needs a verifier AMI."
  }
}

run "the_verifier_host_needs_its_ami" {
  command = plan
  variables {
    verifier_host = true
    verifier_ami  = null
  }
  expect_failures = [var.verifier_ami]
}

run "another_account_is_refused" {
  command = plan
  override_data {
    target = data.aws_caller_identity.current
    values = {
      account_id = "361248982964"
    }
  }
  expect_failures = [data.aws_caller_identity.current]
}

run "buckets_are_named_in_the_pilot_accounts_regional_namespace" {
  command = plan
  assert {
    condition = (
      aws_s3_bucket.primary.bucket == "fbx-pilot-records-primary-688090942172-us-east-1-an" &&
      aws_s3_bucket.backup.bucket == "fbx-pilot-records-backup-688090942172-us-west-2-an" &&
      aws_s3_bucket.primary.bucket_namespace == "account-regional" &&
      aws_s3_bucket.backup.bucket_namespace == "account-regional"
    )
    error_message = "a records bucket is not in the pilot account's regional namespace."
  }
}

run "a_primary_bucket_outside_the_namespace_is_refused" {
  command = plan
  variables {
    primary_bucket = "fbx-pilot-records-primary"
  }
  expect_failures = [var.primary_bucket]
}

run "a_backup_bucket_of_another_region_is_refused" {
  command = plan
  variables {
    backup_bucket = "fbx-pilot-records-backup-688090942172-us-east-1-an"
  }
  expect_failures = [var.backup_bucket]
}

run "the_images_come_from_the_pilot_accounts_own_registry" {
  command = plan
  assert {
    condition = (
      toset(keys(aws_ecr_repository.service)) == toset(["fbx-exchange", "fbx-minio", "fbx-chrony", "fbx-front"]) &&
      alltrue([
        for name, repository in aws_ecr_repository.service :
        repository.name == name && repository.image_tag_mutability == "IMMUTABLE" && repository.image_scanning_configuration[0].scan_on_push
      ]) &&
      output.registry == "688090942172.dkr.ecr.us-east-1.amazonaws.com"
    )
    error_message = "the pilot does not pull immutable, scanned images from its own registry in its primary region."
  }
}

run "the_operator_is_reached_from_the_management_account_with_mfa" {
  command = plan
  assert {
    condition = (
      length(jsondecode(aws_iam_role.operator.assume_role_policy).Statement) == 1 &&
      alltrue([
        for statement in jsondecode(aws_iam_role.operator.assume_role_policy).Statement :
        statement.Effect == "Allow" &&
        statement.Principal.AWS == "arn:aws:iam::361248982964:root" &&
        statement.Condition.Bool["aws:MultiFactorAuthPresent"] == "true"
      ])
    )
    error_message = "the operator role does not trust the management account's MFA sign-ins alone."
  }
}

run "certification_has_no_replication_alarm" {
  command = plan
  variables {
    phase = "certification"
  }
  assert {
    condition     = length(aws_cloudwatch_metric_alarm.replication_failure) == 0 && length(aws_cloudwatch_metric_alarm.replication_latency) == 0
    error_message = "a replication alarm is made in certification, where the primary bucket gets no writes and the alarm no data."
  }
}

run "exchange_down_alarm_pages" {
  command = plan
  assert {
    condition = (
      aws_route53_health_check.exchange.type == "HTTPS" &&
      aws_route53_health_check.exchange.fqdn == var.pilot_domain &&
      aws_route53_health_check.exchange.port == 443 &&
      aws_route53_health_check.exchange.resource_path == "/v1/markets" &&
      aws_route53_health_check.exchange.request_interval == 30 &&
      aws_route53_health_check.exchange.failure_threshold == 3 &&
      length(aws_route53_health_check.exchange.regions) == 3 &&
      aws_route53_health_check.exchange.measure_latency != true &&
      aws_route53_health_check.exchange.search_string == null &&
      aws_cloudwatch_metric_alarm.exchange_down.namespace == "AWS/Route53" &&
      aws_cloudwatch_metric_alarm.exchange_down.metric_name == "HealthCheckStatus" &&
      aws_cloudwatch_metric_alarm.exchange_down.statistic == "Minimum" &&
      aws_cloudwatch_metric_alarm.exchange_down.comparison_operator == "LessThanThreshold" &&
      aws_cloudwatch_metric_alarm.exchange_down.threshold == 1 &&
      aws_cloudwatch_metric_alarm.exchange_down.treat_missing_data == "breaching" &&
      contains(aws_cloudwatch_metric_alarm.exchange_down.alarm_actions, "arn:aws:sns:${var.primary_region}:688090942172:fbx-pilot-alerts") &&
      contains(aws_cloudwatch_metric_alarm.exchange_down.ok_actions, "arn:aws:sns:${var.primary_region}:688090942172:fbx-pilot-alerts")
    )
    error_message = "the exchange's HTTPS health check does not watch /v1/markets on the pilot name, or its alarm does not page the alerts topic."
  }
}

run "exchange_status_checks_page" {
  command = plan
  assert {
    condition = alltrue([
      for pair in [[aws_cloudwatch_metric_alarm.exchange_system_check, "StatusCheckFailed_System"], [aws_cloudwatch_metric_alarm.exchange_instance_check, "StatusCheckFailed_Instance"]] :
      pair[0].namespace == "AWS/EC2" && pair[0].metric_name == pair[1] &&
      pair[0].statistic == "Maximum" && pair[0].comparison_operator == "GreaterThanOrEqualToThreshold" && pair[0].threshold == 1 &&
      pair[0].period == 60 && pair[0].evaluation_periods == 2 && pair[0].treat_missing_data == "breaching" &&
      pair[0].alarm_actions == toset(["arn:aws:sns:${var.primary_region}:688090942172:fbx-pilot-alerts"]) &&
      contains(pair[0].ok_actions, "arn:aws:sns:${var.primary_region}:688090942172:fbx-pilot-alerts")
    ])
    error_message = "an EC2 status check alarm of the exchange host does not page the alerts topic alone, or watches the wrong metric or instance."
  }
}
