locals {
  account    = "688090942172"
  region     = "us-east-1"
  issuer     = "token.actions.githubusercontent.com"
  repository = "1444750983"
  subject    = "repo:rahulgurjar1983@298070718/fbx-exchange@1444750983"
  services   = ["fbx-exchange", "fbx-minio", "fbx-chrony", "fbx-front", "fbx-postgres"]
  bucket     = "fbx-pilot-release-688090942172-us-east-1-an"
  bucket_arn = "arn:aws:s3:::${local.bucket}"

  images_trust = {
    Version = "2012-10-17"
    Statement = [
      {
        Effect    = "Allow"
        Action    = "sts:AssumeRoleWithWebIdentity"
        Principal = { Federated = "arn:aws:iam::${local.account}:oidc-provider/${local.issuer}" }
        Condition = {
          StringEquals = {
            "${local.issuer}:aud"           = "sts.amazonaws.com"
            "${local.issuer}:sub"           = "${local.subject}:ref:refs/heads/main"
            "${local.issuer}:repository_id" = local.repository
            "${local.issuer}:ref"           = "refs/heads/main"
            "${local.issuer}:workflow"      = "pilot-images"
          }
        }
      },
    ]
  }

  images_statements = [
    {
      Sid      = "RegistryLogin"
      Effect   = "Allow"
      Action   = ["ecr:GetAuthorizationToken"]
      Resource = ["*"]
    },
    {
      Sid    = "Images"
      Effect = "Allow"
      Action = [
        "ecr:BatchCheckLayerAvailability",
        "ecr:BatchGetImage",
        "ecr:CompleteLayerUpload",
        "ecr:DescribeImages",
        "ecr:GetDownloadUrlForLayer",
        "ecr:InitiateLayerUpload",
        "ecr:PutImage",
        "ecr:UploadLayerPart",
      ]
      Resource = [for service in local.services : "arn:aws:ecr:${local.region}:${local.account}:repository/${service}"]
    },
    {
      Sid      = "ListTheReleaseBucket"
      Effect   = "Allow"
      Action   = ["s3:ListBucket"]
      Resource = [local.bucket_arn]
    },
    {
      Sid      = "BuildCache"
      Effect   = "Allow"
      Action   = ["s3:AbortMultipartUpload", "s3:GetObject", "s3:PutObject"]
      Resource = ["${local.bucket_arn}/cache/*"]
    },
  ]

  bucket_policy = {
    Version = "2012-10-17"
    Statement = [
      {
        Sid       = "TlsAlone"
        Effect    = "Deny"
        Action    = "s3:*"
        Principal = "*"
        Resource  = [local.bucket_arn, "${local.bucket_arn}/*"]
        Condition = { Bool = { "aws:SecureTransport" = "false" } }
      },
    ]
  }
}

resource "aws_iam_openid_connect_provider" "github" {
  count          = var.make_provider ? 1 : 0
  url            = "https://${local.issuer}"
  client_id_list = ["sts.amazonaws.com"]
}

resource "aws_iam_role" "images" {
  name                 = "fbx-pilot-images"
  assume_role_policy   = jsonencode(local.images_trust)
  max_session_duration = 3600
  tags = {
    Name = "fbx-pilot-images"
  }
  depends_on = [aws_iam_openid_connect_provider.github]
}

resource "aws_iam_role_policy" "images" {
  name   = "fbx-pilot-images"
  role   = aws_iam_role.images.name
  policy = jsonencode({ Version = "2012-10-17", Statement = local.images_statements })
}

resource "aws_s3_bucket" "release" {
  bucket           = local.bucket
  bucket_namespace = "account-regional"
  tags = {
    Name = local.bucket
  }
}

resource "aws_s3_bucket_versioning" "release" {
  bucket = aws_s3_bucket.release.id
  versioning_configuration {
    status = "Enabled"
  }
}

resource "aws_s3_bucket_public_access_block" "release" {
  bucket                  = aws_s3_bucket.release.id
  block_public_acls       = true
  block_public_policy     = true
  ignore_public_acls      = true
  restrict_public_buckets = true
}

resource "aws_s3_bucket_ownership_controls" "release" {
  bucket = aws_s3_bucket.release.id
  rule {
    object_ownership = "BucketOwnerEnforced"
  }
}

resource "aws_s3_bucket_server_side_encryption_configuration" "release" {
  bucket = aws_s3_bucket.release.id
  rule {
    apply_server_side_encryption_by_default {
      sse_algorithm = "AES256"
    }
  }
}

resource "aws_s3_bucket_lifecycle_configuration" "release" {
  bucket = aws_s3_bucket.release.id
  rule {
    id     = "build-cache"
    status = "Enabled"
    filter {
      prefix = "cache/"
    }
    expiration {
      days = 14
    }
    noncurrent_version_expiration {
      noncurrent_days = 1
    }
  }
  rule {
    id     = "old-versions"
    status = "Enabled"
    filter {}
    noncurrent_version_expiration {
      noncurrent_days = 30
    }
    abort_incomplete_multipart_upload {
      days_after_initiation = 1
    }
  }
  depends_on = [aws_s3_bucket_versioning.release]
}

resource "aws_s3_bucket_policy" "release" {
  bucket = aws_s3_bucket.release.id
  policy = jsonencode(local.bucket_policy)
}
