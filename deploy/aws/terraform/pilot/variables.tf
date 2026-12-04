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
  default = "fbx-pilot-records-primary-688090942172-us-east-1-an"
  validation {
    condition     = endswith(var.primary_bucket, "-688090942172-${var.primary_region}-an")
    error_message = "primary_bucket is in the pilot account's regional namespace: <name>-688090942172-<primary_region>-an."
  }
}

variable "backup_bucket" {
  type    = string
  default = "fbx-pilot-records-backup-688090942172-us-west-2-an"
  validation {
    condition     = var.backup_bucket != var.primary_bucket
    error_message = "backup_bucket must differ from primary_bucket."
  }
  validation {
    condition     = endswith(var.backup_bucket, "-688090942172-${var.backup_region}-an")
    error_message = "backup_bucket is in the pilot account's regional namespace: <name>-688090942172-<backup_region>-an."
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

variable "phase" {
  type = string
  validation {
    condition     = contains(["certification", "production"], var.phase)
    error_message = "phase is certification or production; it has no default."
  }
}

variable "cert_ecr_pull" {
  type    = bool
  default = true
}

variable "pilot_domain" {
  type    = string
  default = "pilot.fbatchex.com"
}

variable "tester_addresses" {
  type = list(string)
  validation {
    condition     = alltrue([for a in var.tester_addresses : can(regex("^[^@[:space:]]+@[^@[:space:]]+\\.[^@[:space:]]+$", a))])
    error_message = "tester_addresses are the testers' addresses; supply them in a tfvars file outside the repository."
  }
}

variable "test_bucket" {
  type    = string
  default = "fbx-pilot-test-records-688090942172-us-east-1-an"
  validation {
    condition     = endswith(var.test_bucket, "-688090942172-${var.primary_region}-an")
    error_message = "test_bucket is in the pilot account's regional namespace: <name>-688090942172-<primary_region>-an."
  }
}

variable "mail_bucket" {
  type    = string
  default = "fbx-pilot-mail-688090942172-us-east-1-an"
  validation {
    condition     = endswith(var.mail_bucket, "-688090942172-${var.primary_region}-an")
    error_message = "mail_bucket is in the pilot account's regional namespace: <name>-688090942172-<primary_region>-an."
  }
}

variable "database_backup_bucket" {
  type    = string
  default = "fbx-pilot-database-backup-688090942172-us-west-2-an"
  validation {
    condition     = endswith(var.database_backup_bucket, "-688090942172-${var.backup_region}-an")
    error_message = "database_backup_bucket is in the pilot account's regional namespace in the backup region: <name>-688090942172-<backup_region>-an."
  }
}
