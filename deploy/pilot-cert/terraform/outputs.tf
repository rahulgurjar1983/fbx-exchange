output "region" {
  value = local.region
}

output "cert_custody_instance_id" {
  value = aws_instance.cert_custody.id
}

output "cert_custody_subnet_id" {
  value = aws_instance.cert_custody.subnet_id
}

output "data_volume_id" {
  value = aws_ebs_volume.data.id
}

output "custody_repository_url" {
  value = aws_ecr_repository.custody.repository_url
}
