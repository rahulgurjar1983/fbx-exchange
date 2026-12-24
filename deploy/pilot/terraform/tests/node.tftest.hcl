mock_provider "aws" {
  mock_resource "aws_sns_topic" {
    defaults = {
      arn = "arn:aws:sns:us-east-1:688090942172:fbx-pilot-node-alarms"
    }
  }
  mock_resource "aws_cloudwatch_log_group" {
    defaults = {
      arn = "arn:aws:logs:us-east-1:688090942172:log-group:fbx-pilot-node-measure"
    }
  }
  override_data {
    target = data.aws_caller_identity.current
    values = {
      account_id = "688090942172"
    }
  }
}

variables {
  ssh_public_key = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIEexampleexampleexampleexampleexampleexample test"
  alert_email    = "alerts@example.invalid"
  budget_usd     = "150"
}

run "the_private_subnet_has_no_route_from_the_internet" {
  command = apply
  plan_options {
    target = [
      aws_route_table_association.public,
      aws_route_table_association.private,
      aws_instance.custody,
      aws_default_security_group.pilot,
      aws_iam_role_policy_attachment.session_manager,
      aws_iam_role_policy.node_metrics,
      aws_iam_role_policy.no_parameter_reads,
      aws_sns_topic_subscription.alarms_email,
      aws_cloudwatch_metric_alarm.node_disk,
      aws_cloudwatch_metric_alarm.measure_missing,
      aws_cloudwatch_metric_alarm.prune,
      aws_budgets_budget.account,
    ]
  }
  assert {
    condition     = aws_route_table_association.private.subnet_id == aws_subnet.private.id && aws_route_table_association.private.route_table_id == aws_route_table.private.id
    error_message = "the private subnet does not use the private route table."
  }
  assert {
    condition = length(aws_route_table.private.route) == 1 && alltrue([
      for route in aws_route_table.private.route :
      route.cidr_block == "0.0.0.0/0" && route.nat_gateway_id == aws_nat_gateway.pilot.id && (route.gateway_id == null || route.gateway_id == "")
    ])
    error_message = "the private route table has a route other than its one default route through the NAT gateway."
  }
  assert {
    condition     = !aws_subnet.private.map_public_ip_on_launch && !aws_subnet.public.map_public_ip_on_launch
    error_message = "a subnet gives instances a public address."
  }
  assert {
    condition     = aws_nat_gateway.pilot.subnet_id == aws_subnet.public.id && aws_nat_gateway.pilot.allocation_id == aws_eip.nat.id
    error_message = "the NAT gateway is not in the public subnet with its own address."
  }
}

run "the_custody_instance_has_no_public_address" {
  command = apply
  plan_options {
    target = [
      aws_route_table_association.public,
      aws_route_table_association.private,
      aws_instance.custody,
      aws_default_security_group.pilot,
      aws_iam_role_policy_attachment.session_manager,
      aws_iam_role_policy.node_metrics,
      aws_iam_role_policy.no_parameter_reads,
      aws_sns_topic_subscription.alarms_email,
      aws_cloudwatch_metric_alarm.node_disk,
      aws_cloudwatch_metric_alarm.measure_missing,
      aws_cloudwatch_metric_alarm.prune,
      aws_budgets_budget.account,
    ]
  }
  assert {
    condition     = aws_instance.custody.subnet_id == aws_subnet.private.id
    error_message = "the custody instance is not in the private subnet."
  }
  assert {
    condition     = aws_instance.custody.associate_public_ip_address == false
    error_message = "the custody instance asks for a public address."
  }
}

run "the_custody_instance_accepts_no_inbound_connection" {
  command = apply
  plan_options {
    target = [
      aws_route_table_association.public,
      aws_route_table_association.private,
      aws_instance.custody,
      aws_default_security_group.pilot,
      aws_iam_role_policy_attachment.session_manager,
      aws_iam_role_policy.node_metrics,
      aws_iam_role_policy.no_parameter_reads,
      aws_sns_topic_subscription.alarms_email,
      aws_cloudwatch_metric_alarm.node_disk,
      aws_cloudwatch_metric_alarm.measure_missing,
      aws_cloudwatch_metric_alarm.prune,
      aws_budgets_budget.account,
    ]
  }
  assert {
    condition     = length(aws_security_group.custody.ingress) == 0
    error_message = "the custody security group has an inbound rule."
  }
  assert {
    condition     = aws_instance.custody.vpc_security_group_ids == toset([aws_security_group.custody.id])
    error_message = "the custody instance has a security group other than its own."
  }
  assert {
    condition     = length(aws_default_security_group.pilot.ingress) == 0 && length(aws_default_security_group.pilot.egress) == 0
    error_message = "the VPC's default security group keeps a rule."
  }
}

run "the_custody_instance_reaches_out_only_through_session_manager_and_egress" {
  command = apply
  plan_options {
    target = [
      aws_route_table_association.public,
      aws_route_table_association.private,
      aws_instance.custody,
      aws_default_security_group.pilot,
      aws_iam_role_policy_attachment.session_manager,
      aws_iam_role_policy.node_metrics,
      aws_iam_role_policy.no_parameter_reads,
      aws_sns_topic_subscription.alarms_email,
      aws_cloudwatch_metric_alarm.node_disk,
      aws_cloudwatch_metric_alarm.measure_missing,
      aws_cloudwatch_metric_alarm.prune,
      aws_budgets_budget.account,
    ]
  }
  assert {
    condition = length(aws_security_group.custody.egress) == 1 && alltrue([
      for rule in aws_security_group.custody.egress :
      rule.protocol == "-1" && rule.from_port == 0 && rule.to_port == 0 && rule.cidr_blocks == tolist(["0.0.0.0/0"])
    ])
    error_message = "the custody security group's outbound rules are not the one open IPv4 rule."
  }
  assert {
    condition     = aws_iam_role_policy_attachment.session_manager.policy_arn == "arn:aws:iam::aws:policy/AmazonSSMManagedInstanceCore" && aws_iam_role_policy_attachment.session_manager.role == aws_iam_role.custody.name
    error_message = "the custody role does not carry Session Manager's managed policy."
  }
  assert {
    condition     = aws_instance.custody.iam_instance_profile == aws_iam_instance_profile.custody.name && aws_iam_instance_profile.custody.role == aws_iam_role.custody.name
    error_message = "the custody instance does not run as the custody role."
  }
  assert {
    condition = toset(flatten([
      for statement in jsondecode(aws_iam_role_policy.node_metrics.policy).Statement : statement.Action
    ])) == toset(["cloudwatch:PutMetricData", "logs:CreateLogStream", "logs:PutLogEvents", "logs:DescribeLogStreams"])
    error_message = "the custody role's own policy allows more than the node's metrics and measurement log."
  }
  assert {
    condition = alltrue([
      for statement in jsondecode(aws_iam_role_policy.node_metrics.policy).Statement :
      statement.Action != "cloudwatch:PutMetricData" || try(statement.Condition.StringEquals["cloudwatch:namespace"], "") == "fbx-pilot/node"
    ])
    error_message = "the custody role may publish metrics outside the node's namespace."
  }
  assert {
    condition = alltrue([
      for statement in jsondecode(aws_iam_role_policy.node_metrics.policy).Statement :
      statement.Action == "cloudwatch:PutMetricData" || try(statement.Resource, null) == ["${aws_cloudwatch_log_group.measure.arn}:*"]
    ])
    error_message = "the custody role may write logs outside the measurement log group."
  }
  assert {
    condition     = jsondecode(aws_iam_role.custody.assume_role_policy).Statement[0].Principal == { Service = "ec2.amazonaws.com" } && length(jsondecode(aws_iam_role.custody.assume_role_policy).Statement) == 1
    error_message = "something other than EC2 may assume the custody role."
  }
  assert {
    condition = aws_iam_role_policy.no_parameter_reads.role == aws_iam_role.custody.id && [
      for statement in jsondecode(aws_iam_role_policy.no_parameter_reads.policy).Statement : {
        effect       = statement.Effect
        actions      = toset(flatten([try(statement.Action, [])]))
        resource     = try(flatten([statement.Resource]), null)
        not_action   = try(statement.NotAction, null)
        not_resource = try(statement.NotResource, null)
        condition    = try(statement.Condition, null)
      }
      ] == [
      {
        effect       = "Deny"
        actions      = toset(["ssm:GetParameter", "ssm:GetParameters", "ssm:GetParametersByPath", "ssm:GetParameterHistory"])
        resource     = ["*"]
        not_action   = null
        not_resource = null
        condition    = null
      },
      {
        effect       = "Deny"
        actions      = toset(["ssm:DescribeParameters"])
        resource     = ["*"]
        not_action   = null
        not_resource = null
        condition    = null
      },
    ]
    error_message = "the custody role lacks plan 1p section 5's deny: every parameter read and DescribeParameters on every parameter, with no NotAction, NotResource or Condition."
  }
}

run "the_custody_instance_requires_imdsv2" {
  command = apply
  plan_options {
    target = [
      aws_route_table_association.public,
      aws_route_table_association.private,
      aws_instance.custody,
      aws_default_security_group.pilot,
      aws_iam_role_policy_attachment.session_manager,
      aws_iam_role_policy.node_metrics,
      aws_iam_role_policy.no_parameter_reads,
      aws_sns_topic_subscription.alarms_email,
      aws_cloudwatch_metric_alarm.node_disk,
      aws_cloudwatch_metric_alarm.measure_missing,
      aws_cloudwatch_metric_alarm.prune,
      aws_budgets_budget.account,
    ]
  }
  assert {
    condition     = aws_instance.custody.metadata_options[0].http_tokens == "required" && aws_instance.custody.metadata_options[0].http_put_response_hop_limit == 1
    error_message = "the custody instance accepts IMDSv1 or forwards metadata beyond the host."
  }
}

run "the_node_volume_is_300_gib_of_encrypted_gp3_in_the_custody_zone" {
  command = plan
  assert {
    condition     = aws_ebs_volume.node.size == 300 && aws_ebs_volume.node.type == "gp3" && aws_ebs_volume.node.encrypted
    error_message = "the node volume is not 300 GiB of encrypted gp3."
  }
  assert {
    condition     = aws_ebs_volume.node.availability_zone == aws_subnet.private.availability_zone
    error_message = "the node volume is in another zone than the custody instance's subnet."
  }
  assert {
    condition     = aws_volume_attachment.node.device_name == "/dev/sdf"
    error_message = "the node volume is not attached as /dev/sdf."
  }
}

run "the_root_volume_is_20_gb_of_encrypted_gp3" {
  command = apply
  plan_options {
    target = [
      aws_route_table_association.public,
      aws_route_table_association.private,
      aws_instance.custody,
      aws_default_security_group.pilot,
      aws_iam_role_policy_attachment.session_manager,
      aws_iam_role_policy.node_metrics,
      aws_iam_role_policy.no_parameter_reads,
      aws_sns_topic_subscription.alarms_email,
      aws_cloudwatch_metric_alarm.node_disk,
      aws_cloudwatch_metric_alarm.measure_missing,
      aws_cloudwatch_metric_alarm.prune,
      aws_budgets_budget.account,
    ]
  }
  assert {
    condition     = aws_instance.custody.root_block_device[0].volume_type == "gp3" && aws_instance.custody.root_block_device[0].volume_size == 20 && aws_instance.custody.root_block_device[0].encrypted
    error_message = "the custody instance's root volume is not 20 GB of encrypted gp3."
  }
}

run "the_disk_alarm_pages_at_70_percent_and_on_silence" {
  command = apply
  plan_options {
    target = [
      aws_route_table_association.public,
      aws_route_table_association.private,
      aws_instance.custody,
      aws_default_security_group.pilot,
      aws_iam_role_policy_attachment.session_manager,
      aws_iam_role_policy.node_metrics,
      aws_iam_role_policy.no_parameter_reads,
      aws_sns_topic_subscription.alarms_email,
      aws_cloudwatch_metric_alarm.node_disk,
      aws_cloudwatch_metric_alarm.measure_missing,
      aws_cloudwatch_metric_alarm.prune,
      aws_budgets_budget.account,
    ]
  }
  assert {
    condition = (
      aws_cloudwatch_metric_alarm.node_disk.namespace == "fbx-pilot/node" &&
      aws_cloudwatch_metric_alarm.node_disk.metric_name == "disk_used_percent" &&
      aws_cloudwatch_metric_alarm.node_disk.threshold == 70 &&
      aws_cloudwatch_metric_alarm.node_disk.comparison_operator == "GreaterThanOrEqualToThreshold" &&
      aws_cloudwatch_metric_alarm.node_disk.treat_missing_data == "breaching"
    )
    error_message = "the disk alarm does not page at 70% used or when the metric stops."
  }
  assert {
    condition     = aws_cloudwatch_metric_alarm.node_disk.dimensions == tomap({ InstanceId = aws_instance.custody.id, path = "/srv/bitcoin", fstype = "ext4" })
    error_message = "the disk alarm does not watch the node volume's mount on the custody instance."
  }
  assert {
    condition     = aws_cloudwatch_metric_alarm.node_disk.alarm_actions == toset([aws_sns_topic.alarms.arn]) && aws_sns_topic_subscription.alarms_email.topic_arn == aws_sns_topic.alarms.arn && aws_sns_topic_subscription.alarms_email.endpoint == "alerts@example.invalid"
    error_message = "the disk alarm does not reach the owner's address."
  }
}

run "a_silent_measurement_pages" {
  command = apply
  plan_options {
    target = [
      aws_route_table_association.public,
      aws_route_table_association.private,
      aws_instance.custody,
      aws_default_security_group.pilot,
      aws_iam_role_policy_attachment.session_manager,
      aws_iam_role_policy.node_metrics,
      aws_iam_role_policy.no_parameter_reads,
      aws_sns_topic_subscription.alarms_email,
      aws_cloudwatch_metric_alarm.node_disk,
      aws_cloudwatch_metric_alarm.measure_missing,
      aws_cloudwatch_metric_alarm.prune,
      aws_budgets_budget.account,
    ]
  }
  assert {
    condition = (
      aws_cloudwatch_metric_alarm.measure_missing.metric_name == aws_cloudwatch_log_metric_filter.blocks.metric_transformation[0].name &&
      aws_cloudwatch_log_metric_filter.blocks.log_group_name == aws_cloudwatch_log_group.measure.name &&
      aws_cloudwatch_metric_alarm.measure_missing.treat_missing_data == "breaching" &&
      aws_cloudwatch_metric_alarm.measure_missing.period * aws_cloudwatch_metric_alarm.measure_missing.evaluation_periods == 7200 &&
      aws_cloudwatch_metric_alarm.measure_missing.alarm_actions == toset([aws_sns_topic.alarms.arn])
    )
    error_message = "two hours without a measurement line do not page."
  }
}

run "no_prune_alarm_before_the_wallet_exists" {
  command = apply
  plan_options {
    target = [
      aws_route_table_association.public,
      aws_route_table_association.private,
      aws_instance.custody,
      aws_default_security_group.pilot,
      aws_iam_role_policy_attachment.session_manager,
      aws_iam_role_policy.node_metrics,
      aws_iam_role_policy.no_parameter_reads,
      aws_sns_topic_subscription.alarms_email,
      aws_cloudwatch_metric_alarm.node_disk,
      aws_cloudwatch_metric_alarm.measure_missing,
      aws_cloudwatch_metric_alarm.prune,
      aws_budgets_budget.account,
    ]
  }
  assert {
    condition     = length(aws_cloudwatch_metric_alarm.prune) == 0
    error_message = "a prune alarm exists before the ceremony set the wallet's birth height."
  }
}

run "the_prune_alarm_pages_a_month_before_the_wallet_birth_height" {
  command = apply
  plan_options {
    target = [
      aws_route_table_association.public,
      aws_route_table_association.private,
      aws_instance.custody,
      aws_default_security_group.pilot,
      aws_iam_role_policy_attachment.session_manager,
      aws_iam_role_policy.node_metrics,
      aws_iam_role_policy.no_parameter_reads,
      aws_sns_topic_subscription.alarms_email,
      aws_cloudwatch_metric_alarm.node_disk,
      aws_cloudwatch_metric_alarm.measure_missing,
      aws_cloudwatch_metric_alarm.prune,
      aws_budgets_budget.account,
    ]
  }
  variables {
    wallet_birth_height = 930000
  }
  assert {
    condition = (
      length(aws_cloudwatch_metric_alarm.prune) == 1 &&
      aws_cloudwatch_metric_alarm.prune[0].threshold == 930000 - 4320 &&
      aws_cloudwatch_metric_alarm.prune[0].comparison_operator == "GreaterThanOrEqualToThreshold" &&
      aws_cloudwatch_metric_alarm.prune[0].metric_name == aws_cloudwatch_log_metric_filter.prune_height.metric_transformation[0].name &&
      aws_cloudwatch_log_metric_filter.prune_height.metric_transformation[0].value == "$.pruneheight" &&
      aws_cloudwatch_metric_alarm.prune[0].treat_missing_data == "breaching" &&
      aws_cloudwatch_metric_alarm.prune[0].alarm_actions == toset([aws_sns_topic.alarms.arn])
    )
    error_message = "the prune alarm does not page when pruneheight reaches 4320 blocks before the wallet's birth."
  }
}

run "the_budget_mails_the_owner" {
  command = apply
  plan_options {
    target = [
      aws_route_table_association.public,
      aws_route_table_association.private,
      aws_instance.custody,
      aws_default_security_group.pilot,
      aws_iam_role_policy_attachment.session_manager,
      aws_iam_role_policy.node_metrics,
      aws_iam_role_policy.no_parameter_reads,
      aws_sns_topic_subscription.alarms_email,
      aws_cloudwatch_metric_alarm.node_disk,
      aws_cloudwatch_metric_alarm.measure_missing,
      aws_cloudwatch_metric_alarm.prune,
      aws_budgets_budget.account,
    ]
  }
  assert {
    condition = (
      aws_budgets_budget.account.limit_amount == "150" &&
      length(aws_budgets_budget.account.notification) == 2 &&
      alltrue([for n in aws_budgets_budget.account.notification : n.subscriber_email_addresses == toset(["alerts@example.invalid"])])
    )
    error_message = "the account budget does not mail the owner at its amount."
  }
}

run "the_custody_instance_is_a_t3a_medium_on_standard_credits" {
  command = apply
  plan_options {
    target = [
      aws_route_table_association.public,
      aws_route_table_association.private,
      aws_instance.custody,
      aws_default_security_group.pilot,
      aws_iam_role_policy_attachment.session_manager,
      aws_iam_role_policy.node_metrics,
      aws_iam_role_policy.no_parameter_reads,
      aws_sns_topic_subscription.alarms_email,
      aws_cloudwatch_metric_alarm.node_disk,
      aws_cloudwatch_metric_alarm.node_cpu_credits,
      aws_cloudwatch_metric_alarm.measure_missing,
      aws_cloudwatch_metric_alarm.prune,
      aws_budgets_budget.account,
    ]
  }
  assert {
    condition     = aws_instance.custody.instance_type == "t3a.medium"
    error_message = "the custody instance is not a t3a.medium (plan 1zm section 2.1)."
  }
  assert {
    condition     = length(aws_instance.custody.credit_specification) == 1 && try(aws_instance.custody.credit_specification[0].cpu_credits, "") == "standard"
    error_message = "the custody instance does not set standard CPU credits, so the account's unlimited default could bill surplus credits."
  }
}

run "a_spent_cpu_credit_balance_pages" {
  command = apply
  plan_options {
    target = [
      aws_route_table_association.public,
      aws_route_table_association.private,
      aws_instance.custody,
      aws_default_security_group.pilot,
      aws_iam_role_policy_attachment.session_manager,
      aws_iam_role_policy.node_metrics,
      aws_iam_role_policy.no_parameter_reads,
      aws_sns_topic_subscription.alarms_email,
      aws_cloudwatch_metric_alarm.node_disk,
      aws_cloudwatch_metric_alarm.node_cpu_credits,
      aws_cloudwatch_metric_alarm.measure_missing,
      aws_cloudwatch_metric_alarm.prune,
      aws_budgets_budget.account,
    ]
  }
  assert {
    condition = (
      aws_cloudwatch_metric_alarm.node_cpu_credits.namespace == "AWS/EC2" &&
      aws_cloudwatch_metric_alarm.node_cpu_credits.metric_name == "CPUCreditBalance" &&
      aws_cloudwatch_metric_alarm.node_cpu_credits.dimensions == tomap({ InstanceId = aws_instance.custody.id }) &&
      aws_cloudwatch_metric_alarm.node_cpu_credits.statistic == "Minimum" &&
      aws_cloudwatch_metric_alarm.node_cpu_credits.period == 300 &&
      aws_cloudwatch_metric_alarm.node_cpu_credits.evaluation_periods == 3 &&
      aws_cloudwatch_metric_alarm.node_cpu_credits.threshold == 144 &&
      aws_cloudwatch_metric_alarm.node_cpu_credits.comparison_operator == "LessThanThreshold" &&
      aws_cloudwatch_metric_alarm.node_cpu_credits.treat_missing_data == "breaching" &&
      aws_cloudwatch_metric_alarm.node_cpu_credits.alarm_actions == toset([aws_sns_topic.alarms.arn])
    )
    error_message = "a CPU credit balance under 144 on the custody instance for 15 minutes does not page."
  }
}

run "another_account_is_refused" {
  command = plan
  override_data {
    target = data.aws_caller_identity.current
    values = {
      account_id = "123456789012"
    }
  }
  expect_failures = [data.aws_caller_identity.current]
}
