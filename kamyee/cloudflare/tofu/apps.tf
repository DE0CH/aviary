resource "cloudflare_zero_trust_access_application" "apps" {
  account_id                 = local.account
  name                       = "Kam Yee Chat apps"
  domain                     = "chat.${local.domain}/apps"
  destinations               = [{ type = "public", uri = "chat.${local.domain}/apps" }]
  type                       = local.app_common.type
  session_duration           = local.app_common.session_duration
  http_only_cookie_attribute = local.app_common.http_only_cookie_attribute
  auto_redirect_to_identity  = local.app_common.auto_redirect_to_identity
  app_launcher_visible       = false
  allowed_idps               = local.idps
  policies                   = [{ id = cloudflare_zero_trust_access_policy.users.id, precedence = 1 }]
}

resource "cloudflare_workers_route" "apps" {
  zone_id = local.zone
  pattern = "chat.${local.domain}/apps/*"
  script  = "kamyee-chat-apps"
}
