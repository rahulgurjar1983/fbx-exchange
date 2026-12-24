data "aws_vpc" "primary" {
  provider = aws.primary
  default  = true
}

data "aws_vpc" "backup" {
  count    = var.verifier_host ? 1 : 0
  provider = aws.backup
  default  = true
}

locals {
  exchange_metadata_hops = 2
  verifier_metadata_hops = 1

  disk_key_policy = jsonencode({
    Version = "2012-10-17"
    Statement = [
      {
        Sid       = "TheProductionAccountAdministersTheKey"
        Effect    = "Allow"
        Principal = { AWS = "arn:aws:iam::${local.account}:root" }
        Action    = "kms:*"
        Resource  = "*"
      },
      {
        Sid       = "NeverDeletedOrDisabled"
        Effect    = "Deny"
        Principal = "*"
        Action    = ["kms:ScheduleKeyDeletion", "kms:DisableKey"]
        Resource  = "*"
      },
      {
        Sid       = "DenyOtherAccounts"
        Effect    = "Deny"
        Principal = "*"
        Action    = "kms:*"
        Resource  = "*"
        Condition = local.other_accounts_denied
      },
    ]
  })
}

resource "aws_kms_key" "disk_primary" {
  provider                = aws.primary
  description             = "fbx-production exchange disk and its snapshots"
  enable_key_rotation     = true
  deletion_window_in_days = 30
  policy                  = local.disk_key_policy
  lifecycle {
    prevent_destroy = true
  }
}

resource "aws_kms_alias" "disk_primary" {
  provider      = aws.primary
  name          = "alias/fbx-production-disk"
  target_key_id = aws_kms_key.disk_primary.key_id
}

resource "aws_kms_key" "disk_backup" {
  provider                = aws.backup
  description             = "fbx-production verifier disk"
  enable_key_rotation     = true
  deletion_window_in_days = 30
  policy                  = local.disk_key_policy
  lifecycle {
    prevent_destroy = true
  }
}

resource "aws_kms_alias" "disk_backup" {
  provider      = aws.backup
  name          = "alias/fbx-production-disk"
  target_key_id = aws_kms_key.disk_backup.key_id
}

resource "aws_security_group" "exchange" {
  provider    = aws.primary
  name        = "fbx-production-exchange"
  description = "fbx production exchange: HTTPS and the ACME challenge to all, SSH from the operator"
  vpc_id      = data.aws_vpc.primary.id
}

resource "aws_vpc_security_group_ingress_rule" "exchange_http" {
  provider          = aws.primary
  security_group_id = aws_security_group.exchange.id
  ip_protocol       = "tcp"
  from_port         = 80
  to_port           = 80
  cidr_ipv4         = "0.0.0.0/0"
}

resource "aws_vpc_security_group_ingress_rule" "exchange_https" {
  provider          = aws.primary
  security_group_id = aws_security_group.exchange.id
  ip_protocol       = "tcp"
  from_port         = 443
  to_port           = 443
  cidr_ipv4         = "0.0.0.0/0"
}

resource "aws_vpc_security_group_ingress_rule" "exchange_ssh" {
  provider          = aws.primary
  security_group_id = aws_security_group.exchange.id
  ip_protocol       = "tcp"
  from_port         = 22
  to_port           = 22
  cidr_ipv4         = var.operator_cidr
}

resource "aws_vpc_security_group_egress_rule" "exchange_all" {
  provider          = aws.primary
  security_group_id = aws_security_group.exchange.id
  ip_protocol       = "-1"
  cidr_ipv4         = "0.0.0.0/0"
}

resource "aws_security_group" "verifier" {
  count       = var.verifier_host ? 1 : 0
  provider    = aws.backup
  name        = "fbx-production-verifier"
  description = "fbx production verifier: SSH from the operator alone"
  vpc_id      = data.aws_vpc.backup[0].id
}

resource "aws_vpc_security_group_ingress_rule" "verifier_ssh" {
  count             = var.verifier_host ? 1 : 0
  provider          = aws.backup
  security_group_id = aws_security_group.verifier[0].id
  ip_protocol       = "tcp"
  from_port         = 22
  to_port           = 22
  cidr_ipv4         = var.operator_cidr
}

resource "aws_vpc_security_group_egress_rule" "verifier_all" {
  count             = var.verifier_host ? 1 : 0
  provider          = aws.backup
  security_group_id = aws_security_group.verifier[0].id
  ip_protocol       = "-1"
  cidr_ipv4         = "0.0.0.0/0"
}

resource "aws_key_pair" "exchange" {
  provider   = aws.primary
  key_name   = "fbx-production-exchange-operator"
  public_key = var.ssh_public_key
}

resource "aws_key_pair" "verifier" {
  count      = var.verifier_host ? 1 : 0
  provider   = aws.backup
  key_name   = "fbx-production-verifier-operator"
  public_key = var.ssh_public_key
}

resource "aws_instance" "exchange" {
  provider                = aws.primary
  ami                     = var.exchange_ami
  instance_type           = var.exchange_instance_type
  key_name                = aws_key_pair.exchange.key_name
  vpc_security_group_ids  = [aws_security_group.exchange.id]
  iam_instance_profile    = aws_iam_instance_profile.writer.name
  disable_api_termination = true

  metadata_options {
    http_tokens                 = "required"
    http_put_response_hop_limit = local.exchange_metadata_hops
  }

  root_block_device {
    volume_type = "gp3"
    volume_size = 20
    encrypted   = true
    kms_key_id  = aws_kms_key.disk_primary.arn
    tags = {
      "fbx-backup" = "daily"
    }

    delete_on_termination = false
  }

  tags = {
    Name = "fbx-production-exchange"
  }

  lifecycle {
    prevent_destroy = true
    ignore_changes  = [ami]
  }
}

resource "aws_instance" "verifier" {
  count                  = var.verifier_host ? 1 : 0
  provider               = aws.backup
  ami                    = var.verifier_ami
  instance_type          = var.verifier_instance_type
  key_name               = aws_key_pair.verifier[0].key_name
  vpc_security_group_ids = [aws_security_group.verifier[0].id]
  iam_instance_profile   = aws_iam_instance_profile.verifier[0].name

  metadata_options {
    http_tokens                 = "required"
    http_put_response_hop_limit = local.verifier_metadata_hops
  }

  root_block_device {
    volume_type = "gp3"
    volume_size = 20
    encrypted   = true
    kms_key_id  = aws_kms_key.disk_backup.arn
  }

  tags = {
    Name = "fbx-production-verifier"
  }
}

resource "aws_eip" "exchange" {
  provider = aws.primary
  domain   = "vpc"
  instance = aws_instance.exchange.id
  lifecycle {
    prevent_destroy = true
  }
}

resource "aws_eip" "verifier" {
  count    = var.verifier_host ? 1 : 0
  provider = aws.backup
  domain   = "vpc"
  instance = aws_instance.verifier[0].id
}
