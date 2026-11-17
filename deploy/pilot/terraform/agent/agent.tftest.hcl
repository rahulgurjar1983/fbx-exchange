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

run "the_disk_alarm_watches_the_metric_the_agent_publishes" {
  command = plan
  assert {
    condition     = jsondecode(file(var.agent_config)).metrics.namespace == aws_cloudwatch_metric_alarm.node_disk.namespace
    error_message = "the disk alarm's namespace is not the one the CloudWatch agent publishes to."
  }
  assert {
    condition = (
      jsondecode(file(var.agent_config)).metrics.metrics_collected.disk.measurement == ["used_percent"] &&
      aws_cloudwatch_metric_alarm.node_disk.metric_name == "disk_used_percent"
    )
    error_message = "the disk alarm's metric is not the agent's disk used_percent, which it names disk_used_percent."
  }
  assert {
    condition     = jsondecode(file(var.agent_config)).metrics.metrics_collected.disk.resources == [aws_cloudwatch_metric_alarm.node_disk.dimensions["path"]]
    error_message = "the disk alarm's path is not the one mount the agent measures."
  }
  assert {
    condition = (
      jsondecode(file(var.agent_config)).metrics.metrics_collected.disk.drop_device == true &&
      jsondecode(file(var.agent_config)).metrics.append_dimensions == { InstanceId = "$${aws:InstanceId}" } &&
      toset(keys(aws_cloudwatch_metric_alarm.node_disk.dimensions)) == toset(["InstanceId", "path", "fstype"])
    )
    error_message = "the disk alarm's dimensions are not the agent's: InstanceId appended, path and fstype from the disk plugin, device dropped."
  }
  assert {
    condition     = aws_cloudwatch_metric_alarm.node_disk.dimensions["fstype"] == "ext4" && strcontains(file("../ansible/srv-bitcoin.mount.j2"), "\nType=ext4\n") && strcontains(file("../ansible/node.yml"), "mkfs.ext4 ")
    error_message = "the disk alarm does not watch an ext4 file system, which the playbook makes."
  }
}

run "the_agent_ships_the_measurement_log_to_its_group" {
  command = plan
  assert {
    condition = (
      length(jsondecode(file(var.agent_config)).logs.logs_collected.files.collect_list) == 1 &&
      jsondecode(file(var.agent_config)).logs.logs_collected.files.collect_list[0].log_group_name == aws_cloudwatch_log_group.measure.name &&
      jsondecode(file(var.agent_config)).logs.logs_collected.files.collect_list[0].file_path == "/var/log/fbx-node/measure.jsonl"
    )
    error_message = "the agent does not ship the measurement log to the log group whose metric filters page."
  }
}
