mock_provider "aws" {
  mock_resource "aws_ecr_repository" {
    defaults = {
      arn            = "arn:aws:ecr:us-east-1:688090942172:repository/fbx-custody"
      repository_url = "688090942172.dkr.ecr.us-east-1.amazonaws.com/fbx-custody"
    }
  }
  override_resource {
    target = aws_cloudwatch_log_group.measure
    values = {
      arn = "arn:aws:logs:us-east-1:688090942172:log-group:fbx-pilot-cert-node-measure"
    }
  }
  override_resource {
    target = aws_cloudwatch_log_group.service
    values = {
      arn = "arn:aws:logs:us-east-1:688090942172:log-group:fbx-pilot-cert-custody-service"
    }
  }
  override_data {
    target = data.aws_caller_identity.current
    values = {
      account_id = "688090942172"
    }
  }
  override_data {
    target = data.aws_subnet.exchange
    values = {
      id                = "subnet-037f5520da25bd279"
      vpc_id            = "vpc-01f81693281918aa1"
      availability_zone = "us-east-1d"
    }
  }
  override_data {
    target = data.aws_security_group.exchange
    values = {
      id     = "sg-0907e29bfc5fb2cbf"
      name   = "fbx-pilot-exchange"
      vpc_id = "vpc-01f81693281918aa1"
    }
  }
  override_data {
    target = data.aws_sns_topic.alarms
    values = {
      arn = "arn:aws:sns:us-east-1:688090942172:fbx-pilot-node-alarms"
    }
  }
}

variables {
  ssh_public_key  = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIEexampleexampleexampleexampleexampleexample test"
  custody_service = false
}

run "cert_instance_is_t3a_small_standard_credits_no_ingress_in_the_exchange_subnet" {
  command = apply
  assert {
    condition     = aws_instance.cert_custody.instance_type == "t3a.small" && aws_instance.cert_custody.credit_specification[0].cpu_credits == "standard"
    error_message = "the certification custody instance is not a t3a.small on standard credits."
  }
  assert {
    condition     = aws_instance.cert_custody.subnet_id == "subnet-037f5520da25bd279" && aws_security_group.cert_custody.vpc_id == "vpc-01f81693281918aa1"
    error_message = "the certification custody instance is not in the exchange host's subnet and VPC."
  }
  assert {
    condition     = length(aws_security_group.cert_custody.ingress) == 0 && aws_instance.cert_custody.vpc_security_group_ids == toset([aws_security_group.cert_custody.id])
    error_message = "the certification custody instance has an inbound rule or a security group other than its own."
  }
  assert {
    condition = length(aws_security_group.cert_custody.egress) == 1 && alltrue([
      for rule in aws_security_group.cert_custody.egress :
      rule.protocol == "-1" && rule.from_port == 0 && rule.to_port == 0 && rule.cidr_blocks == tolist(["0.0.0.0/0"])
    ])
    error_message = "the certification custody group's outbound rules are not the one open IPv4 rule."
  }
  assert {
    condition     = aws_instance.cert_custody.associate_public_ip_address == true && aws_instance.cert_custody.metadata_options[0].http_tokens == "required" && aws_instance.cert_custody.metadata_options[0].http_put_response_hop_limit == 1
    error_message = "the certification custody instance lacks its outbound public address, accepts IMDSv1, or forwards metadata beyond the host."
  }
  assert {
    condition     = aws_instance.cert_custody.root_block_device[0].volume_type == "gp3" && aws_instance.cert_custody.root_block_device[0].volume_size == 20 && aws_instance.cert_custody.root_block_device[0].encrypted
    error_message = "the certification custody instance's root volume is not 20 GB of encrypted gp3."
  }
  assert {
    condition     = aws_instance.cert_custody.tags.Name == "fbx-pilot-cert-custody" && aws_instance.cert_custody.ami == "ami-08b275ac6cc5dbefb"
    error_message = "the certification custody instance is not named fbx-pilot-cert-custody on the Ubuntu 24.04 AMI."
  }
  assert {
    condition     = aws_instance.cert_custody.iam_instance_profile == aws_iam_instance_profile.cert_custody.name && aws_iam_instance_profile.cert_custody.role == aws_iam_role.cert_custody.name
    error_message = "the certification custody instance does not run as its own role."
  }
}

run "cert_data_volume_is_its_own_encrypted_gp3_in_the_same_zone" {
  command = apply
  assert {
    condition     = aws_ebs_volume.data.size == 60 && aws_ebs_volume.data.type == "gp3" && aws_ebs_volume.data.encrypted
    error_message = "the certification data volume is not 60 GiB of encrypted gp3."
  }
  assert {
    condition     = aws_ebs_volume.data.availability_zone == "us-east-1d" && aws_ebs_volume.data.tags.Name == "fbx-pilot-cert-data"
    error_message = "the certification data volume is not fbx-pilot-cert-data in the exchange host's zone."
  }
  assert {
    condition     = aws_volume_attachment.data.device_name == "/dev/sdf" && aws_volume_attachment.data.volume_id == aws_ebs_volume.data.id && aws_volume_attachment.data.instance_id == aws_instance.cert_custody.id
    error_message = "the certification data volume is not attached to the certification custody instance as /dev/sdf."
  }
  assert {
    condition     = output.data_volume_id == aws_ebs_volume.data.id && output.cert_custody_instance_id == aws_instance.cert_custody.id
    error_message = "the module's outputs do not name its own data volume and instance, which the play resolves the disk and the session by."
  }
}

run "exchange_accepts_9443_only_from_the_cert_custody_group" {
  command = apply
  assert {
    condition     = aws_vpc_security_group_ingress_rule.exchange_custody.security_group_id == "sg-0907e29bfc5fb2cbf"
    error_message = "the custody listener rule is not on the exchange host's group."
  }
  assert {
    condition = (
      aws_vpc_security_group_ingress_rule.exchange_custody.ip_protocol == "tcp" &&
      aws_vpc_security_group_ingress_rule.exchange_custody.from_port == 9443 &&
      aws_vpc_security_group_ingress_rule.exchange_custody.to_port == 9443
    )
    error_message = "the custody listener rule is not tcp 9443 alone."
  }
  assert {
    condition = (
      aws_vpc_security_group_ingress_rule.exchange_custody.referenced_security_group_id == aws_security_group.cert_custody.id &&
      aws_vpc_security_group_ingress_rule.exchange_custody.cidr_ipv4 == null &&
      aws_vpc_security_group_ingress_rule.exchange_custody.cidr_ipv6 == null &&
      aws_vpc_security_group_ingress_rule.exchange_custody.prefix_list_id == null
    )
    error_message = "the custody listener rule admits something other than the certification custody group."
  }
}

run "cert_role_pulls_only_fbx_custody_and_reads_only_its_passphrase" {
  command = apply
  assert {
    condition = toset(flatten([
      for statement in jsondecode(aws_iam_role_policy.cert_custody.policy).Statement : statement.Action if statement.Effect == "Allow"
      ])) == toset([
      "ecr:GetAuthorizationToken", "ecr:BatchGetImage", "ecr:GetDownloadUrlForLayer", "ecr:BatchCheckLayerAvailability",
      "ssm:GetParameter", "logs:CreateLogStream", "logs:PutLogEvents", "logs:DescribeLogStreams", "cloudwatch:PutMetricData",
    ])
    error_message = "the certification custody role's own policy allows more than pulling, its passphrase, its logs and its metrics."
  }
  assert {
    condition = alltrue([
      for statement in jsondecode(aws_iam_role_policy.cert_custody.policy).Statement : contains(["Allow", "Deny"], statement.Effect) && (
        statement.Effect == "Allow" && contains(flatten([statement.Action]), "ecr:BatchGetImage") ? flatten([try(statement.Resource, [])]) == ["arn:aws:ecr:us-east-1:688090942172:repository/fbx-custody"] : true
      )
    ])
    error_message = "the certification custody role may pull from a repository other than fbx-custody."
  }
  assert {
    condition = alltrue([
      for statement in jsondecode(aws_iam_role_policy.cert_custody.policy).Statement :
      statement.Effect != "Allow" || !contains(flatten([statement.Action]), "ssm:GetParameter") || flatten([try(statement.Resource, [])]) == ["arn:aws:ssm:us-east-1:688090942172:parameter/fbx-pilot/cert/testnet4-wallet-passphrase"]
    ])
    error_message = "the certification custody role may read a parameter other than its wallet passphrase."
  }
  assert {
    condition = alltrue([
      for statement in jsondecode(aws_iam_role_policy.cert_custody.policy).Statement :
      statement.Effect != "Allow" || flatten([try(statement.Resource, [])]) != ["*"] || contains(["ecr:GetAuthorizationToken", "cloudwatch:PutMetricData"], statement.Action)
    ])
    error_message = "the certification custody role holds a wildcard resource other than the ECR token and the namespaced metrics."
  }
  assert {
    condition = [
      for statement in jsondecode(aws_iam_role_policy.cert_custody.policy).Statement : {
        actions      = toset(flatten([try(statement.Action, [])]))
        resource     = try(flatten([statement.Resource]), null)
        not_resource = try(flatten([statement.NotResource]), null)
        not_action   = try(statement.NotAction, null)
        condition    = try(statement.Condition, null)
      } if statement.Effect == "Deny"
      ] == [
      {
        actions      = toset(["ssm:GetParameter", "ssm:GetParameters", "ssm:GetParametersByPath", "ssm:GetParameterHistory"])
        resource     = null
        not_resource = ["arn:aws:ssm:us-east-1:688090942172:parameter/fbx-pilot/cert/testnet4-wallet-passphrase"]
        not_action   = null
        condition    = null
      },
      {
        actions      = toset(["ssm:DescribeParameters"])
        resource     = ["*"]
        not_resource = null
        not_action   = null
        condition    = null
      },
    ]
    error_message = "the certification custody role lacks plan 1zb build 4's deny: every parameter read but its passphrase's, and DescribeParameters, with no NotAction or Condition, against AmazonSSMManagedInstanceCore's ssm:GetParameter on *."
  }
  assert {
    condition = alltrue([
      for statement in jsondecode(aws_iam_role_policy.cert_custody.policy).Statement :
      statement.Action != "cloudwatch:PutMetricData" || try(statement.Condition.StringEquals["cloudwatch:namespace"], "") == "fbx-pilot/cert"
    ])
    error_message = "the certification custody role may publish metrics outside fbx-pilot/cert."
  }
  assert {
    condition = alltrue([
      for statement in jsondecode(aws_iam_role_policy.cert_custody.policy).Statement :
      !startswith(join(",", flatten([statement.Action])), "logs:") || toset(flatten([try(statement.Resource, [])])) == toset([
        "arn:aws:logs:us-east-1:688090942172:log-group:fbx-pilot-cert-node-measure:*",
        "arn:aws:logs:us-east-1:688090942172:log-group:fbx-pilot-cert-custody-service:*",
      ])
    ])
    error_message = "the certification custody role may write logs outside its two log groups."
  }
  assert {
    condition     = aws_iam_role_policy_attachment.session_manager.policy_arn == "arn:aws:iam::aws:policy/AmazonSSMManagedInstanceCore" && aws_iam_role_policy_attachment.session_manager.role == aws_iam_role.cert_custody.name
    error_message = "the certification custody role does not carry Session Manager's managed policy."
  }
  assert {
    condition     = jsondecode(aws_iam_role.cert_custody.assume_role_policy).Statement[0].Principal == { Service = "ec2.amazonaws.com" } && length(jsondecode(aws_iam_role.cert_custody.assume_role_policy).Statement) == 1
    error_message = "something other than EC2 may assume the certification custody role."
  }
  assert {
    condition     = aws_iam_role.cert_custody.name == "fbx-pilot-cert-custody" && aws_iam_instance_profile.cert_custody.name == "fbx-pilot-cert-custody"
    error_message = "the certification custody role or profile is not named fbx-pilot-cert-custody."
  }
  assert {
    condition     = aws_ecr_repository.custody.name == "fbx-custody" && aws_ecr_repository.custody.image_tag_mutability == "IMMUTABLE" && !aws_ecr_repository.custody.force_delete
    error_message = "the custody repository is not fbx-custody with immutable tags."
  }
}

run "page_alarm_ignores_missing_data_and_the_others_breach" {
  command = apply
  variables {
    wallet_birth_height = 120000
    custody_service     = true
  }
  assert {
    condition     = aws_cloudwatch_metric_alarm.page.treat_missing_data == "notBreaching"
    error_message = "the page alarm fires when the service is quiet."
  }
  assert {
    condition = alltrue([
      for alarm in [aws_cloudwatch_metric_alarm.disk, aws_cloudwatch_metric_alarm.measure_missing, aws_cloudwatch_metric_alarm.prune[0], aws_cloudwatch_metric_alarm.health[0], aws_cloudwatch_metric_alarm.cert_expiry[0], aws_cloudwatch_metric_alarm.unlock[0]] :
      alarm.treat_missing_data == "breaching"
    ])
    error_message = "an alarm other than the page alarm stays quiet when its data is missing."
  }
  assert {
    condition = alltrue([
      for alarm in [aws_cloudwatch_metric_alarm.disk, aws_cloudwatch_metric_alarm.measure_missing, aws_cloudwatch_metric_alarm.prune[0], aws_cloudwatch_metric_alarm.health[0], aws_cloudwatch_metric_alarm.page, aws_cloudwatch_metric_alarm.cert_expiry[0], aws_cloudwatch_metric_alarm.unlock[0]] :
      alarm.alarm_actions == toset(["arn:aws:sns:us-east-1:688090942172:fbx-pilot-node-alarms"]) && alarm.ok_actions == toset(["arn:aws:sns:us-east-1:688090942172:fbx-pilot-node-alarms"]) && alarm.namespace == "fbx-pilot/cert"
    ])
    error_message = "an alarm does not page through fbx-pilot-node-alarms, or reads outside fbx-pilot/cert."
  }
  assert {
    condition = (
      aws_cloudwatch_metric_alarm.page.statistic == "Sum" && aws_cloudwatch_metric_alarm.page.threshold == 1 && aws_cloudwatch_metric_alarm.page.comparison_operator == "GreaterThanOrEqualToThreshold" && aws_cloudwatch_metric_alarm.page.period == 300 &&
      aws_cloudwatch_log_metric_filter.page.pattern == "\"page rail=\"" && aws_cloudwatch_log_metric_filter.page.log_group_name == "fbx-pilot-cert-custody-service"
    )
    error_message = "the page alarm does not fire on any page rail= line in five minutes of the service log."
  }
  assert {
    condition     = aws_cloudwatch_metric_alarm.disk.threshold == 70 && aws_cloudwatch_metric_alarm.disk.comparison_operator == "GreaterThanOrEqualToThreshold" && aws_cloudwatch_metric_alarm.disk.dimensions.path == "/srv/bitcoin-testnet4" && aws_cloudwatch_metric_alarm.disk.dimensions.InstanceId == aws_instance.cert_custody.id
    error_message = "the disk alarm does not fire at 70% of the certification data volume."
  }
  assert {
    condition     = aws_cloudwatch_metric_alarm.measure_missing.period * aws_cloudwatch_metric_alarm.measure_missing.evaluation_periods == 7200 && aws_cloudwatch_metric_alarm.measure_missing.statistic == "SampleCount" && aws_cloudwatch_log_metric_filter.blocks.log_group_name == "fbx-pilot-cert-node-measure"
    error_message = "the measure-missing alarm does not fire after two hours with no node measurement line."
  }
  assert {
    condition     = aws_cloudwatch_metric_alarm.prune[0].threshold == 115680 && aws_cloudwatch_metric_alarm.prune[0].comparison_operator == "GreaterThanOrEqualToThreshold"
    error_message = "the prune alarm does not fire at the birth height minus 4,320."
  }
  assert {
    condition     = aws_cloudwatch_metric_alarm.health[0].period * aws_cloudwatch_metric_alarm.health[0].evaluation_periods == 300 && aws_cloudwatch_metric_alarm.health[0].comparison_operator == "LessThanThreshold" && aws_cloudwatch_log_metric_filter.healthy.pattern == "{ $.healthy = 1 }"
    error_message = "the health alarm does not fire after five minutes with no healthy 1 line."
  }
  assert {
    condition     = aws_cloudwatch_metric_alarm.cert_expiry[0].threshold == 30 && aws_cloudwatch_metric_alarm.cert_expiry[0].comparison_operator == "LessThanThreshold" && aws_cloudwatch_metric_alarm.cert_expiry[0].statistic == "Minimum"
    error_message = "the certificate expiry alarm does not fire under 30 days."
  }
  assert {
    condition     = aws_cloudwatch_metric_alarm.unlock[0].period * aws_cloudwatch_metric_alarm.unlock[0].evaluation_periods == 1800 && aws_cloudwatch_metric_alarm.unlock[0].statistic == "Minimum" && aws_cloudwatch_metric_alarm.unlock[0].threshold == 1 && aws_cloudwatch_metric_alarm.unlock[0].comparison_operator == "LessThanThreshold"
    error_message = "the unlock alarm does not fire on an unlock 0 or after 30 minutes with no unlock line."
  }
}

run "custody_alarms_wait_for_the_custody_service" {
  command = plan
  assert {
    condition     = length(aws_cloudwatch_metric_alarm.health) == 0 && length(aws_cloudwatch_metric_alarm.cert_expiry) == 0 && length(aws_cloudwatch_metric_alarm.unlock) == 0
    error_message = "a custody service alarm exists before the custody service runs, so it has no data and stays in ALARM."
  }
  assert {
    condition     = aws_cloudwatch_metric_alarm.page.treat_missing_data == "notBreaching" && aws_cloudwatch_log_group.service.name == "fbx-pilot-cert-custody-service"
    error_message = "the page alarm or the service log group went with the custody alarms."
  }
}

run "prune_alarm_waits_for_the_wallet_birth_height" {
  command = plan
  assert {
    condition     = length(aws_cloudwatch_metric_alarm.prune) == 0
    error_message = "the prune alarm exists before the wallet's birth height is known."
  }
}
