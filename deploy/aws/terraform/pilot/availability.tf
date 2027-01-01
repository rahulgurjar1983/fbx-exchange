resource "aws_route53_health_check" "exchange" {
  provider          = aws.primary
  fqdn              = var.pilot_domain
  type              = "HTTPS"
  port              = 443
  resource_path     = "/v1/markets"
  request_interval  = 30
  failure_threshold = 3
  tags = {
    "fbx-part" = "host"
  }
}

resource "aws_cloudwatch_metric_alarm" "exchange_down" {
  provider            = aws.primary
  alarm_name          = "fbx-pilot-exchange-down"
  alarm_description   = "The public exchange did not answer a Route 53 HTTPS check of /v1/markets, or the health check reported nothing"
  namespace           = "AWS/Route53"
  metric_name         = "HealthCheckStatus"
  dimensions          = { HealthCheckId = aws_route53_health_check.exchange.id }
  statistic           = "Minimum"
  period              = 60
  evaluation_periods  = 1
  threshold           = 1
  comparison_operator = "LessThanThreshold"
  treat_missing_data  = "breaching"
  alarm_actions       = [local.alerts_topic_arn]
  ok_actions          = [local.alerts_topic_arn]
  depends_on          = [aws_sns_topic_policy.alerts]
  tags = {
    "fbx-part" = "host"
  }
}
