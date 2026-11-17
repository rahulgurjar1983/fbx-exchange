output "region" {
  value = "us-east-1"
}

output "custody_instance_id" {
  value = aws_instance.custody.id
}

output "node_volume_id" {
  value = aws_ebs_volume.node.id
}

output "alarm_topic_arn" {
  value = aws_sns_topic.alarms.arn
}
