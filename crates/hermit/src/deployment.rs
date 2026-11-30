//! H1 `GET /v1/deployment` (hermit 3.3): served from memory (`hermit.json`), never touches Postgres.

use hermit_api::deployment::{AccessApp, Conversations, Deployment, Product, SignIn};

use crate::config::Config;

/// The deployment facts of the configuration.
#[must_use]
pub fn of(cfg: &Config) -> Deployment {
    let f = &cfg.file;
    Deployment {
        product: Product {
            name: f.product.name.clone(),
            locale: f.product.locale.clone(),
        },
        sign_in: SignIn {
            access: f
                .sign_in
                .access
                .iter()
                .map(|a| AccessApp {
                    team_domain: a.team_domain.clone(),
                    audience: a.audience.clone(),
                })
                .collect(),
            app_scheme: f.sign_in.app_scheme.clone(),
        },
        // YYC's staff start their own conversations, and pick each one's model and thinking level in the composer's
        // menu (Deyao, 2026-11-12)
        conversations: Conversations {
            people_pick_model: true,
            people_delete: true,
            ..Conversations::default()
        },
        // what hermit.json turns on (the question and wait cards: YYC AI's go, Deyao 2026-11-20)
        features: hermit_api::deployment::Features {
            person_cards: f.features.person_cards,
            projects: f.features.projects,
        },
    }
}
