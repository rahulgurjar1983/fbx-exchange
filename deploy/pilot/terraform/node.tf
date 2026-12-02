locals {
  node_mount     = "/srv/bitcoin"
  node_namespace = "fbx-pilot/node"
}

resource "aws_security_group" "custody" {
  name        = "fbx-pilot-custody"
  description = "fbx pilot custody instance: nothing inbound; outbound to peers, AWS and providers"
  vpc_id      = aws_vpc.pilot.id
  ingress     = []
  egress {
    description = "outbound to everything"
    from_port   = 0
    to_port     = 0
    protocol    = "-1"
    cidr_blocks = ["0.0.0.0/0"]
  }
  tags = {
    Name = "fbx-pilot-custody"
  }
}

resource "aws_iam_role" "custody" {
  name = "fbx-pilot-custody"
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
  role       = aws_iam_role.custody.name
  policy_arn = "arn:aws:iam::aws:policy/AmazonSSMManagedInstanceCore"
}

resource "aws_iam_role_policy" "node_metrics" {
  name = "fbx-pilot-node-metrics"
  role = aws_iam_role.custody.id
  policy = jsonencode({
    Version = "2012-10-17"
    Statement = [
      {
        Sid       = "NodeMetrics"
        Effect    = "Allow"
        Action    = "cloudwatch:PutMetricData"
        Resource  = "*"
        Condition = { StringEquals = { "cloudwatch:namespace" = local.node_namespace } }
      },
      {
        Sid      = "MeasurementLog"
        Effect   = "Allow"
        Action   = ["logs:CreateLogStream", "logs:PutLogEvents", "logs:DescribeLogStreams"]
        Resource = ["${aws_cloudwatch_log_group.measure.arn}:*"]
      },
    ]
  })
}

resource "aws_iam_role_policy" "no_parameter_reads" {
  name = "fbx-pilot-node-no-parameter-reads"
  role = aws_iam_role.custody.id
  policy = jsonencode({
    Version = "2012-10-17"
    Statement = [
      {
        Sid      = "NoParameter"
        Effect   = "Deny"
        Action   = ["ssm:GetParameter", "ssm:GetParameters", "ssm:GetParametersByPath", "ssm:GetParameterHistory"]
        Resource = "*"
      },
      {
        Sid      = "NoParameterList"
        Effect   = "Deny"
        Action   = "ssm:DescribeParameters"
        Resource = "*"
      },
    ]
  })
}

resource "aws_iam_instance_profile" "custody" {
  name = "fbx-pilot-custody"
  role = aws_iam_role.custody.name
}

resource "aws_key_pair" "custody" {
  key_name   = "fbx-pilot-custody"
  public_key = var.ssh_public_key
}

resource "aws_instance" "custody" {
  ami                         = var.custody_ami
  instance_type               = "t3a.medium"
  subnet_id                   = aws_subnet.private.id
  associate_public_ip_address = false
  vpc_security_group_ids      = [aws_security_group.custody.id]
  iam_instance_profile        = aws_iam_instance_profile.custody.name
  key_name                    = aws_key_pair.custody.key_name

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
    Name = "fbx-pilot-custody"
  }

  lifecycle {
    ignore_changes = [ami]
  }

  depends_on = [aws_route_table_association.private]
}

resource "aws_ebs_volume" "node" {
  availability_zone = var.availability_zone
  type              = "gp3"
  size              = 300
  encrypted         = true
  tags = {
    Name = "fbx-pilot-node"
  }

  lifecycle {
    prevent_destroy = true
  }
}

resource "aws_volume_attachment" "node" {
  device_name = "/dev/sdf"
  volume_id   = aws_ebs_volume.node.id
  instance_id = aws_instance.custody.id
}
