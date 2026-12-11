locals {
  drive_host = "drive.${local.domain}"
}

resource "cloudflare_zero_trust_access_application" "drive" {
  account_id                 = local.account
  name                       = "Kam Yee Drive"
  domain                     = local.drive_host
  type                       = local.app_common.type
  session_duration           = local.app_common.session_duration
  http_only_cookie_attribute = local.app_common.http_only_cookie_attribute
  auto_redirect_to_identity  = local.app_common.auto_redirect_to_identity
  app_launcher_visible       = true
  allowed_idps               = local.idps
  policies                   = [{ id = cloudflare_zero_trust_access_policy.users.id, precedence = 1 }]
}

resource "cloudflare_dns_record" "drive" {
  zone_id = local.zone
  name    = local.drive_host
  type    = "CNAME"
  content = "${cloudflare_zero_trust_tunnel_cloudflared.pigeon.id}.cfargotunnel.com"
  proxied = true
  ttl     = 1
  comment = "Kam Yee Drive (Access app Kam Yee Drive): tunnel kamyee-chat-pigeon"
}

resource "cloudflare_workers_route" "drive" {
  zone_id = local.zone
  pattern = "${local.drive_host}/*"
  script  = "kamyee-drive"
}
