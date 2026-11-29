locals {
  test_bucket_arn  = "arn:aws:s3:::${var.test_bucket}"
  test_objects     = "${local.test_bucket_arn}/*"
  mail_bucket_arn  = "arn:aws:s3:::${var.mail_bucket}"
  ses_identity_arn = "arn:aws:ses:${var.primary_region}:${local.pilot_account}:identity/${var.pilot_domain}"
  sender           = "no-reply@${var.pilot_domain}"
  mail_from        = "mail.${var.pilot_domain}"
  feedback_topic   = "fbx-pilot-ses-feedback"
  receipt_rule_set = "fbx-pilot"
  receipt_rule     = "store-pilot-mail"

  test_retention_days        = 1
  test_expiry_days           = 2
  test_put_retention_floor   = local.test_retention_days - 1
  test_put_retention_ceiling = local.test_retention_days + 1

  cert_writer_policy = {
    Version = "2012-10-17"
    Statement = concat([
      {
        Sid      = "WriteTest"
        Effect   = "Allow"
        Action   = ["s3:PutObject"]
        Resource = [local.test_objects]
      },
      {
        Sid      = "LockInTheRetentionBand"
        Effect   = "Allow"
        Action   = ["s3:PutObjectRetention"]
        Resource = [local.test_objects]
        Condition = {
          StringEquals             = { "s3:object-lock-mode" = "COMPLIANCE" }
          NumericGreaterThanEquals = { "s3:object-lock-remaining-retention-days" = tostring(local.test_put_retention_floor) }
          NumericLessThanEquals    = { "s3:object-lock-remaining-retention-days" = tostring(local.test_put_retention_ceiling) }
          Null                     = { "s3:object-lock-event-hold" = "true" }
        }
      },
      {
        Sid      = "ReadTest"
        Effect   = "Allow"
        Action   = ["s3:GetObject", "s3:GetObjectVersion", "s3:GetObjectRetention"]
        Resource = [local.test_objects]
      },
      {
        Sid      = "ReadTestConfiguration"
        Effect   = "Allow"
        Action   = ["s3:ListBucket", "s3:ListBucketVersions", "s3:GetBucketLocation", "s3:GetBucketVersioning", "s3:GetBucketObjectLockConfiguration"]
        Resource = [local.test_bucket_arn]
      },
      {
        Sid      = "NeverTheRecordsBuckets"
        Effect   = "Deny"
        Action   = "s3:*"
        Resource = [local.primary_bucket_arn, local.primary_objects, local.backup_bucket_arn, local.backup_objects]
      },
      ], [for statement in [
        {
          Sid      = "EcrToken"
          Effect   = "Allow"
          Action   = ["ecr:GetAuthorizationToken"]
          Resource = "*"
        },
        {
          Sid      = "PullThePilotImages"
          Effect   = "Allow"
          Action   = ["ecr:BatchGetImage", "ecr:GetDownloadUrlForLayer", "ecr:BatchCheckLayerAvailability"]
          Resource = [for s in local.services : "arn:aws:ecr:${var.primary_region}:${local.pilot_account}:repository/${s}"]
        },
    ] : statement if var.cert_ecr_pull])
  }

  test_bucket_policy = {
    Version = "2012-10-17"
    Statement = [
      {
        Sid       = "DenyInsecureTransport"
        Effect    = "Deny"
        Principal = "*"
        Action    = "s3:*"
        Resource  = [local.test_bucket_arn, local.test_objects]
        Condition = { Bool = { "aws:SecureTransport" = "false" } }
      },
    ]
  }

  mail_bucket_policy = {
    Version = "2012-10-17"
    Statement = [
      {
        Sid       = "DenyInsecureTransport"
        Effect    = "Deny"
        Principal = "*"
        Action    = "s3:*"
        Resource  = [local.mail_bucket_arn, "${local.mail_bucket_arn}/*"]
        Condition = { Bool = { "aws:SecureTransport" = "false" } }
      },
      {
        Sid       = "SesStoresPilotMail"
        Effect    = "Allow"
        Principal = { Service = "ses.amazonaws.com" }
        Action    = "s3:PutObject"
        Resource  = "${local.mail_bucket_arn}/*"
        Condition = {
          StringEquals = { "aws:SourceAccount" = local.pilot_account }
          StringLike   = { "aws:SourceArn" = "arn:aws:ses:${var.primary_region}:${local.pilot_account}:receipt-rule-set/${local.receipt_rule_set}:receipt-rule/${local.receipt_rule}" }
        }
      },
    ]
  }

  ses_smtp_policy = {
    Version = "2012-10-17"
    Statement = [
      {
        Sid       = "SendFromNoReply"
        Effect    = "Allow"
        Action    = "ses:SendRawEmail"
        Resource  = concat([local.ses_identity_arn], [for a in var.tester_addresses : "arn:aws:ses:${var.primary_region}:${local.pilot_account}:identity/${a}"])
        Condition = { StringEquals = { "ses:FromAddress" = local.sender } }
      },
    ]
  }

  feedback_topic_policy = {
    Version = "2012-10-17"
    Statement = [
      {
        Sid       = "SesFeedback"
        Effect    = "Allow"
        Principal = { Service = "ses.amazonaws.com" }
        Action    = "sns:Publish"
        Resource  = "arn:aws:sns:${var.primary_region}:${local.pilot_account}:${local.feedback_topic}"
        Condition = {
          StringEquals = { "aws:SourceAccount" = local.pilot_account }
          ArnLike      = { "aws:SourceArn" = local.ses_identity_arn }
        }
      },
    ]
  }
}

resource "aws_s3_bucket" "test" {
  provider            = aws.primary
  bucket              = var.test_bucket
  bucket_namespace    = "account-regional"
  object_lock_enabled = true
  force_destroy       = false
  tags = {
    Name = var.test_bucket
  }
}

resource "aws_s3_bucket_versioning" "test" {
  provider = aws.primary
  bucket   = aws_s3_bucket.test.id
  versioning_configuration {
    status = "Enabled"
  }
}

resource "aws_s3_bucket_object_lock_configuration" "test" {
  provider = aws.primary
  bucket   = aws_s3_bucket.test.id
  rule {
    default_retention {
      mode = "COMPLIANCE"
      days = local.test_retention_days
    }
  }
  depends_on = [aws_s3_bucket_versioning.test]
}

resource "aws_s3_bucket_lifecycle_configuration" "test" {
  provider = aws.primary
  bucket   = aws_s3_bucket.test.id
  rule {
    id     = "expire-test-records"
    status = "Enabled"
    filter {}
    expiration {
      days = local.test_expiry_days
    }
    noncurrent_version_expiration {
      noncurrent_days = 1
    }
  }
  rule {
    id     = "remove-expired-delete-markers"
    status = "Enabled"
    filter {}
    expiration {
      expired_object_delete_marker = true
    }
  }
  depends_on = [aws_s3_bucket_versioning.test]
}

resource "aws_s3_bucket_public_access_block" "test" {
  provider                = aws.primary
  bucket                  = aws_s3_bucket.test.id
  block_public_acls       = true
  block_public_policy     = true
  ignore_public_acls      = true
  restrict_public_buckets = true
}

resource "aws_s3_bucket_ownership_controls" "test" {
  provider = aws.primary
  bucket   = aws_s3_bucket.test.id
  rule {
    object_ownership = "BucketOwnerEnforced"
  }
}

resource "aws_s3_bucket_server_side_encryption_configuration" "test" {
  provider = aws.primary
  bucket   = aws_s3_bucket.test.id
  rule {
    apply_server_side_encryption_by_default {
      sse_algorithm = "AES256"
    }
  }
}

resource "aws_s3_bucket_policy" "test" {
  provider = aws.primary
  bucket   = aws_s3_bucket.test.id
  policy   = jsonencode(local.test_bucket_policy)
}

resource "aws_iam_role" "cert_writer" {
  provider           = aws.primary
  name               = "fbx-pilot-cert-writer"
  assume_role_policy = local.ec2_assume
  tags = {
    "fbx-part" = "host"
    Name       = "fbx-pilot-cert-writer"
  }
}

resource "aws_iam_role_policy" "cert_writer" {
  provider = aws.primary
  name     = "fbx-pilot-cert-writer-test"
  role     = aws_iam_role.cert_writer.name
  policy   = jsonencode(local.cert_writer_policy)
}

resource "aws_iam_instance_profile" "cert_writer" {
  provider = aws.primary
  name     = "fbx-pilot-cert-writer"
  role     = aws_iam_role.cert_writer.name
  tags = {
    "fbx-part" = "host"
  }
}

resource "aws_route53_zone" "pilot" {
  provider = aws.primary
  name     = var.pilot_domain
  tags = {
    "fbx-part" = "host"
  }
}

resource "aws_route53_record" "host" {
  provider = aws.primary
  zone_id  = aws_route53_zone.pilot.zone_id
  name     = var.pilot_domain
  type     = "A"
  ttl      = 300
  records  = [aws_eip.exchange.public_ip]
}

resource "aws_ses_domain_identity" "pilot" {
  provider = aws.primary
  domain   = var.pilot_domain
}

resource "aws_route53_record" "ses_verification" {
  provider = aws.primary
  zone_id  = aws_route53_zone.pilot.zone_id
  name     = "_amazonses.${var.pilot_domain}"
  type     = "TXT"
  ttl      = 1800
  records  = [aws_ses_domain_identity.pilot.verification_token]
}

resource "aws_ses_domain_dkim" "pilot" {
  provider = aws.primary
  domain   = aws_ses_domain_identity.pilot.domain
}

resource "aws_route53_record" "dkim" {
  count    = 3
  provider = aws.primary
  zone_id  = aws_route53_zone.pilot.zone_id
  name     = "${aws_ses_domain_dkim.pilot.dkim_tokens[count.index]}._domainkey.${var.pilot_domain}"
  type     = "CNAME"
  ttl      = 1800
  records  = ["${aws_ses_domain_dkim.pilot.dkim_tokens[count.index]}.dkim.amazonses.com"]
}

resource "aws_ses_domain_mail_from" "pilot" {
  provider               = aws.primary
  domain                 = aws_ses_domain_identity.pilot.domain
  mail_from_domain       = local.mail_from
  behavior_on_mx_failure = "RejectMessage"
}

resource "aws_route53_record" "mail_from_mx" {
  provider = aws.primary
  zone_id  = aws_route53_zone.pilot.zone_id
  name     = local.mail_from
  type     = "MX"
  ttl      = 300
  records  = ["10 feedback-smtp.${var.primary_region}.amazonses.com"]
}

resource "aws_route53_record" "mail_from_spf" {
  provider = aws.primary
  zone_id  = aws_route53_zone.pilot.zone_id
  name     = local.mail_from
  type     = "TXT"
  ttl      = 300
  records  = ["v=spf1 include:amazonses.com -all"]
}

resource "aws_route53_record" "dmarc" {
  provider = aws.primary
  zone_id  = aws_route53_zone.pilot.zone_id
  name     = "_dmarc.${var.pilot_domain}"
  type     = "TXT"
  ttl      = 300
  records  = ["v=DMARC1; p=reject; rua=mailto:dmarc@${var.pilot_domain}"]
}

resource "aws_route53_record" "inbound_mx" {
  provider = aws.primary
  zone_id  = aws_route53_zone.pilot.zone_id
  name     = var.pilot_domain
  type     = "MX"
  ttl      = 300
  records  = ["10 inbound-smtp.${var.primary_region}.amazonaws.com"]
}

resource "aws_ses_email_identity" "tester" {
  for_each = toset(var.tester_addresses)
  provider = aws.primary
  email    = each.key
}

resource "aws_s3_bucket" "mail" {
  provider         = aws.primary
  bucket           = var.mail_bucket
  bucket_namespace = "account-regional"
  force_destroy    = false
  tags = {
    "fbx-part" = "host"
    Name       = var.mail_bucket
  }
}

resource "aws_s3_bucket_lifecycle_configuration" "mail" {
  provider = aws.primary
  bucket   = aws_s3_bucket.mail.id
  rule {
    id     = "expire-mail"
    status = "Enabled"
    filter {}
    expiration {
      days = 1
    }
  }
}

resource "aws_s3_bucket_public_access_block" "mail" {
  provider                = aws.primary
  bucket                  = aws_s3_bucket.mail.id
  block_public_acls       = true
  block_public_policy     = true
  ignore_public_acls      = true
  restrict_public_buckets = true
}

resource "aws_s3_bucket_ownership_controls" "mail" {
  provider = aws.primary
  bucket   = aws_s3_bucket.mail.id
  rule {
    object_ownership = "BucketOwnerEnforced"
  }
}

resource "aws_s3_bucket_server_side_encryption_configuration" "mail" {
  provider = aws.primary
  bucket   = aws_s3_bucket.mail.id
  rule {
    apply_server_side_encryption_by_default {
      sse_algorithm = "AES256"
    }
  }
}

resource "aws_s3_bucket_policy" "mail" {
  provider = aws.primary
  bucket   = aws_s3_bucket.mail.id
  policy   = jsonencode(local.mail_bucket_policy)
}

resource "aws_ses_receipt_rule_set" "pilot" {
  provider      = aws.primary
  rule_set_name = local.receipt_rule_set
}

resource "aws_ses_receipt_rule" "store" {
  provider      = aws.primary
  name          = local.receipt_rule
  rule_set_name = aws_ses_receipt_rule_set.pilot.rule_set_name
  recipients    = [var.pilot_domain]
  enabled       = true
  scan_enabled  = true
  tls_policy    = "Require"
  s3_action {
    bucket_name = aws_s3_bucket.mail.bucket
    position    = 1
  }
  depends_on = [aws_s3_bucket_policy.mail]
}

resource "aws_ses_active_receipt_rule_set" "pilot" {
  provider      = aws.primary
  rule_set_name = aws_ses_receipt_rule_set.pilot.rule_set_name
}

resource "aws_sns_topic" "ses_feedback" {
  provider = aws.primary
  name     = local.feedback_topic
  tags = {
    "fbx-part" = "host"
  }
}

resource "aws_sns_topic_policy" "ses_feedback" {
  provider = aws.primary
  arn      = aws_sns_topic.ses_feedback.arn
  policy   = jsonencode(local.feedback_topic_policy)
}

resource "aws_ses_identity_notification_topic" "feedback" {
  for_each                 = toset(["Bounce", "Complaint"])
  provider                 = aws.primary
  identity                 = aws_ses_domain_identity.pilot.domain
  notification_type        = each.key
  topic_arn                = "arn:aws:sns:${var.primary_region}:${local.pilot_account}:${local.feedback_topic}"
  include_original_headers = false
  depends_on               = [aws_sns_topic_policy.ses_feedback]
}

resource "aws_cloudwatch_metric_alarm" "ses_feedback" {
  provider            = aws.primary
  alarm_name          = "fbx-pilot-ses-feedback"
  alarm_description   = "SES reported a bounce or a complaint for mail from the pilot"
  namespace           = "AWS/SNS"
  metric_name         = "NumberOfMessagesPublished"
  dimensions          = { TopicName = local.feedback_topic }
  statistic           = "Sum"
  period              = 300
  evaluation_periods  = 1
  threshold           = 1
  comparison_operator = "GreaterThanOrEqualToThreshold"
  treat_missing_data  = "notBreaching"
  alarm_actions       = [local.alerts_topic_arn]
  depends_on          = [aws_sns_topic_policy.alerts, aws_sns_topic.ses_feedback]
  tags = {
    "fbx-part" = "host"
  }
}

resource "aws_iam_user" "ses_smtp" {
  provider = aws.primary
  name     = "fbx-pilot-ses-smtp"
  tags = {
    "fbx-part" = "host"
    Name       = "fbx-pilot-ses-smtp"
  }
}

resource "aws_iam_user_policy" "ses_smtp" {
  provider = aws.primary
  name     = "fbx-pilot-ses-smtp-send"
  user     = aws_iam_user.ses_smtp.name
  policy   = jsonencode(local.ses_smtp_policy)
}
