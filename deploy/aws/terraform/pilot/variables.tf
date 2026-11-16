variable "aws_account_id" {
  type = string
  validation {
    condition     = can(regex("^[0-9]{12}$", var.aws_account_id))
    error_message = "aws_account_id is twelve decimal digits."
  }
}

variable "operator_cidr" {
  type = string
  validation {
    condition     = can(cidrhost(var.operator_cidr, 0)) && endswith(var.operator_cidr, "/32")
    error_message = "operator_cidr is one IPv4 address as a /32."
  }
}

variable "ssh_public_key" {
  type = string
}

variable "exchange_ami" {
  type = string
}

variable "verifier_ami" {
  type    = string
  default = null
  validation {
    condition     = !var.verifier_host || var.verifier_ami != null
    error_message = "verifier_ami is required when verifier_host is true."
  }
}

variable "exchange_instance_type" {
  type    = string
  default = "t3.small"
}

variable "verifier_instance_type" {
  type    = string
  default = "t4g.small"
}

variable "primary_region" {
  type    = string
  default = "us-east-1"
}

variable "backup_region" {
  type    = string
  default = "us-west-2"
  validation {
    condition     = var.backup_region != var.primary_region
    error_message = "backup_region must differ from primary_region."
  }
}

variable "primary_bucket" {
  type    = string
  default = "fbx-pilot-records-primary"
}

variable "backup_bucket" {
  type    = string
  default = "fbx-pilot-records-backup"
  validation {
    condition     = var.backup_bucket != var.primary_bucket
    error_message = "backup_bucket must differ from primary_bucket."
  }
}

variable "alert_email" {
  type = string
  validation {
    condition     = can(regex("^[^@[:space:]]+@[^@[:space:]]+\\.[^@[:space:]]+$", var.alert_email))
    error_message = "alert_email is the owner's paging address; supply it in a tfvars file outside the repository."
  }
}

variable "budget_usd" {
  type = string
  validation {
    condition     = can(tonumber(var.budget_usd)) && try(tonumber(var.budget_usd) > 0, false)
    error_message = "budget_usd is the owner's approved monthly AWS spend in USD, above zero."
  }
}

variable "verifier_host" {
  type    = bool
  default = false
}
