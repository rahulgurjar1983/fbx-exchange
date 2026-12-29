output "images_role_arn" {
  value = aws_iam_role.images.arn
}

output "bucket" {
  value = aws_s3_bucket.release.bucket
}
