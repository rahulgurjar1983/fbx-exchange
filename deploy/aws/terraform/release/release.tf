locals {
  mail_arn = "arn:aws:s3:::fbx-pilot-mail-688090942172-us-east-1-an"

  release_trust = {
    Version = "2012-10-17"
    Statement = [
      {
        Effect    = "Allow"
        Action    = "sts:AssumeRoleWithWebIdentity"
        Principal = { Federated = "arn:aws:iam::${local.account}:oidc-provider/${local.issuer}" }
        Condition = {
          StringEquals = {
            "${local.issuer}:aud"           = "sts.amazonaws.com"
            "${local.issuer}:sub"           = "${local.subject}:environment:pilot"
            "${local.issuer}:repository_id" = local.repository
            "${local.issuer}:environment"   = "pilot"
            "${local.issuer}:ref"           = "refs/heads/main"
            "${local.issuer}:workflow"      = "deploy-pilot"
          }
        }
      },
    ]
  }

  release_statements = [
    {
      Sid      = "FindTheHost"
      Effect   = "Allow"
      Action   = ["cloudwatch:DescribeAlarms", "ec2:DescribeInstanceConnectEndpoints", "ec2:DescribeInstances"]
      Resource = ["*"]
    },
    {
      Sid      = "ReadInputsAndState"
      Effect   = "Allow"
      Action   = ["s3:GetObject"]
      Resource = ["${local.bucket_arn}/inputs/*", "${local.bucket_arn}/state/*"]
    },
    {
      Sid      = "KeepState"
      Effect   = "Allow"
      Action   = ["s3:AbortMultipartUpload", "s3:PutObject"]
      Resource = ["${local.bucket_arn}/state/*"]
    },
    {
      Sid      = "ReadTheSmokesMail"
      Effect   = "Allow"
      Action   = ["s3:GetObject", "s3:ListBucket"]
      Resource = [local.mail_arn, "${local.mail_arn}/*"]
    },
    {
      Sid      = "TellTheOwner"
      Effect   = "Allow"
      Action   = ["sns:Publish"]
      Resource = ["arn:aws:sns:${local.region}:${local.account}:fbx-pilot-alerts"]
    },
  ]

  tunnel_statement = {
    Sid      = "ReachTheHostsSsh"
    Effect   = "Allow"
    Action   = ["ec2-instance-connect:OpenTunnel"]
    Resource = [aws_ec2_instance_connect_endpoint.release.arn]
    Condition = {
      NumericEquals = { "ec2-instance-connect:remotePort" = "22" }
      IpAddress     = { "ec2-instance-connect:privateIpAddress" = "${data.aws_instance.exchange.private_ip}/32" }
    }
  }
}

data "aws_instance" "exchange" {
  filter {
    name   = "tag:Name"
    values = ["fbx-pilot-exchange"]
  }
  filter {
    name   = "instance-state-name"
    values = ["running"]
  }
}

data "aws_security_group" "exchange" {
  name = "fbx-pilot-exchange"
}

resource "aws_iam_role" "release" {
  name                 = "fbx-pilot-release"
  assume_role_policy   = jsonencode(local.release_trust)
  max_session_duration = 3600
  tags = {
    Name = "fbx-pilot-release"
  }
  depends_on = [aws_iam_openid_connect_provider.github]
}

resource "aws_iam_role_policy" "release" {
  name   = "fbx-pilot-release"
  role   = aws_iam_role.release.name
  policy = jsonencode({ Version = "2012-10-17", Statement = concat(local.images_statements, local.release_statements) })
}

resource "aws_iam_role_policy" "tunnel" {
  name   = "fbx-pilot-release-tunnel"
  role   = aws_iam_role.release.name
  policy = jsonencode({ Version = "2012-10-17", Statement = [local.tunnel_statement] })
}

resource "aws_security_group" "release" {
  name        = "fbx-pilot-release"
  description = "fbx pilot release: the Instance Connect Endpoint through which a GitHub release reaches the exchange host"
  vpc_id      = data.aws_security_group.exchange.vpc_id
}

resource "aws_vpc_security_group_egress_rule" "release_ssh" {
  security_group_id            = aws_security_group.release.id
  ip_protocol                  = "tcp"
  from_port                    = 22
  to_port                      = 22
  referenced_security_group_id = data.aws_security_group.exchange.id
}

resource "aws_vpc_security_group_ingress_rule" "exchange_release_ssh" {
  security_group_id            = data.aws_security_group.exchange.id
  ip_protocol                  = "tcp"
  from_port                    = 22
  to_port                      = 22
  referenced_security_group_id = aws_security_group.release.id
}

resource "aws_ec2_instance_connect_endpoint" "release" {
  subnet_id          = data.aws_instance.exchange.subnet_id
  security_group_ids = [aws_security_group.release.id]
  preserve_client_ip = false
  tags = {
    Name = "fbx-pilot-release"
  }
}

output "release_role_arn" {
  value = aws_iam_role.release.arn
}
