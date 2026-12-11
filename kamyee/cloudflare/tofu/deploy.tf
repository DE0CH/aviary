resource "cloudflare_zero_trust_tunnel_cloudflared" "kamyee_deploy" {
  account_id = local.account
  name       = "kamyee-deploy"
  config_src = "cloudflare"
}

resource "cloudflare_zero_trust_tunnel_cloudflared_config" "kamyee_deploy" {
  account_id = local.account
  tunnel_id  = cloudflare_zero_trust_tunnel_cloudflared.kamyee_deploy.id
  config = {
    ingress = [
      { hostname = "k8s-deploy.${local.domain}", service = "tcp://kubernetes.default.svc.cluster.local:443" },
      { hostname = "jump.${local.domain}", service = "tcp://10.0.0.30:22" },
      { service = "http_status:404" },
    ]
  }
}

data "cloudflare_zero_trust_tunnel_cloudflared_token" "kamyee_deploy" {
  account_id = local.account
  tunnel_id  = cloudflare_zero_trust_tunnel_cloudflared.kamyee_deploy.id
}

resource "cloudflare_dns_record" "k8s_deploy" {
  zone_id = local.zone
  name    = "k8s-deploy.${local.domain}"
  type    = "CNAME"
  content = "${cloudflare_zero_trust_tunnel_cloudflared.kamyee_deploy.id}.cfargotunnel.com"
  proxied = true
  ttl     = 1
  comment = "kamyee-talos k8s API for deploy workflows (tunnel kamyee-deploy, Access service token only)"
}

resource "cloudflare_zero_trust_access_service_token" "kamyee_deploy_gha" {
  account_id = local.account
  name       = "kamyee-deploy (GitHub Actions)"
  duration   = "forever"
}

resource "cloudflare_zero_trust_access_policy" "kamyee_deploy_gha" {
  account_id = local.account
  name       = "Kam Yee deploy API clients"
  decision   = "non_identity"
  include    = [{ service_token = { token_id = cloudflare_zero_trust_access_service_token.kamyee_deploy_gha.id } }]
}

resource "cloudflare_zero_trust_access_application" "kamyee_deploy" {
  account_id           = local.account
  name                 = "Kam Yee deploy API"
  domain               = "k8s-deploy.${local.domain}"
  destinations         = [{ type = "public", uri = "k8s-deploy.${local.domain}" }]
  type                 = "self_hosted"
  session_duration     = "1h"
  app_launcher_visible = false
  policies             = [{ id = cloudflare_zero_trust_access_policy.kamyee_deploy_gha.id, precedence = 1 }]
}

resource "cloudflare_dns_record" "jump" {
  zone_id = local.zone
  name    = "jump.${local.domain}"
  type    = "CNAME"
  content = "${cloudflare_zero_trust_tunnel_cloudflared.kamyee_deploy.id}.cfargotunnel.com"
  proxied = true
  ttl     = 1
  comment = "kamyee-nat1 SSH jump host to kamyee-talos (tunnel kamyee-deploy, Access service token only)"
}

resource "cloudflare_zero_trust_access_application" "jump" {
  account_id           = local.account
  name                 = "Kam Yee jump host"
  domain               = "jump.${local.domain}"
  destinations         = [{ type = "public", uri = "jump.${local.domain}" }]
  type                 = "self_hosted"
  session_duration     = "1h"
  app_launcher_visible = false
  policies             = [{ id = cloudflare_zero_trust_access_policy.kamyee_deploy_gha.id, precedence = 1 }]
}

output "kamyee_deploy_tunnel_token" {
  value     = data.cloudflare_zero_trust_tunnel_cloudflared_token.kamyee_deploy.token
  sensitive = true
}
output "kamyee_deploy_access_client_id" {
  value     = cloudflare_zero_trust_access_service_token.kamyee_deploy_gha.client_id
  sensitive = true
}
output "kamyee_deploy_access_client_secret" {
  value     = cloudflare_zero_trust_access_service_token.kamyee_deploy_gha.client_secret
  sensitive = true
}
