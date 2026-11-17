data "aws_caller_identity" "current" {
  lifecycle {
    postcondition {
      condition     = self.account_id == "688090942172"
      error_message = "these credentials are not the pilot account's, 688090942172."
    }
  }
}

resource "aws_vpc" "pilot" {
  cidr_block           = "10.81.0.0/16"
  enable_dns_support   = true
  enable_dns_hostnames = true
  tags = {
    Name = "fbx-pilot"
  }
}

resource "aws_default_security_group" "pilot" {
  vpc_id  = aws_vpc.pilot.id
  ingress = []
  egress  = []
  tags = {
    Name = "fbx-pilot-default-unused"
  }
}

resource "aws_internet_gateway" "pilot" {
  vpc_id = aws_vpc.pilot.id
  tags = {
    Name = "fbx-pilot"
  }
}

resource "aws_subnet" "public" {
  vpc_id                  = aws_vpc.pilot.id
  cidr_block              = "10.81.0.0/24"
  availability_zone       = var.availability_zone
  map_public_ip_on_launch = false
  tags = {
    Name = "fbx-pilot-public"
  }
}

resource "aws_subnet" "private" {
  vpc_id                  = aws_vpc.pilot.id
  cidr_block              = "10.81.1.0/24"
  availability_zone       = var.availability_zone
  map_public_ip_on_launch = false
  tags = {
    Name = "fbx-pilot-private"
  }
}

resource "aws_eip" "nat" {
  domain = "vpc"
  tags = {
    Name = "fbx-pilot-nat"
  }
}

resource "aws_nat_gateway" "pilot" {
  allocation_id = aws_eip.nat.id
  subnet_id     = aws_subnet.public.id
  tags = {
    Name = "fbx-pilot"
  }
  depends_on = [aws_internet_gateway.pilot]
}

resource "aws_route_table" "public" {
  vpc_id = aws_vpc.pilot.id
  route {
    cidr_block = "0.0.0.0/0"
    gateway_id = aws_internet_gateway.pilot.id
  }
  tags = {
    Name = "fbx-pilot-public"
  }
}

resource "aws_route_table" "private" {
  vpc_id = aws_vpc.pilot.id
  route {
    cidr_block     = "0.0.0.0/0"
    nat_gateway_id = aws_nat_gateway.pilot.id
  }
  tags = {
    Name = "fbx-pilot-private"
  }
}

resource "aws_route_table_association" "public" {
  subnet_id      = aws_subnet.public.id
  route_table_id = aws_route_table.public.id
}

resource "aws_route_table_association" "private" {
  subnet_id      = aws_subnet.private.id
  route_table_id = aws_route_table.private.id
}
