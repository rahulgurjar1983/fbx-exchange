mock_provider "aws" {
  alias = "primary"
}

mock_provider "aws" {
  alias = "backup"
}

variables {
  aws_account_id = "123456789012"
  operator_cidr  = "203.0.113.7/32"
  ssh_public_key = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIEexampleexampleexampleexampleexampleexample test"
  exchange_ami   = "ami-0123456789abcdef0"
  verifier_ami   = "ami-0fedcba9876543210"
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
      aws_s3_bucket_replication_configuration.primary.role == "arn:aws:iam::${var.aws_account_id}:role/fbx-pilot-replication"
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
      ])
    )
    error_message = "the operator role does not apply and release holds in both buckets."
  }
}

run "the_replication_failure_alarm_pages" {
  command = plan
  assert {
    condition = (
      aws_cloudwatch_metric_alarm.replication_failure.namespace == "AWS/S3" &&
      aws_cloudwatch_metric_alarm.replication_failure.metric_name == "OperationsFailedReplication" &&
      aws_cloudwatch_metric_alarm.replication_failure.comparison_operator == "GreaterThanOrEqualToThreshold" &&
      aws_cloudwatch_metric_alarm.replication_failure.threshold == 1 &&
      aws_cloudwatch_metric_alarm.replication_failure.dimensions["RuleId"] == aws_s3_bucket_replication_configuration.primary.rule[0].id &&
      aws_cloudwatch_metric_alarm.replication_failure.dimensions["SourceBucket"] == var.primary_bucket &&
      aws_cloudwatch_metric_alarm.replication_failure.dimensions["DestinationBucket"] == var.backup_bucket &&
      contains(aws_cloudwatch_metric_alarm.replication_failure.alarm_actions, "arn:aws:sns:${var.primary_region}:${var.aws_account_id}:fbx-pilot-alerts")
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
      aws_s3_bucket_notification.replication.topic[0].topic_arn == "arn:aws:sns:${var.primary_region}:${var.aws_account_id}:fbx-pilot-alerts" &&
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
      aws_cloudwatch_metric_alarm.replication_failure.treat_missing_data == "breaching" &&
      aws_cloudwatch_metric_alarm.replication_latency.treat_missing_data == "breaching"
    )
    error_message = "a replication alarm stays quiet when its data is missing."
  }
}

run "the_replication_latency_alarm_watches_rtc" {
  command = plan
  assert {
    condition = (
      aws_cloudwatch_metric_alarm.replication_latency.namespace == "AWS/S3" &&
      aws_cloudwatch_metric_alarm.replication_latency.metric_name == "ReplicationLatency" &&
      aws_cloudwatch_metric_alarm.replication_latency.comparison_operator == "GreaterThanThreshold" &&
      aws_cloudwatch_metric_alarm.replication_latency.threshold == 900 &&
      aws_cloudwatch_metric_alarm.replication_latency.dimensions["SourceBucket"] == var.primary_bucket &&
      aws_cloudwatch_metric_alarm.replication_latency.dimensions["DestinationBucket"] == var.backup_bucket &&
      contains(aws_cloudwatch_metric_alarm.replication_latency.alarm_actions, "arn:aws:sns:${var.primary_region}:${var.aws_account_id}:fbx-pilot-alerts")
    )
    error_message = "the replication latency alarm does not watch the RTC threshold and page."
  }
}

run "the_verifier_runs_on_the_spec_instance" {
  command = plan
  assert {
    condition = (
      aws_instance.verifier.instance_type == "t4g.small" &&
      aws_instance.verifier.iam_instance_profile == "fbx-pilot-verifier" &&
      aws_instance.verifier.metadata_options[0].http_tokens == "required" &&
      aws_instance.verifier.root_block_device[0].encrypted &&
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

run "the_writer_sets_retention_only_at_creation" {
  command = plan
  assert {
    condition = (
      alltrue([
        for statement in jsondecode(aws_iam_role_policy.writer.policy).Statement :
        try(statement.Condition.Bool["s3:ObjectCreationOperation"], null) == "true"
        if statement.Effect == "Allow" && contains(can(tolist(statement.Action)) ? tolist(statement.Action) : [tostring(statement.Action)], "s3:PutObjectRetention")
      ]) &&
      alltrue([
        for statement in jsondecode(aws_iam_role_policy.writer.policy).Statement :
        try(statement.Condition, null) == null
        if statement.Effect == "Allow" && contains(can(tolist(statement.Action)) ? tolist(statement.Action) : [tostring(statement.Action)], "s3:PutObject")
      ]) &&
      alltrue(flatten([
        for statement in jsondecode(aws_iam_role_policy.writer.policy).Statement : statement.Effect == "Allow" ? [
          for action in(can(tolist(statement.Action)) ? tolist(statement.Action) : [tostring(statement.Action)]) :
          contains(["s3:PutObject", "s3:PutObjectRetention"], action) || !startswith(action, "s3:Put")
        ] : []
      ]))
    )
    error_message = "the writer can set retention after creation, change holds or bucket settings, or cannot create a plain object."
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
        try(statement.Condition.ArnNotEquals["aws:PrincipalArn"], null) == "arn:aws:iam::${var.aws_account_id}:role/fbx-pilot-replication"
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

