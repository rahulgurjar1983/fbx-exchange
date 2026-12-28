mock_provider "aws" {
  override_data {
    target = data.aws_instance.exchange
    values = {
      private_ip = "172.31.0.9"
      subnet_id  = "subnet-0123456789abcdef0"
    }
  }
  override_data {
    target = data.aws_security_group.exchange
    values = {
      id     = "sg-0123456789abcdef0"
      vpc_id = "vpc-0123456789abcdef0"
    }
  }
}

run "the_release_role_trusts_the_pilot_environment_on_main_alone" {
  command = plan
  assert {
    condition = (
      length(jsondecode(aws_iam_role.release.assume_role_policy).Statement) == 1 &&
      jsondecode(aws_iam_role.release.assume_role_policy).Statement[0].Condition == {
        StringEquals = {
          "token.actions.githubusercontent.com:aud"           = "sts.amazonaws.com"
          "token.actions.githubusercontent.com:sub"           = "repo:rahulgurjar1983@298070718/fbx-exchange@1444750983:environment:pilot"
          "token.actions.githubusercontent.com:repository_id" = "1444750983"
          "token.actions.githubusercontent.com:environment"   = "pilot"
          "token.actions.githubusercontent.com:ref"           = "refs/heads/main"
          "token.actions.githubusercontent.com:workflow"      = "deploy-pilot"
        }
      }
    )
    error_message = "the release role can be taken by something else than deploy-pilot in environment pilot on main of repository 1444750983."
  }
}

run "the_release_role_touches_no_record_backup_state_or_iam" {
  command = plan
  assert {
    condition = (
      toset([for s in jsondecode(aws_iam_role_policy.release.policy).Statement : s.Sid if contains(s.Resource, "*")]) == toset(["RegistryLogin", "FindTheHost"]) &&
      !anytrue([for s in jsondecode(aws_iam_role_policy.release.policy).Statement : anytrue([for a in s.Action : can(regex("(Delete|iam:|sts:|kms:|dynamodb:|\\*)", a))])]) &&
      !anytrue([for s in jsondecode(aws_iam_role_policy.release.policy).Statement : anytrue([for r in s.Resource : can(regex("(records|backup|tfstate)", r))])])
    )
    error_message = "the release role can delete, reaches IAM, or names a records, backup or state bucket."
  }
  assert {
    condition = alltrue([
      for s in jsondecode(aws_iam_role_policy.release.policy).Statement :
      alltrue([for r in s.Resource : can(regex("/(state|cache)/\\*$", r))]) if contains(s.Action, "s3:PutObject")
    ])
    error_message = "the release role can write its own inputs."
  }
}

run "the_tunnel_reaches_the_exchange_hosts_ssh_alone" {
  command = apply
  assert {
    condition = (
      length(jsondecode(aws_iam_role_policy.tunnel.policy).Statement) == 1 &&
      jsondecode(aws_iam_role_policy.tunnel.policy).Statement[0].Resource == [aws_ec2_instance_connect_endpoint.release.arn] &&
      jsondecode(aws_iam_role_policy.tunnel.policy).Statement[0].Condition.NumericEquals == { "ec2-instance-connect:remotePort" = "22" } &&
      jsondecode(aws_iam_role_policy.tunnel.policy).Statement[0].Condition.IpAddress == { "ec2-instance-connect:privateIpAddress" = "172.31.0.9/32" }
    )
    error_message = "the tunnel reaches another host or port than the exchange host's SSH."
  }
  assert {
    condition = (
      aws_vpc_security_group_ingress_rule.exchange_release_ssh.security_group_id == "sg-0123456789abcdef0" &&
      aws_vpc_security_group_ingress_rule.exchange_release_ssh.referenced_security_group_id == aws_security_group.release.id &&
      aws_vpc_security_group_ingress_rule.exchange_release_ssh.cidr_ipv4 == null &&
      aws_vpc_security_group_ingress_rule.exchange_release_ssh.from_port == 22 && aws_vpc_security_group_ingress_rule.exchange_release_ssh.to_port == 22
    )
    error_message = "the exchange host opens SSH to more than the release endpoint."
  }
}
