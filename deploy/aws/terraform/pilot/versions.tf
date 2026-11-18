terraform {
  required_version = "~> 1.9.8"
  required_providers {
    aws = {
      source  = "hashicorp/aws"
      version = "~> 6.0"
    }
  }
  backend "s3" {
    key            = "fbx-pilot/records.tfstate"
    region         = "us-east-1"
    encrypt        = true
    dynamodb_table = "fbx-pilot-tflock"
  }
}

provider "aws" {
  alias               = "primary"
  region              = var.primary_region
  allowed_account_ids = ["688090942172"]
  default_tags {
    tags = {
      "fbx-env"  = "pilot"
      "fbx-part" = "records"
    }
  }
}

provider "aws" {
  alias               = "backup"
  region              = var.backup_region
  allowed_account_ids = ["688090942172"]
  default_tags {
    tags = {
      "fbx-env"  = "pilot"
      "fbx-part" = "records"
    }
  }
}
