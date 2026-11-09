output "host" {
  value = local.host
}

output "public_ip" {
  value = aws_eip.host.public_ip
}

output "instance_id" {
  value = aws_instance.host.id
}

output "registry" {
  value = "${data.aws_caller_identity.me.account_id}.dkr.ecr.ap-southeast-2.amazonaws.com"
}
