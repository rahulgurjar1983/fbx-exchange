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

variable "ami" {
  type    = string
  default = "ami-06158dc1b80859a74"
}

variable "zone" {
  type    = string
  default = "fbatchex.com"
}

variable "name" {
  type    = string
  default = "cert"
}

variable "budget_usd" {
  type    = string
  default = "30"
}
