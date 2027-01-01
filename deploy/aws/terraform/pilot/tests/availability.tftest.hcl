mock_provider "aws" {
  alias = "primary"
  override_data {
    target = data.aws_caller_identity.current
    values = {
      account_id = "688090942172"
    }
  }
  mock_resource "aws_route53_health_check" {
    defaults = {
      id = "health-check-1"
    }
  }
  mock_resource "aws_sns_topic" {
    defaults = {
      arn = "arn:aws:sns:us-east-1:688090942172:fbx-pilot-alerts"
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
  tester_addresses = ["tester-a@example.test"]
}

run "the_exchange_is_checked_from_outside_over_https" {
  command = plan
  assert {
    condition = (
      aws_route53_health_check.exchange.fqdn == "pilot.fbatchex.com" &&
      aws_route53_health_check.exchange.type == "HTTPS" &&
      aws_route53_health_check.exchange.port == 443 &&
      aws_route53_health_check.exchange.resource_path == "/v1/markets" &&
      aws_route53_health_check.exchange.request_interval == 30 &&
      aws_route53_health_check.exchange.failure_threshold == 3
    )
    error_message = "the outside probe is not Route 53 HTTPS on port 443 at /v1/markets every 30 s after 3 failures."
  }
}

run "the_health_check_status_pages_on_alarm_and_on_ok_and_on_silence" {
  command = apply
  plan_options {
    target = [
      aws_route53_health_check.exchange,
      aws_cloudwatch_metric_alarm.exchange_down,
    ]
  }
  assert {
    condition = (
      aws_cloudwatch_metric_alarm.exchange_down.namespace == "AWS/Route53" &&
      aws_cloudwatch_metric_alarm.exchange_down.metric_name == "HealthCheckStatus" &&
      aws_cloudwatch_metric_alarm.exchange_down.statistic == "Minimum" &&
      aws_cloudwatch_metric_alarm.exchange_down.period == 60 &&
      aws_cloudwatch_metric_alarm.exchange_down.evaluation_periods == 1 &&
      aws_cloudwatch_metric_alarm.exchange_down.threshold == 1 &&
      aws_cloudwatch_metric_alarm.exchange_down.comparison_operator == "LessThanThreshold" &&
      aws_cloudwatch_metric_alarm.exchange_down.dimensions == tomap({ HealthCheckId = aws_route53_health_check.exchange.id })
    )
    error_message = "the alarm does not watch the health check's own status in AWS/Route53."
  }
  assert {
    condition = (
      aws_cloudwatch_metric_alarm.exchange_down.treat_missing_data == "breaching" &&
      aws_cloudwatch_metric_alarm.exchange_down.alarm_actions == toset(["arn:aws:sns:us-east-1:688090942172:fbx-pilot-alerts"]) &&
      aws_cloudwatch_metric_alarm.exchange_down.ok_actions == toset(["arn:aws:sns:us-east-1:688090942172:fbx-pilot-alerts"])
    )
    error_message = "the alarm stays quiet on missing data, or does not page the alerts topic on alarm and on recovery."
  }
}

run "the_availability_resources_are_tagged_fbx_part_host" {
  command = plan
  assert {
    condition = (
      lookup(aws_route53_health_check.exchange.tags == null ? {} : aws_route53_health_check.exchange.tags, "fbx-part", "") == "host" &&
      lookup(aws_cloudwatch_metric_alarm.exchange_down.tags == null ? {} : aws_cloudwatch_metric_alarm.exchange_down.tags, "fbx-part", "") == "host"
    )
    error_message = "the availability probe is not tagged fbx-part=host, so the records budget would count it."
  }
}
