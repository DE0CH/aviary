output "aud" {
  value = {
    chat  = cloudflare_zero_trust_access_application.chat.aud
    drive = cloudflare_zero_trust_access_application.drive.aud
    apps  = cloudflare_zero_trust_access_application.apps.aud
  }
}
