mock_provider "aws" {
  mock_resource "aws_sns_topic" {
    defaults = {
      arn = "arn:aws:sns:us-east-1:688090942172:fbx-pilot-node-alarms"
    }
  }
  mock_resource "aws_cloudwatch_log_group" {
    defaults = {
      arn = "arn:aws:logs:us-east-1:688090942172:log-group:fbx-pilot-node-measure"
    }
  }
  override_data {
    target = data.aws_caller_identity.current
    values = {
      account_id = "688090942172"
    }
  }
}

variables {
  ssh_public_key = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIEexampleexampleexampleexampleexampleexample test"
  alert_email    = "alerts@example.invalid"
  budget_usd     = "150"
}

run "the_pilot_node_is_applied" {
  command = apply
}

run "an_ami_change_keeps_the_custody_instance" {
  command = plan
  variables {
    custody_ami = "ami-0aaaaaaaaaaaaaaaa"
  }
  assert {
    condition     = aws_instance.custody.ami == "ami-08b275ac6cc5dbefb"
    error_message = "a new AMI replaces the custody instance."
  }
}
