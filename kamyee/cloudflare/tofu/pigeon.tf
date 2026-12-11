locals {
  chat_hosts = ["chat.${local.domain}"]
  chat_paths = ["api", "paseo-ws", "ops"]
}

resource "cloudflare_zero_trust_tunnel_cloudflared" "pigeon" {
  account_id = local.account
  name       = "kamyee-chat-pigeon"
  config_src = "cloudflare"
}

resource "cloudflare_zero_trust_tunnel_cloudflared_config" "pigeon" {
  account_id = local.account
  tunnel_id  = cloudflare_zero_trust_tunnel_cloudflared.pigeon.id
  config = {
    ingress = concat(flatten([for h in local.chat_hosts : [
      {
        hostname       = h
        path           = "^/(${join("|", local.chat_paths)})(/.*)?$"
        service        = "http://pigeon.kamyee-chat.svc.cluster.local:80"
        origin_request = { access = { required = true, team_name = local.team, aud_tag = [cloudflare_zero_trust_access_application.chat.aud] } }
      },
      { hostname = h, service = "http://pigeon.kamyee-chat.svc.cluster.local:80" },
      ]]), [
      {
        hostname       = local.drive_host
        service        = "http://drive.kamyee-chat.svc.cluster.local:80"
        origin_request = { access = { required = true, team_name = local.team, aud_tag = [cloudflare_zero_trust_access_application.drive.aud] } }
      },
    ], [{ service = "http_status:404" }])
  }
}

resource "cloudflare_dns_record" "chat" {
  zone_id = local.zone
  name    = "chat.${local.domain}"
  type    = "CNAME"
  content = "${cloudflare_zero_trust_tunnel_cloudflared.pigeon.id}.cfargotunnel.com"
  proxied = true
  ttl     = 1
  comment = "Kam Yee Chat (Access on /api, /paseo-ws, /ops): tunnel kamyee-chat-pigeon"
}

data "cloudflare_zero_trust_tunnel_cloudflared_token" "pigeon" {
  account_id = local.account
  tunnel_id  = cloudflare_zero_trust_tunnel_cloudflared.pigeon.id
}

output "tunnel_token_pigeon" {
  value     = data.cloudflare_zero_trust_tunnel_cloudflared_token.pigeon.token
  sensitive = true
}
