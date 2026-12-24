variable "production_account" {
  type = string
  validation {
    condition     = can(regex("^[0-9]{12}$", var.production_account))
    error_message = "production_account is the real-money instance's own twelve-digit AWS account ID."
  }
  validation {
    condition     = !contains(["688090942172", "361248982964"], var.production_account)
    error_message = "production_account may not be the pilot's account 688090942172 or the management account 361248982964: their credentials must never reach production."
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

variable "budget_email" {
  type      = string
  sensitive = true
  validation {
    condition     = can(regex("^[^@[:space:]]+@[^@[:space:]]+\\.[^@[:space:]]+$", var.budget_email))
    error_message = "budget_email is the address the monthly budget mails; supply it in production.tfvars.json outside the repository."
  }
}

variable "alert_subscription" {
  type = object({
    protocol = string
    endpoint = string
  })
  nullable  = true
  sensitive = true
  validation {
    condition     = var.alert_subscription == null || try(contains(["https", "sqs", "lambda"], var.alert_subscription.protocol) && length(var.alert_subscription.endpoint) > 0, false)
    error_message = "alert_subscription is null until slice 28 sets the agent's endpoint, then one https, sqs or lambda endpoint; email is refused, so the owner is never the first page."
  }
}

variable "alarms_armed" {
  type    = bool
  default = false
}

variable "budget_usd" {
  type = string
  validation {
    condition     = can(tonumber(var.budget_usd)) && try(tonumber(var.budget_usd) > 0, false)
    error_message = "budget_usd is the owner's approved monthly AWS spend for production records in USD, above zero."
  }
}

variable "verifier_host" {
  type    = bool
  default = false
  validation {
    condition     = !var.verifier_host || (var.alarms_armed && var.alert_subscription != null)
    error_message = "verifier_host opens custody, so it needs alarms_armed true and alert_subscription set: custody never opens with the alarms silent (plan 1zp 3.10)."
  }
}

variable "production_domain" {
  type = string
  validation {
    condition     = can(regex("^([a-z0-9]([a-z0-9-]{0,61}[a-z0-9])?\\.)+[a-z]{2,63}$", var.production_domain))
    error_message = "production_domain is the production origin's host name, lower case, with no scheme or path."
  }
  validation {
    condition = !(
      var.production_domain == "pilot.fbatchex.com" || endswith(var.production_domain, ".pilot.fbatchex.com") ||
      var.production_domain == "cert.fbatchex.com" || endswith(var.production_domain, ".cert.fbatchex.com") ||
      startswith(var.production_domain, "stg-")
    )
    error_message = "production_domain may not be the pilot's origin, a name under it, the certification host or a staging name."
  }
}
