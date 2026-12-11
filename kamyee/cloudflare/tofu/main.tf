# Kam Yee Chat's Cloudflare edge on Deyao's Cloudflare account (ee3b4deef856baf11e1a67b242438325),
# zone kamyeegroup.com (0eb1c5345461660e00d4d61bc90f6451). Does NOT touch the account's
# cloudflare_zero_trust_organization or IdPs (managed by DE0CH/deyao-ai).
terraform {
  required_version = ">= 1.10"
  required_providers {
    cloudflare = { source = "cloudflare/cloudflare", version = "5.28.1" }
  }
  backend "s3" {
    bucket                      = "deyao-tofu-state"
    key                         = "kamyee/cloudflare/terraform.tfstate"
    region                      = "auto"
    endpoints                   = { s3 = "https://ee3b4deef856baf11e1a67b242438325.r2.cloudflarestorage.com" }
    use_lockfile                = true
    use_path_style              = true
    skip_credentials_validation = true
    skip_region_validation      = true
    skip_requesting_account_id  = true
    skip_metadata_api_check     = true
    skip_s3_checksum            = true
  }
}

variable "cloudflare_api_token" {
  type      = string
  sensitive = true # Actions secret KAMYEE_CF_ACCESS_EDGE_TOKEN
}

# Kam Yee Chat's access catalogue, {"users": [...], "admins": [...]} (never in git).
variable "catalogue" {
  type      = string
  sensitive = true # Actions secret KAMYEE_CATALOGUE_JSON
}

provider "cloudflare" {
  api_token = var.cloudflare_api_token
}

locals {
  account = "ee3b4deef856baf11e1a67b242438325"
  zone    = "0eb1c5345461660e00d4d61bc90f6451" # kamyeegroup.com
  domain  = "kamyeegroup.com"
  team    = "de0ch" # de0ch.cloudflareaccess.com
  # Existing IdPs on Deyao's Cloudflare account: Email OTP + Google
  idps = [
    "83d5a573-7a44-4efb-a89f-f064a6fb7d61", # One-time PIN
    "8f7708e4-d7b2-4a36-b41d-b14083ff4982", # Google
  ]
}
