variable "ssh_public_key" {
  type = string
  validation {
    condition     = startswith(var.ssh_public_key, "ssh-ed25519 ")
    error_message = "ssh_public_key is the operator's Ed25519 public key for SSH over Session Manager."
  }
}

variable "wallet_birth_height" {
  type    = number
  default = null
  validation {
    condition     = var.wallet_birth_height == null || try(var.wallet_birth_height > 4320 && floor(var.wallet_birth_height) == var.wallet_birth_height, false)
    error_message = "wallet_birth_height is the testnet4 block height deploy/pilot-cert/evidence/testnet4-wallet.json recorded at createwallet, a whole number above 4320."
  }
}

variable "cert_custody_ami" {
  type    = string
  default = "ami-08b275ac6cc5dbefb"
}

variable "custody_service" {
  type    = bool
  default = false
}
