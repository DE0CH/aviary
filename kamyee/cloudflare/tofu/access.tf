locals {
  kamyee_users = jsondecode(var.catalogue).users
  app_common = {
    type                       = "self_hosted"
    session_duration           = "720h"
    http_only_cookie_attribute = true
    auto_redirect_to_identity  = false
  }
}

resource "cloudflare_zero_trust_access_policy" "users" {
  account_id = local.account
  name       = "Kam Yee users"
  decision   = "allow"
  include = concat(
    [for e in local.kamyee_users : { email = { email = e } } if !startswith(e, "@")],
    [for e in local.kamyee_users : { email_domain = { domain = trimprefix(e, "@") } } if startswith(e, "@")],
  )
}

resource "cloudflare_zero_trust_access_application" "chat" {
  account_id                 = local.account
  name                       = "Kam Yee Chat"
  domain                     = "chat.${local.domain}/api"
  destinations               = flatten([for h in local.chat_hosts : [for p in local.chat_paths : { type = "public", uri = "${h}/${p}" }]])
  type                       = local.app_common.type
  session_duration           = local.app_common.session_duration
  http_only_cookie_attribute = local.app_common.http_only_cookie_attribute
  auto_redirect_to_identity  = local.app_common.auto_redirect_to_identity
  app_launcher_visible       = false
  allowed_idps               = local.idps
  policies                   = [{ id = cloudflare_zero_trust_access_policy.users.id, precedence = 1 }]
}
