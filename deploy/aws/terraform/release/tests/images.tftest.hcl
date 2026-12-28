mock_provider "aws" {}

run "the_images_role_trusts_main_of_this_repository_alone" {
  command = plan
  assert {
    condition = (
      length(jsondecode(aws_iam_role.images.assume_role_policy).Statement) == 1 &&
      jsondecode(aws_iam_role.images.assume_role_policy).Statement[0].Action == "sts:AssumeRoleWithWebIdentity" &&
      jsondecode(aws_iam_role.images.assume_role_policy).Statement[0].Principal == { Federated = "arn:aws:iam::688090942172:oidc-provider/token.actions.githubusercontent.com" } &&
      jsondecode(aws_iam_role.images.assume_role_policy).Statement[0].Condition == {
        StringEquals = {
          "token.actions.githubusercontent.com:aud"           = "sts.amazonaws.com"
          "token.actions.githubusercontent.com:sub"           = "repo:rahulgurjar1983@298070718/fbx-exchange@1444750983:ref:refs/heads/main"
          "token.actions.githubusercontent.com:repository_id" = "1444750983"
          "token.actions.githubusercontent.com:ref"           = "refs/heads/main"
          "token.actions.githubusercontent.com:workflow"      = "pilot-images"
        }
      }
    )
    error_message = "the images role can be taken by something else than the pilot-images workflow on main of repository 1444750983."
  }
  assert {
    condition     = aws_iam_role.images.max_session_duration == 3600
    error_message = "a session of the images role can outlive an hour."
  }
}

run "the_images_role_writes_the_five_repositories_and_the_build_cache_alone" {
  command = plan
  assert {
    condition = (
      toset([for s in jsondecode(aws_iam_role_policy.images.policy).Statement : s.Sid]) == toset(["RegistryLogin", "Images", "ListTheReleaseBucket", "BuildCache"]) &&
      alltrue([for s in jsondecode(aws_iam_role_policy.images.policy).Statement : s.Effect == "Allow" && !contains(s.Action, "*") && (s.Sid == "RegistryLogin" || !contains(s.Resource, "*"))]) &&
      jsondecode(aws_iam_role_policy.images.policy).Statement[1].Resource == [for r in ["exchange", "minio", "chrony", "front", "postgres"] : "arn:aws:ecr:us-east-1:688090942172:repository/fbx-${r}"] &&
      jsondecode(aws_iam_role_policy.images.policy).Statement[3].Resource == ["arn:aws:s3:::fbx-pilot-release-688090942172-us-east-1-an/cache/*"]
    )
    error_message = "the images role holds more than the registry login, the five repositories and the build cache."
  }
  assert {
    condition     = !anytrue([for s in jsondecode(aws_iam_role_policy.images.policy).Statement : anytrue([for a in s.Action : can(regex("(Delete|iam:|ec2:|sts:|kms:)", a))])])
    error_message = "the images role can delete, or reaches IAM, EC2, STS or KMS."
  }
}

run "the_release_bucket_is_private" {
  command = plan
  assert {
    condition = (
      aws_s3_bucket_public_access_block.release.block_public_acls && aws_s3_bucket_public_access_block.release.ignore_public_acls &&
      aws_s3_bucket_public_access_block.release.block_public_policy && aws_s3_bucket_public_access_block.release.restrict_public_buckets &&
      jsondecode(aws_s3_bucket_policy.release.policy).Statement[0].Effect == "Deny" &&
      aws_s3_bucket_versioning.release.versioning_configuration[0].status == "Enabled"
    )
    error_message = "the release bucket is public, takes plain HTTP or keeps no versions."
  }
}

run "a_provider_the_account_already_holds_is_not_made_twice" {
  command = plan
  variables {
    make_provider = false
  }
  assert {
    condition     = length(aws_iam_openid_connect_provider.github) == 0
    error_message = "make_provider = false still makes the GitHub provider."
  }
}
