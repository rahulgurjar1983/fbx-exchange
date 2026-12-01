mock_provider "aws" {
  alias = "primary"
  override_data {
    target = data.aws_caller_identity.current
    values = {
      account_id = "688090942172"
    }
  }
  mock_resource "aws_sns_topic" {
    defaults = {
      arn = "arn:aws:sns:us-east-1:688090942172:fbx-pilot-alerts"
    }
  }
  mock_resource "aws_ses_domain_dkim" {
    defaults = {
      dkim_tokens = ["dkimonetoken", "dkimtwotoken", "dkimthreetoken"]
    }
  }
  mock_resource "aws_eip" {
    defaults = {
      public_ip = "198.51.100.7"
    }
  }
}

mock_provider "aws" {
  alias = "backup"
}

variables {
  operator_cidr    = "203.0.113.7/32"
  ssh_public_key   = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIEexampleexampleexampleexampleexampleexample test"
  exchange_ami     = "ami-0123456789abcdef0"
  verifier_ami     = "ami-0fedcba9876543210"
  alert_email      = "alerts@example.invalid"
  budget_usd       = "60"
  phase            = "certification"
  tester_addresses = ["tester-a@example.test"]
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
