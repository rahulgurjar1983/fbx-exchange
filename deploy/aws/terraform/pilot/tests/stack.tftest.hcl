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

run "test_bucket_locks_one_day_and_does_not_replicate" {
  command = plan
  assert {
    condition = (
      aws_s3_bucket.test.bucket == "fbx-pilot-test-records-688090942172-us-east-1-an" &&
      aws_s3_bucket.test.object_lock_enabled &&
      !aws_s3_bucket.test.force_destroy &&
      aws_s3_bucket_object_lock_configuration.test.rule[0].default_retention[0].mode == "COMPLIANCE" &&
      aws_s3_bucket_object_lock_configuration.test.rule[0].default_retention[0].days == 1 &&
      aws_s3_bucket_versioning.test.versioning_configuration[0].status == "Enabled"
    )
    error_message = "the test bucket is not versioned and locked in compliance mode for 1 day, or can be force-destroyed."
  }
  assert {
    condition = (
      aws_s3_bucket_public_access_block.test.block_public_acls && aws_s3_bucket_public_access_block.test.ignore_public_acls &&
      aws_s3_bucket_public_access_block.test.block_public_policy && aws_s3_bucket_public_access_block.test.restrict_public_buckets
    )
    error_message = "the test bucket allows public access."
  }
  assert {
    condition     = aws_s3_bucket_replication_configuration.primary.rule[0].destination[0].bucket == "arn:aws:s3:::${var.backup_bucket}"
    error_message = "the records replication no longer goes to the backup bucket alone."
  }
}

run "test_bucket_lifecycle_expires_current_noncurrent_and_markers" {
  command = plan
  assert {
    condition = anytrue([
      for rule in aws_s3_bucket_lifecycle_configuration.test.rule :
      rule.status == "Enabled" && try(rule.expiration[0].days, 0) == 2 && try(rule.noncurrent_version_expiration[0].noncurrent_days, 0) == 1
    ])
    error_message = "the test bucket does not expire current versions after 2 days and noncurrent ones 1 day later."
  }
  assert {
    condition = anytrue([
      for rule in aws_s3_bucket_lifecycle_configuration.test.rule :
      rule.status == "Enabled" && try(rule.expiration[0].expired_object_delete_marker, false) == true
    ])
    error_message = "the test bucket does not remove expired delete markers."
  }
}

run "certification_role_writes_only_the_test_bucket" {
  command = plan
  assert {
    condition = alltrue(flatten([
      for statement in jsondecode(aws_iam_role_policy.cert_writer.policy).Statement :
      statement.Effect == "Allow" && startswith(join(",", flatten([statement.Action])), "s3:") ? [
        for resource in flatten([statement.Resource]) : startswith(resource, "arn:aws:s3:::fbx-pilot-test-records-688090942172-us-east-1-an")
      ] : [true]
    ]))
    error_message = "the certification role is allowed S3 on something other than the test bucket."
  }
  assert {
    condition = anytrue([
      for statement in jsondecode(aws_iam_role_policy.cert_writer.policy).Statement :
      statement.Effect == "Deny" && statement.Action == "s3:*" &&
      toset(flatten([statement.Resource])) == toset([
        "arn:aws:s3:::${var.primary_bucket}", "arn:aws:s3:::${var.primary_bucket}/*",
        "arn:aws:s3:::${var.backup_bucket}", "arn:aws:s3:::${var.backup_bucket}/*",
      ])
    ])
    error_message = "the certification role has no explicit deny of s3:* on both records buckets."
  }
  assert {
    condition = anytrue([
      for statement in jsondecode(aws_iam_role_policy.writer.policy).Statement :
      statement.Effect == "Deny" && statement.Action == "s3:*" &&
      toset(flatten([statement.Resource])) == toset([
        "arn:aws:s3:::fbx-pilot-test-records-688090942172-us-east-1-an",
        "arn:aws:s3:::fbx-pilot-test-records-688090942172-us-east-1-an/*",
      ])
    ])
    error_message = "the writer role has no explicit deny of s3:* on the test bucket."
  }
  assert {
    condition     = aws_instance.exchange.iam_instance_profile == "fbx-pilot-cert-writer" && aws_iam_instance_profile.cert_writer.role == "fbx-pilot-cert-writer"
    error_message = "a certification exchange host does not run with the certification role."
  }
}

run "a_production_host_runs_with_the_writer_role" {
  command = plan
  variables {
    phase = "production"
  }
  assert {
    condition     = aws_instance.exchange.iam_instance_profile == "fbx-pilot-writer"
    error_message = "a production exchange host does not run with the writer role."
  }
}

run "pilot_zone_holds_host_dkim_mail_from_dmarc_and_mx" {
  command = plan
  assert {
    condition     = aws_route53_zone.pilot.name == "pilot.fbatchex.com"
    error_message = "the delegated zone is not pilot.fbatchex.com."
  }
  assert {
    condition     = aws_route53_record.host.name == "pilot.fbatchex.com" && aws_route53_record.host.type == "A"
    error_message = "pilot.fbatchex.com does not point at the exchange host's Elastic IP."
  }
  assert {
    condition = length(aws_route53_record.dkim) == 3 && alltrue([
      for record in aws_route53_record.dkim : record.type == "CNAME" && record.ttl == 1800
    ])
    error_message = "the zone does not hold the three Easy DKIM CNAMEs."
  }
  assert {
    condition = (
      aws_ses_domain_mail_from.pilot.mail_from_domain == "mail.pilot.fbatchex.com" &&
      aws_route53_record.mail_from_mx.name == "mail.pilot.fbatchex.com" && aws_route53_record.mail_from_mx.type == "MX" &&
      aws_route53_record.mail_from_mx.records == toset(["10 feedback-smtp.us-east-1.amazonses.com"]) &&
      aws_route53_record.mail_from_spf.type == "TXT" && aws_route53_record.mail_from_spf.records == toset(["v=spf1 include:amazonses.com -all"])
    )
    error_message = "the MAIL FROM domain mail.pilot.fbatchex.com lacks its SES MX or its SPF record."
  }
  assert {
    condition     = aws_route53_record.dmarc.name == "_dmarc.pilot.fbatchex.com" && aws_route53_record.dmarc.records == toset(["v=DMARC1; p=reject; rua=mailto:dmarc@pilot.fbatchex.com"])
    error_message = "the zone does not hold DMARC p=reject with reports to dmarc@pilot.fbatchex.com."
  }
  assert {
    condition     = aws_route53_record.inbound_mx.name == "pilot.fbatchex.com" && aws_route53_record.inbound_mx.type == "MX" && aws_route53_record.inbound_mx.records == toset(["10 inbound-smtp.us-east-1.amazonaws.com"])
    error_message = "pilot.fbatchex.com has no MX to SES receiving."
  }
  assert {
    condition = (
      aws_ses_receipt_rule.store.recipients == toset(["pilot.fbatchex.com"]) && aws_ses_receipt_rule.store.enabled &&
      one(aws_ses_receipt_rule.store.s3_action).bucket_name == "fbx-pilot-mail-688090942172-us-east-1-an" &&
      aws_ses_active_receipt_rule_set.pilot.rule_set_name == aws_ses_receipt_rule_set.pilot.rule_set_name
    )
    error_message = "the active receipt rule does not store all mail to pilot.fbatchex.com in the mail bucket."
  }
  assert {
    condition = anytrue([
      for rule in aws_s3_bucket_lifecycle_configuration.mail.rule :
      rule.status == "Enabled" && try(rule.expiration[0].days, 0) == 1
    ])
    error_message = "the mail bucket does not keep mail for 1 day only."
  }
  assert {
    condition = toset([for identity in aws_ses_email_identity.tester : identity.email]) == toset(var.tester_addresses) && (
      aws_ses_domain_identity.pilot.domain == "pilot.fbatchex.com" && aws_ses_domain_dkim.pilot.domain == "pilot.fbatchex.com"
    )
    error_message = "SES does not hold the domain identity and each tester's address."
  }
}

run "ses_user_sends_only_from_no_reply_and_has_no_key_in_state" {
  command = plan
  assert {
    condition     = aws_iam_user.ses_smtp.name == "fbx-pilot-ses-smtp"
    error_message = "the SES user is not fbx-pilot-ses-smtp."
  }
  assert {
    condition = alltrue([
      for statement in jsondecode(aws_iam_user_policy.ses_smtp.policy).Statement :
      statement.Effect == "Allow" && statement.Action == "ses:SendRawEmail" &&
      statement.Condition == { StringEquals = { "ses:FromAddress" = "no-reply@pilot.fbatchex.com" } } &&
      contains(flatten([statement.Resource]), "arn:aws:ses:us-east-1:688090942172:identity/pilot.fbatchex.com") &&
      alltrue([for resource in flatten([statement.Resource]) : startswith(resource, "arn:aws:ses:us-east-1:688090942172:identity/")])
    ]) && length(jsondecode(aws_iam_user_policy.ses_smtp.policy).Statement) == 1
    error_message = "the SES user may do more than send raw mail from no-reply@pilot.fbatchex.com through the pilot's identities."
  }
}

run "ses_bounces_and_complaints_reach_the_alerts_topic" {
  command = plan
  assert {
    condition = toset([for n in aws_ses_identity_notification_topic.feedback : n.notification_type]) == toset(["Bounce", "Complaint"]) && alltrue([
      for n in aws_ses_identity_notification_topic.feedback : n.identity == "pilot.fbatchex.com" && n.topic_arn == "arn:aws:sns:us-east-1:688090942172:fbx-pilot-ses-feedback"
    ])
    error_message = "the domain's bounces and complaints do not go to the feedback topic."
  }
  assert {
    condition = (
      aws_cloudwatch_metric_alarm.ses_feedback.namespace == "AWS/SNS" &&
      aws_cloudwatch_metric_alarm.ses_feedback.metric_name == "NumberOfMessagesPublished" &&
      aws_cloudwatch_metric_alarm.ses_feedback.dimensions == tomap({ TopicName = "fbx-pilot-ses-feedback" }) &&
      aws_cloudwatch_metric_alarm.ses_feedback.threshold == 1 &&
      aws_cloudwatch_metric_alarm.ses_feedback.alarm_actions == toset(["arn:aws:sns:us-east-1:688090942172:fbx-pilot-alerts"])
    )
    error_message = "a bounce or complaint does not page through the alerts topic."
  }
  assert {
    condition = anytrue([
      for statement in jsondecode(aws_sns_topic_policy.ses_feedback.policy).Statement :
      statement.Principal == { Service = "ses.amazonaws.com" } && statement.Action == "sns:Publish" &&
      statement.Condition.StringEquals["aws:SourceAccount"] == "688090942172"
    ])
    error_message = "SES in this account cannot publish to the feedback topic."
  }
}

run "the_certification_writer_locks_records_only_in_the_compliance_band" {
  command = plan
  assert {
    condition = (
      anytrue([
        for statement in jsondecode(aws_iam_role_policy.cert_writer.policy).Statement :
        statement.Effect == "Allow" && contains(flatten([statement.Action]), "s3:PutObjectRetention")
      ]) &&
      alltrue([
        for statement in jsondecode(aws_iam_role_policy.cert_writer.policy).Statement :
        jsonencode(try(statement.Condition, null)) == jsonencode({
          Null                     = { "s3:object-lock-event-hold" = "true" }
          NumericGreaterThanEquals = { "s3:object-lock-remaining-retention-days" = tostring(aws_s3_bucket_object_lock_configuration.test.rule[0].default_retention[0].days - 1) }
          NumericLessThanEquals    = { "s3:object-lock-remaining-retention-days" = tostring(aws_s3_bucket_object_lock_configuration.test.rule[0].default_retention[0].days + 1) }
          StringEquals             = { "s3:object-lock-mode" = "COMPLIANCE" }
        })
        if statement.Effect == "Allow" && contains(flatten([statement.Action]), "s3:PutObjectRetention")
      ])
    )
    error_message = "the certification writer cannot set a COMPLIANCE lock of the test bucket's retention, one day either side, without an event hold, or may set another."
  }
  assert {
    condition = (
      aws_s3_bucket_object_lock_configuration.test.rule[0].default_retention[0].days == 1 &&
      alltrue(flatten([
        for statement in jsondecode(aws_iam_role_policy.cert_writer.policy).Statement : [
          for key, value in try(statement.Condition.NumericLessThanEquals, {}) :
          tonumber(value) < 365
          if key == "s3:object-lock-remaining-retention-days"
        ] if statement.Effect == "Allow" && contains(flatten([statement.Action]), "s3:PutObjectRetention")
      ])) &&
      alltrue([
        for statement in jsondecode(aws_iam_role_policy.cert_writer.policy).Statement :
        can(statement.Condition.NumericLessThanEquals["s3:object-lock-remaining-retention-days"])
        if statement.Effect == "Allow" && contains(flatten([statement.Action]), "s3:PutObjectRetention")
      ])
    )
    error_message = "the certification writer may lock a test record for a year or more, or with no ceiling: the test bucket is emptied at R4 (spec 1x section 4), so its locks are 1 day (spec 1n, Retention per phase)."
  }
  assert {
    condition = alltrue([
      for statement in jsondecode(aws_iam_role_policy.cert_writer.policy).Statement :
      !strcontains(jsonencode(try(statement.Condition, {})), "s3:ObjectCreationOperation")
      if contains(flatten([statement.Action]), "s3:PutObjectRetention")
    ])
    error_message = "a statement on s3:PutObjectRetention uses s3:ObjectCreationOperation, which AWS lists for s3:PutObject only, so it never matches."
  }
  assert {
    condition = (
      alltrue([
        for statement in jsondecode(aws_iam_role_policy.cert_writer.policy).Statement :
        try(statement.Condition, null) == null
        if statement.Effect == "Allow" && contains(flatten([statement.Action]), "s3:PutObject")
      ]) &&
      alltrue(flatten([
        for statement in jsondecode(aws_iam_role_policy.cert_writer.policy).Statement : statement.Effect == "Allow" ? [
          for action in flatten([statement.Action]) :
          contains(["s3:PutObject", "s3:PutObjectRetention"], action) || !startswith(action, "s3:Put")
        ] : []
      ]))
    )
    error_message = "the certification writer cannot create a plain object, or can change holds or bucket settings."
  }
}

run "certification_role_pulls_only_the_pilot_repositories" {
  command = plan
  assert {
    condition = anytrue([
      for statement in jsondecode(aws_iam_role_policy.cert_writer.policy).Statement :
      statement.Effect == "Allow" && statement.Action == ["ecr:GetAuthorizationToken"] && statement.Resource == "*"
    ])
    error_message = "the certification role cannot get an ECR token."
  }
  assert {
    condition = anytrue([
      for statement in jsondecode(aws_iam_role_policy.cert_writer.policy).Statement :
      statement.Effect == "Allow" &&
      toset(flatten([statement.Action])) == toset(["ecr:BatchGetImage", "ecr:GetDownloadUrlForLayer", "ecr:BatchCheckLayerAvailability"]) &&
      toset(flatten([statement.Resource])) == toset([for s in ["fbx-exchange", "fbx-minio", "fbx-chrony", "fbx-front", "fbx-postgres"] : "arn:aws:ecr:us-east-1:688090942172:repository/${s}"])
    ])
    error_message = "the certification role does not pull from the five pilot repositories alone."
  }
}

run "without_ecr_pull_the_certification_role_cannot_pull" {
  command = plan
  variables {
    cert_ecr_pull = false
  }
  assert {
    condition = alltrue([
      for statement in jsondecode(aws_iam_role_policy.cert_writer.policy).Statement :
      !startswith(join(",", flatten([statement.Action])), "ecr:")
    ])
    error_message = "cert_ecr_pull=false leaves an ECR grant on the certification role."
  }
}

run "mail_dns_and_host_resources_are_tagged_fbx_part_host" {
  command = plan
  assert {
    condition = alltrue([
      for tags in [
        aws_route53_zone.pilot.tags, aws_s3_bucket.mail.tags, aws_sns_topic.ses_feedback.tags,
        aws_cloudwatch_metric_alarm.ses_feedback.tags, aws_iam_user.ses_smtp.tags,
        aws_iam_role.cert_writer.tags, aws_iam_instance_profile.cert_writer.tags,
      ] : lookup(tags == null ? {} : tags, "fbx-part", "") == "host"
    ])
    error_message = "a mail, DNS or host resource is not tagged fbx-part=host, so the records budget would count it."
  }
  assert {
    condition     = lookup(aws_s3_bucket.test.tags, "fbx-part", "records") == "records"
    error_message = "the test bucket left fbx-part=records."
  }
}
