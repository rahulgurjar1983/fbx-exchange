terraform {
  required_version = "~> 1.9.8"
  required_providers {
    aws = {
      source  = "hashicorp/aws"
      version = "~> 6.0"
    }
  }
  backend "s3" {
    key            = "fbx-pilot/cert-custody.tfstate"
    region         = "us-east-1"
    encrypt        = true
    dynamodb_table = "fbx-pilot-tflock"
  }
}

provider "aws" {
  region              = "us-east-1"
  allowed_account_ids = ["688090942172"]
  default_tags {
    tags = {
      "fbx-env"  = "pilot"
      "fbx-part" = "cert-custody"
    }
  }
}
