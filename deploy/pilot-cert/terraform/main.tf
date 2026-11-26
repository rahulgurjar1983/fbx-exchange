locals {
  pilot_account      = "688090942172"
  region             = "us-east-1"
  exchange_subnet_id = "subnet-037f5520da25bd279"
  exchange_zone      = "us-east-1d"
  custody_port       = 9443
  passphrase_name    = "/fbx-pilot/cert/testnet4-wallet-passphrase"
  passphrase_arn     = "arn:aws:ssm:${local.region}:${local.pilot_account}:parameter${local.passphrase_name}"
  cert_namespace     = "fbx-pilot/cert"
  node_mount         = "/srv/bitcoin-testnet4"
}

data "aws_caller_identity" "current" {
  lifecycle {
    postcondition {
      condition     = self.account_id == local.pilot_account
      error_message = "these credentials are not the pilot account's, 688090942172."
    }
  }
}

data "aws_subnet" "exchange" {
  id = local.exchange_subnet_id
  lifecycle {
    postcondition {
      condition     = self.availability_zone == local.exchange_zone
      error_message = "the exchange host's subnet is not in us-east-1d."
    }
  }
}

data "aws_security_group" "exchange" {
  name   = "fbx-pilot-exchange"
  vpc_id = data.aws_subnet.exchange.vpc_id
}

data "aws_sns_topic" "alarms" {
  name = "fbx-pilot-node-alarms"
}

resource "aws_security_group" "cert_custody" {
  name        = "fbx-pilot-cert-custody"
  description = "fbx pilot certification custody instance: nothing inbound; outbound to peers, AWS and the exchange"
  vpc_id      = data.aws_subnet.exchange.vpc_id
  ingress     = []
  egress {
    description = "outbound to everything"
    from_port   = 0
    to_port     = 0
    protocol    = "-1"
    cidr_blocks = ["0.0.0.0/0"]
  }
  tags = {
    Name = "fbx-pilot-cert-custody"
  }
}

resource "aws_vpc_security_group_ingress_rule" "exchange_custody" {
  security_group_id            = data.aws_security_group.exchange.id
  description                  = "the certification custody service to the custody listener of the exchange"
  ip_protocol                  = "tcp"
  from_port                    = local.custody_port
  to_port                      = local.custody_port
  referenced_security_group_id = aws_security_group.cert_custody.id
  tags = {
    Name = "fbx-pilot-cert-custody-to-exchange"
  }
}

resource "aws_iam_role" "cert_custody" {
  name = "fbx-pilot-cert-custody"
  assume_role_policy = jsonencode({
    Version = "2012-10-17"
    Statement = [
      {
        Effect    = "Allow"
        Action    = "sts:AssumeRole"
        Principal = { Service = "ec2.amazonaws.com" }
      },
    ]
  })
}

resource "aws_iam_role_policy_attachment" "session_manager" {
  role       = aws_iam_role.cert_custody.name
  policy_arn = "arn:aws:iam::aws:policy/AmazonSSMManagedInstanceCore"
}

resource "aws_iam_role_policy" "cert_custody" {
  name = "fbx-pilot-cert-custody"
  role = aws_iam_role.cert_custody.id
  policy = jsonencode({
    Version = "2012-10-17"
    Statement = [
      {
        Sid      = "EcrToken"
        Effect   = "Allow"
        Action   = "ecr:GetAuthorizationToken"
        Resource = "*"
      },
      {
        Sid      = "PullTheCustodyImage"
        Effect   = "Allow"
        Action   = ["ecr:BatchGetImage", "ecr:GetDownloadUrlForLayer", "ecr:BatchCheckLayerAvailability"]
        Resource = [aws_ecr_repository.custody.arn]
      },
      {
        Sid      = "ReadTheWalletPassphrase"
        Effect   = "Allow"
        Action   = "ssm:GetParameter"
        Resource = [local.passphrase_arn]
      },
      {
        Sid         = "NoOtherParameter"
        Effect      = "Deny"
        Action      = ["ssm:GetParameter", "ssm:GetParameters", "ssm:GetParametersByPath", "ssm:GetParameterHistory"]
        NotResource = [local.passphrase_arn]
      },
      {
        Sid      = "NoParameterList"
        Effect   = "Deny"
        Action   = "ssm:DescribeParameters"
        Resource = "*"
      },
      {
        Sid      = "CertLogs"
        Effect   = "Allow"
        Action   = ["logs:CreateLogStream", "logs:PutLogEvents", "logs:DescribeLogStreams"]
        Resource = ["${aws_cloudwatch_log_group.measure.arn}:*", "${aws_cloudwatch_log_group.service.arn}:*"]
      },
      {
        Sid       = "CertMetrics"
        Effect    = "Allow"
        Action    = "cloudwatch:PutMetricData"
        Resource  = "*"
        Condition = { StringEquals = { "cloudwatch:namespace" = local.cert_namespace } }
      },
    ]
  })
}

resource "aws_iam_instance_profile" "cert_custody" {
  name = "fbx-pilot-cert-custody"
  role = aws_iam_role.cert_custody.name
}

resource "aws_key_pair" "cert_custody" {
  key_name   = "fbx-pilot-cert-custody"
  public_key = var.ssh_public_key
}

resource "aws_instance" "cert_custody" {
  ami                         = var.cert_custody_ami
  instance_type               = "t3a.small"
  subnet_id                   = data.aws_subnet.exchange.id
  associate_public_ip_address = true
  vpc_security_group_ids      = [aws_security_group.cert_custody.id]
  iam_instance_profile        = aws_iam_instance_profile.cert_custody.name
  key_name                    = aws_key_pair.cert_custody.key_name

  credit_specification {
    cpu_credits = "standard"
  }

  metadata_options {
    http_endpoint               = "enabled"
    http_tokens                 = "required"
    http_put_response_hop_limit = 1
    instance_metadata_tags      = "disabled"
  }

  root_block_device {
    volume_type           = "gp3"
    volume_size           = 20
    encrypted             = true
    delete_on_termination = true
  }

  tags = {
    Name = "fbx-pilot-cert-custody"
  }

  lifecycle {
    ignore_changes = [ami]
  }
}

resource "aws_ebs_volume" "data" {
  availability_zone = data.aws_subnet.exchange.availability_zone
  type              = "gp3"
  size              = 60
  encrypted         = true
  tags = {
    Name = "fbx-pilot-cert-data"
  }
}

resource "aws_volume_attachment" "data" {
  device_name = "/dev/sdf"
  volume_id   = aws_ebs_volume.data.id
  instance_id = aws_instance.cert_custody.id
}

resource "aws_ecr_repository" "custody" {
  name                 = "fbx-custody"
  image_tag_mutability = "IMMUTABLE"
  force_delete         = false
  image_scanning_configuration {
    scan_on_push = true
  }
}
