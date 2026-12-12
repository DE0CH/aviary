//! `vault-secret`: standalone stateless client for fetching sealed secrets from an external vault.

fn main() {
    let args: Vec<String> = std::env::args().collect();
    std::process::exit(vault_secret::cli(&args[1..]));
}
