mock_provider "aws" {
  alias = "primary"
  override_data {
    target = data.aws_caller_identity.current
    values = {
      account_id = "111122223333"
    }
  }
  mock_resource "aws_sns_topic" {
    defaults = {
      arn = "arn:aws:sns:us-east-1:111122223333:fbx-production-alerts"
    }
  }
  mock_resource "aws_kms_key" {
    defaults = {
      arn = "arn:aws:kms:us-east-1:111122223333:key/00000000-0000-0000-0000-000000000001"
    }
  }
}

mock_provider "aws" {
  alias = "backup"
  mock_resource "aws_sns_topic" {
    defaults = {
      arn = "arn:aws:sns:us-west-2:111122223333:fbx-production-alerts-backup-region"
    }
  }
  mock_resource "aws_kms_key" {
    defaults = {
      arn = "arn:aws:kms:us-west-2:111122223333:key/00000000-0000-0000-0000-000000000002"
    }
  }
}

variables {
  production_account = "111122223333"
  operator_cidr      = "203.0.113.7/32"
  ssh_public_key     = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIEexampleexampleexampleexampleexampleexample test"
  exchange_ami       = "ami-0123456789abcdef0"
  budget_email       = "budget@example.invalid"
  alert_subscription = null
  budget_usd         = "80"
  production_domain  = "exchange.example.test"
}

run "production_is_applied" {
  command = apply
}

run "an_ami_change_keeps_the_exchange_host" {
  command = plan
  variables {
    exchange_ami = "ami-0aaaaaaaaaaaaaaaa"
  }
  assert {
    condition     = aws_instance.exchange.ami == "ami-0123456789abcdef0"
    error_message = "a new exchange AMI replaces the production exchange host and its journal disk."
  }
}
