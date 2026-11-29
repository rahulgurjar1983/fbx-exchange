locals {
  prune_margin_blocks = 4320
  alarm_topic         = [data.aws_sns_topic.alarms.arn]
}

resource "aws_cloudwatch_log_group" "measure" {
  name              = "fbx-pilot-cert-node-measure"
  retention_in_days = 30
}

resource "aws_cloudwatch_log_group" "service" {
  name              = "fbx-pilot-cert-custody-service"
  retention_in_days = 30
}

resource "aws_cloudwatch_log_metric_filter" "blocks" {
  name           = "fbx-pilot-cert-node-blocks"
  log_group_name = aws_cloudwatch_log_group.measure.name
  pattern        = "{ $.blocks >= 0 }"
  metric_transformation {
    name      = "Blocks"
    namespace = local.cert_namespace
    value     = "$.blocks"
  }
}

resource "aws_cloudwatch_log_metric_filter" "prune_height" {
  name           = "fbx-pilot-cert-node-prune-height"
  log_group_name = aws_cloudwatch_log_group.measure.name
  pattern        = "{ $.pruneheight >= 0 }"
  metric_transformation {
    name      = "PruneHeight"
    namespace = local.cert_namespace
    value     = "$.pruneheight"
  }
}

resource "aws_cloudwatch_log_metric_filter" "healthy" {
  name           = "fbx-pilot-cert-healthy"
  log_group_name = aws_cloudwatch_log_group.service.name
  pattern        = "{ $.healthy = 1 }"
  metric_transformation {
    name      = "Healthy"
    namespace = local.cert_namespace
    value     = "1"
  }
}

resource "aws_cloudwatch_log_metric_filter" "cert_days" {
  name           = "fbx-pilot-cert-cert-days"
  log_group_name = aws_cloudwatch_log_group.service.name
  pattern        = "{ $.cert_days >= 0 }"
  metric_transformation {
    name      = "CertDays"
    namespace = local.cert_namespace
    value     = "$.cert_days"
  }
}

resource "aws_cloudwatch_log_metric_filter" "unlock" {
  name           = "fbx-pilot-cert-unlock"
  log_group_name = aws_cloudwatch_log_group.service.name
  pattern        = "{ $.unlock >= 0 }"
  metric_transformation {
    name      = "Unlock"
    namespace = local.cert_namespace
    value     = "$.unlock"
  }
}

resource "aws_cloudwatch_log_metric_filter" "page" {
  name           = "fbx-pilot-cert-page"
  log_group_name = aws_cloudwatch_log_group.service.name
  pattern        = "\"page rail=\""
  metric_transformation {
    name      = "Pages"
    namespace = local.cert_namespace
    value     = "1"
  }
}

resource "aws_cloudwatch_metric_alarm" "disk" {
  alarm_name        = "fbx-pilot-cert-disk"
  alarm_description = "page: the certification data volume is at 70% or more (plan 1zb section 5)"
  namespace         = local.cert_namespace
  metric_name       = "disk_used_percent"
  dimensions = {
    InstanceId = aws_instance.cert_custody.id
    path       = local.node_mount
    fstype     = "ext4"
  }
  statistic           = "Maximum"
  period              = 300
  evaluation_periods  = 1
  threshold           = 70
  comparison_operator = "GreaterThanOrEqualToThreshold"
  treat_missing_data  = "breaching"
  alarm_actions       = local.alarm_topic
  ok_actions          = local.alarm_topic
}

resource "aws_cloudwatch_metric_alarm" "measure_missing" {
  alarm_name          = "fbx-pilot-cert-measure-missing"
  alarm_description   = "page: no testnet4 node measurement line for two hours (plan 1zb section 5)"
  namespace           = local.cert_namespace
  metric_name         = aws_cloudwatch_log_metric_filter.blocks.metric_transformation[0].name
  statistic           = "SampleCount"
  period              = 3600
  evaluation_periods  = 2
  threshold           = 1
  comparison_operator = "LessThanThreshold"
  treat_missing_data  = "breaching"
  alarm_actions       = local.alarm_topic
  ok_actions          = local.alarm_topic
}

resource "aws_cloudwatch_metric_alarm" "prune" {
  count               = var.wallet_birth_height == null ? 0 : 1
  alarm_name          = "fbx-pilot-cert-prune"
  alarm_description   = "page: the testnet4 node's pruneheight is within ${local.prune_margin_blocks} blocks of the wallet's birth height (plan 1zb section 5)"
  namespace           = local.cert_namespace
  metric_name         = aws_cloudwatch_log_metric_filter.prune_height.metric_transformation[0].name
  statistic           = "Maximum"
  period              = 3600
  evaluation_periods  = 1
  threshold           = var.wallet_birth_height - local.prune_margin_blocks
  comparison_operator = "GreaterThanOrEqualToThreshold"
  treat_missing_data  = "breaching"
  alarm_actions       = local.alarm_topic
  ok_actions          = local.alarm_topic
}

resource "aws_cloudwatch_metric_alarm" "health" {
  count               = var.custody_service ? 1 : 0
  alarm_name          = "fbx-pilot-cert-health"
  alarm_description   = "page: no healthy line from the certification custody host for five minutes (plan 1zb section 5)"
  namespace           = local.cert_namespace
  metric_name         = aws_cloudwatch_log_metric_filter.healthy.metric_transformation[0].name
  statistic           = "Sum"
  period              = 300
  evaluation_periods  = 1
  threshold           = 1
  comparison_operator = "LessThanThreshold"
  treat_missing_data  = "breaching"
  alarm_actions       = local.alarm_topic
  ok_actions          = local.alarm_topic
}

resource "aws_cloudwatch_metric_alarm" "page" {
  alarm_name          = "fbx-pilot-cert-page"
  alarm_description   = "page: the certification custody service printed a page line (plan 1zb section 5)"
  namespace           = local.cert_namespace
  metric_name         = aws_cloudwatch_log_metric_filter.page.metric_transformation[0].name
  statistic           = "Sum"
  period              = 300
  evaluation_periods  = 1
  threshold           = 1
  comparison_operator = "GreaterThanOrEqualToThreshold"
  treat_missing_data  = "notBreaching"
  alarm_actions       = local.alarm_topic
  ok_actions          = local.alarm_topic
}

resource "aws_cloudwatch_metric_alarm" "cert_expiry" {
  count               = var.custody_service ? 1 : 0
  alarm_name          = "fbx-pilot-cert-cert-expiry"
  alarm_description   = "page: a certification mutual TLS certificate has under 30 days left (plan 1zb section 5)"
  namespace           = local.cert_namespace
  metric_name         = aws_cloudwatch_log_metric_filter.cert_days.metric_transformation[0].name
  statistic           = "Minimum"
  period              = 300
  evaluation_periods  = 1
  threshold           = 30
  comparison_operator = "LessThanThreshold"
  treat_missing_data  = "breaching"
  alarm_actions       = local.alarm_topic
  ok_actions          = local.alarm_topic
}

resource "aws_cloudwatch_metric_alarm" "unlock" {
  count               = var.custody_service ? 1 : 0
  alarm_name          = "fbx-pilot-cert-unlock"
  alarm_description   = "page: the wallet passphrase did not open the testnet4 wallet, or no probe line for 30 minutes (plan 1zb section 5)"
  namespace           = local.cert_namespace
  metric_name         = aws_cloudwatch_log_metric_filter.unlock.metric_transformation[0].name
  statistic           = "Minimum"
  period              = 1800
  evaluation_periods  = 1
  threshold           = 1
  comparison_operator = "LessThanThreshold"
  treat_missing_data  = "breaching"
  alarm_actions       = local.alarm_topic
  ok_actions          = local.alarm_topic
}

moved {
  from = aws_cloudwatch_metric_alarm.health
  to   = aws_cloudwatch_metric_alarm.health[0]
}

moved {
  from = aws_cloudwatch_metric_alarm.cert_expiry
  to   = aws_cloudwatch_metric_alarm.cert_expiry[0]
}

moved {
  from = aws_cloudwatch_metric_alarm.unlock
  to   = aws_cloudwatch_metric_alarm.unlock[0]
}
