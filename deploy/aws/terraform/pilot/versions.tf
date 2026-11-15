terraform {
  required_version = ">= 1.9.0"
  required_providers {
    aws = {
      source  = "hashicorp/aws"
      version = "~> 6.0"
    }
  }
  backend "s3" {
    key            = "fbx-exchange/pilot.tfstate"
    region         = "ap-southeast-2"
    encrypt        = true
    dynamodb_table = "fbx-exchange-tflock"
  }
}

provider "aws" {
  alias  = "primary"
  region = var.primary_region
  default_tags {
    tags = {
      "fbx-env" = "pilot"
    }
  }
}

provider "aws" {
  alias  = "backup"
  region = var.backup_region
  default_tags {
    tags = {
      "fbx-env" = "pilot"
    }
  }
}
