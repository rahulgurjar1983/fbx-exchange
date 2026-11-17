variable "ssh_public_key" {
  type = string
  validation {
    condition     = startswith(var.ssh_public_key, "ssh-ed25519 ")
    error_message = "ssh_public_key is the operator's Ed25519 public key for SSH over Session Manager."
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

variable "wallet_birth_height" {
  type    = number
  default = null
  validation {
    condition     = var.wallet_birth_height == null || try(var.wallet_birth_height > 4320 && floor(var.wallet_birth_height) == var.wallet_birth_height, false)
    error_message = "wallet_birth_height is the block height the ceremony recorded at createwallet, a whole number above 4320."
  }
}

variable "custody_ami" {
  type    = string
  default = "ami-08b275ac6cc5dbefb"
}

variable "availability_zone" {
  type    = string
  default = "us-east-1a"
}
