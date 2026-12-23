terraform {
  required_version = "~> 1.9.8"
  required_providers {
    aws = {
      source  = "hashicorp/aws"
      version = "~> 6.0"
    }
  }
  backend "s3" {
    key            = "fbx-production/records.tfstate"
    region         = "us-east-1"
    encrypt        = true
    dynamodb_table = "fbx-production-tflock"
  }
}

provider "aws" {
  alias               = "primary"
  region              = var.primary_region
  allowed_account_ids = [var.production_account]
  default_tags {
    tags = {
      "fbx-env"  = "production"
      "fbx-part" = "records"
    }
  }
}

provider "aws" {
  alias               = "backup"
  region              = var.backup_region
  allowed_account_ids = [var.production_account]
  default_tags {
    tags = {
      "fbx-env"  = "production"
      "fbx-part" = "records"
    }
  }
}
