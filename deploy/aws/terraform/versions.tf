terraform {
  required_version = ">= 1.9.0"
  required_providers {
    aws = {
      source  = "hashicorp/aws"
      version = "~> 6.0"
    }
  }
  backend "s3" {
    key            = "fbx-exchange/try-host.tfstate"
    region         = "ap-southeast-2"
    encrypt        = true
    dynamodb_table = "fbx-exchange-tflock"
  }
}

provider "aws" {
  region = "ap-southeast-2"
  default_tags {
    tags = {
      "fbx-env" = "try-host"
    }
  }
}
