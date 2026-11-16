mock_provider "aws" {
  alias = "primary"
  mock_resource "aws_sns_topic" {
    defaults = {
      arn = "arn:aws:sns:us-east-1:123456789012:fbx-pilot-alerts"
    }
  }
}

mock_provider "aws" {
  alias = "backup"
}

variables {
  aws_account_id = "123456789012"
  operator_cidr  = "203.0.113.7/32"
  ssh_public_key = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIEexampleexampleexampleexampleexampleexample test"
  exchange_ami   = "ami-0123456789abcdef0"
  verifier_ami   = "ami-0fedcba9876543210"
  alert_email    = "alerts@example.invalid"
  budget_usd     = "60"
}

run "the_pilot_is_applied" {
  command = apply
}

run "an_ami_change_keeps_the_exchange_host" {
  command = plan
  variables {
    exchange_ami = "ami-0aaaaaaaaaaaaaaaa"
  }
  assert {
    condition     = aws_instance.exchange.ami == "ami-0123456789abcdef0"
    error_message = "a new exchange AMI replaces the exchange host and its journal disk."
  }
}
