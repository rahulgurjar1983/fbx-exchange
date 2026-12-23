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
  budget_usd         = "80"
  production_domain  = "exchange.example.test"
  verifier_host      = true
  verifier_ami       = "ami-0fedcba9876543210"
  alarms_armed       = true
  alert_subscription = { protocol = "https", endpoint = "https://agent.example.invalid/alerts" }
}

run "custody_cannot_open_with_the_alarms_unarmed" {
  command = plan
  variables {
    alarms_armed = false
  }
  expect_failures = [var.verifier_host]
}

run "custody_cannot_open_with_no_one_subscribed" {
  command = plan
  variables {
    alert_subscription = null
  }
  expect_failures = [var.verifier_host]
}

run "the_pilot_account_is_refused_as_production" {
  command = plan
  variables {
    production_account = "688090942172"
  }
  expect_failures = [var.production_account]
}

run "the_management_account_is_refused_as_production" {
  command = plan
  variables {
    production_account = "361248982964"
  }
  expect_failures = [var.production_account]
}

run "a_production_account_that_is_not_twelve_digits_is_refused" {
  command = plan
  variables {
    production_account = "11112222333"
  }
  expect_failures = [var.production_account]
}

run "pilot_credentials_fail_the_plan" {
  command = plan
  override_data {
    target = data.aws_caller_identity.current
    values = {
      account_id = "688090942172"
    }
  }
  expect_failures = [data.aws_caller_identity.current]
}

run "management_credentials_fail_the_plan" {
  command = plan
  override_data {
    target = data.aws_caller_identity.current
    values = {
      account_id = "361248982964"
    }
  }
  expect_failures = [data.aws_caller_identity.current]
}

run "every_role_trusts_only_production" {
  command = plan
  assert {
    condition = alltrue(flatten([
      for role in [aws_iam_role.writer, aws_iam_role.verifier, aws_iam_role.replication, aws_iam_role.operator, aws_iam_role.dlm] : [
        for s in jsondecode(role.assume_role_policy).Statement :
        s.Effect == "Allow" && (
          try(s.Principal.AWS, "") == "arn:aws:iam::111122223333:root" && try(s.Condition.Bool["aws:MultiFactorAuthPresent"], "") == "true" ||
          contains(["ec2.amazonaws.com", "dlm.amazonaws.com"], try(s.Principal.Service, "")) ||
          try(s.Principal.Service, "") == "s3.amazonaws.com" && try(s.Condition.StringEquals["aws:SourceAccount"], "") == "111122223333" && try(s.Condition.ArnLike["aws:SourceArn"], "") == "arn:aws:s3:::fbx-production-records-primary-111122223333-us-east-1-an"
        )
      ]
    ]))
    error_message = "a production role trusts a principal outside the production account: only EC2, DLM, S3 bound to the production account, and the production account's MFA sign-ins may assume one."
  }
}

run "no_policy_names_the_pilot" {
  command = plan
  assert {
    condition = alltrue([
      for p in [
        aws_iam_role_policy.writer.policy, aws_iam_role_policy.writer_database_backup.policy, aws_iam_role_policy.writer_ecr.policy,
        aws_iam_role_policy.verifier.policy, aws_iam_role_policy.verifier_ecr.policy, aws_iam_role_policy.replication.policy, aws_iam_role_policy.operator.policy, aws_iam_role_policy.dlm.policy,
        aws_iam_role.writer.assume_role_policy, aws_iam_role.verifier.assume_role_policy, aws_iam_role.replication.assume_role_policy,
        aws_iam_role.operator.assume_role_policy, aws_iam_role.dlm.assume_role_policy,
        aws_s3_bucket_policy.primary.policy, aws_s3_bucket_policy.backup.policy, aws_s3_bucket_policy.database_backup.policy,
        aws_sns_topic_policy.alerts.policy, aws_sns_topic_policy.backup_alerts.policy, aws_sns_topic_policy.database_backup_events.policy,
        aws_kms_key.disk_primary.policy, aws_kms_key.disk_backup.policy,
      ] :
      !strcontains(p, "fbx-pilot") && !strcontains(p, "688090942172") && !strcontains(p, "361248982964") &&
      length(regexall("arn:aws:[a-z0-9-]+:[a-z0-9-]*:([0-9]{12}):", p)) == length(regexall("arn:aws:[a-z0-9-]+:[a-z0-9-]*:111122223333:", p)) &&
      alltrue([for n in regexall("[0-9]{12}", p) : n == "111122223333"])
    ])
    error_message = "a production policy names a pilot resource, the pilot or management account, or any account but production."
  }
}

run "every_bucket_policy_denies_other_accounts" {
  command = plan
  assert {
    condition = alltrue([
      for p in [aws_s3_bucket_policy.primary.policy, aws_s3_bucket_policy.backup.policy, aws_s3_bucket_policy.database_backup.policy] :
      anytrue([
        for s in jsondecode(p).Statement :
        s.Effect == "Deny" && s.Principal == "*" && flatten([s.Action]) == ["s3:*"] &&
        try(s.Condition.StringNotEquals["aws:PrincipalAccount"], "") == "111122223333" &&
        try(s.Condition.Null["aws:PrincipalAccount"], "") == "false"
      ]) &&
      alltrue([for s in jsondecode(p).Statement : startswith(try(s.Principal.AWS, ""), "arn:aws:iam::111122223333:") if s.Effect == "Allow"])
    ])
    error_message = "a production bucket policy does not deny every caller of another account, or allows a principal outside production."
  }
}

run "the_hosts_origin_and_rollout_target_are_production_names" {
  command = plan
  assert {
    condition = (
      aws_instance.exchange.tags.Name == "fbx-production-exchange" &&
      aws_instance.verifier[0].tags.Name == "fbx-production-verifier" &&
      aws_security_group.exchange.name == "fbx-production-exchange" &&
      aws_key_pair.exchange.key_name == "fbx-production-exchange-operator" &&
      output.rollout_target == "fbx-production-exchange" &&
      output.origin == "https://exchange.example.test" &&
      output.phase == "production" &&
      aws_sns_topic.alerts.name == "fbx-production-alerts"
    )
    error_message = "a production host, its origin, its rollout target or its alerts topic does not carry its production name."
  }
}

run "the_pilot_origin_is_refused" {
  command = plan
  variables {
    production_domain = "pilot.fbatchex.com"
  }
  expect_failures = [var.production_domain]
}

run "a_name_under_the_pilot_origin_is_refused" {
  command = plan
  variables {
    production_domain = "www.pilot.fbatchex.com"
  }
  expect_failures = [var.production_domain]
}

run "the_certification_host_and_staging_origins_are_refused" {
  command = plan
  variables {
    production_domain = "stg-exchange.jamatxt.com"
  }
  expect_failures = [var.production_domain]
}

run "the_operator_trusts_production_mfa_sign_ins_alone" {
  command = plan
  assert {
    condition = (
      length(jsondecode(aws_iam_role.operator.assume_role_policy).Statement) == 1 &&
      one(jsondecode(aws_iam_role.operator.assume_role_policy).Statement).Principal.AWS == "arn:aws:iam::111122223333:root" &&
      one(jsondecode(aws_iam_role.operator.assume_role_policy).Statement).Condition.Bool["aws:MultiFactorAuthPresent"] == "true"
    )
    error_message = "the production operator role must trust only the production account's MFA sign-ins, not the management account."
  }
}

run "the_backup_region_must_differ" {
  command = plan
  variables {
    backup_region = "us-east-1"
  }
  expect_failures = [var.backup_region]
}

run "each_host_takes_its_metadata_hop_limit" {
  command = plan
  assert {
    condition = (
      aws_instance.exchange.metadata_options[0].http_tokens == "required" &&
      aws_instance.exchange.metadata_options[0].http_put_response_hop_limit == 2 &&
      aws_instance.verifier[0].metadata_options[0].http_tokens == "required" &&
      aws_instance.verifier[0].metadata_options[0].http_put_response_hop_limit == 1
    )
    error_message = "the production exchange host must require IMDSv2 with hop limit 2 (its bridged containers use the role, under the #496 guard) and the verifier host hop limit 1 (plan 1zze section 6a)."
  }
}
