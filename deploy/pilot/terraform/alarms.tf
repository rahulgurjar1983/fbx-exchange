locals {
  prune_margin_blocks = 4320
}

resource "aws_sns_topic" "alarms" {
  name = "fbx-pilot-node-alarms"
}

resource "aws_sns_topic_subscription" "alarms_email" {
  topic_arn = aws_sns_topic.alarms.arn
  protocol  = "email"
  endpoint  = var.alert_email
}

resource "aws_cloudwatch_log_group" "measure" {
  name              = "fbx-pilot-node-measure"
  retention_in_days = 400
}

resource "aws_cloudwatch_log_metric_filter" "blocks" {
  name           = "fbx-pilot-node-blocks"
  log_group_name = aws_cloudwatch_log_group.measure.name
  pattern        = "{ $.blocks >= 0 }"
  metric_transformation {
    name      = "Blocks"
    namespace = local.node_namespace
    value     = "$.blocks"
  }
}

resource "aws_cloudwatch_log_metric_filter" "prune_height" {
  name           = "fbx-pilot-node-prune-height"
  log_group_name = aws_cloudwatch_log_group.measure.name
  pattern        = "{ $.pruneheight >= 0 }"
  metric_transformation {
    name      = "PruneHeight"
    namespace = local.node_namespace
    value     = "$.pruneheight"
  }
}

resource "aws_cloudwatch_metric_alarm" "node_disk" {
  alarm_name        = "fbx-pilot-node-disk"
  alarm_description = "page: the node volume is at 70% or more; grow it online (spec 1p section 7)"
  namespace         = local.node_namespace
  metric_name       = "disk_used_percent"
  dimensions = {
    InstanceId = aws_instance.custody.id
    path       = local.node_mount
    fstype     = "ext4"
  }
  statistic           = "Maximum"
  period              = 300
  evaluation_periods  = 1
  threshold           = 70
  comparison_operator = "GreaterThanOrEqualToThreshold"
  treat_missing_data  = "breaching"
  alarm_actions       = [aws_sns_topic.alarms.arn]
  ok_actions          = [aws_sns_topic.alarms.arn]
}

resource "aws_cloudwatch_metric_alarm" "node_cpu_credits" {
  alarm_name        = "fbx-pilot-node-cpu-credits"
  alarm_description = "page: the custody instance's CPU credit balance is under 144, six hours of earning; at zero it runs at its 20% baseline (plan 1zm section 2.1)"
  namespace         = "AWS/EC2"
  metric_name       = "CPUCreditBalance"
  dimensions = {
    InstanceId = aws_instance.custody.id
  }
  statistic           = "Minimum"
  period              = 3600
  evaluation_periods  = 1
  threshold           = 144
  comparison_operator = "LessThanThreshold"
  treat_missing_data  = "breaching"
  alarm_actions       = [aws_sns_topic.alarms.arn]
  ok_actions          = [aws_sns_topic.alarms.arn]
}

resource "aws_cloudwatch_metric_alarm" "measure_missing" {
  alarm_name          = "fbx-pilot-node-measure-missing"
  alarm_description   = "page: no node measurement line for two hours (spec 1p section 7)"
  namespace           = local.node_namespace
  metric_name         = aws_cloudwatch_log_metric_filter.blocks.metric_transformation[0].name
  statistic           = "SampleCount"
  period              = 3600
  evaluation_periods  = 2
  threshold           = 1
  comparison_operator = "LessThanThreshold"
  treat_missing_data  = "breaching"
  alarm_actions       = [aws_sns_topic.alarms.arn]
  ok_actions          = [aws_sns_topic.alarms.arn]
}

resource "aws_cloudwatch_metric_alarm" "prune" {
  count               = var.wallet_birth_height == null ? 0 : 1
  alarm_name          = "fbx-pilot-node-prune"
  alarm_description   = "page: the node's pruneheight is within ${local.prune_margin_blocks} blocks of the wallet's birth height; pause the rails (spec 1p section 7)"
  namespace           = local.node_namespace
  metric_name         = aws_cloudwatch_log_metric_filter.prune_height.metric_transformation[0].name
  statistic           = "Maximum"
  period              = 3600
  evaluation_periods  = 1
  threshold           = var.wallet_birth_height - local.prune_margin_blocks
  comparison_operator = "GreaterThanOrEqualToThreshold"
  treat_missing_data  = "breaching"
  alarm_actions       = [aws_sns_topic.alarms.arn]
  ok_actions          = [aws_sns_topic.alarms.arn]
}

resource "aws_budgets_budget" "account" {
  name         = "fbx-pilot-monthly"
  budget_type  = "COST"
  limit_amount = var.budget_usd
  limit_unit   = "USD"
  time_unit    = "MONTHLY"

  notification {
    comparison_operator        = "GREATER_THAN"
    threshold                  = 100
    threshold_type             = "PERCENTAGE"
    notification_type          = "ACTUAL"
    subscriber_email_addresses = [var.alert_email]
  }

  notification {
    comparison_operator        = "GREATER_THAN"
    threshold                  = 100
    threshold_type             = "PERCENTAGE"
    notification_type          = "FORECASTED"
    subscriber_email_addresses = [var.alert_email]
  }
}
