//! M7, M8, M11.

use hermit_api::sandbox::PutSandboxRequest;
use magpie_api::Admitted;
use magpie_api::server::Ctx;
use magpie_api::turns::{AgentPermissionResponse, CancelResponse, SendRequest, SendResponse};
use uuid::Uuid;

use super::{Answer, answer};
use crate::app::Magpie;
use crate::conversations::Person;
use crate::legacy;
use crate::turns::driver::{self, Driver};
use crate::turns::{admission, cancel};

/// M7: admits the turn and starts its driver on this replica.
pub async fn send(app: &Magpie, ctx: Ctx, id: Uuid, body: SendRequest) -> Answer<Admitted<SendResponse>> {
    answer(
        async {
            let person = Person::from_ctx(&ctx)?;
            admission::validate(&body)?;
            // old asset paths (the legacy-path set, until A7): resolved to fresh copies before the transaction, but
            // not for a repeat, which admits nothing; their `unknown_upload` is counted where they resolve
            let mut req = body;
            if legacy::paths::has_legacy_path(&person, &req)
                && !admission::is_repeat(&app.pool, id, &req.client_message_id).await?
            {
                legacy::paths::resolve(app, &person, &mut req).await?;
            }
            let sent = admission::send(&app.pool, &person, id, req, admission::WhileRunning::Join)
                .await
                .inspect_err(|e| unknown_upload(app, e))?;
            if let Some(turn) = sent.new_turn() {
                driver::spawn(Driver::of(app), turn);
            } else {
                // a mid-turn message into a frozen sandbox wakes it so it can take the message right away
                spawn_wake_if_frozen(app, &person.email, id).await;
            }
            Ok(sent.answer)
        }
        .await,
    )
}

async fn spawn_wake_if_frozen(app: &Magpie, person: &str, id: Uuid) {
    let row = match app.pool.get().await {
        Ok(c) => c
            .query_opt(
                "select project_id, hermit_state from conversations where id = $1",
                &[&id],
            )
            .await
            .ok()
            .flatten(),
        Err(_) => None,
    };
    let Some(row) = row else {
        return;
    };
    if row.get::<_, Option<String>>(1).as_deref() != Some("frozen") {
        return;
    }
    spawn_put_sandbox(app, person, id, row.get::<_, Option<Uuid>>(0));
}

fn spawn_put_sandbox(app: &Magpie, person: &str, id: Uuid, project_id: Option<Uuid>) {
    let (hermit, req) = (
        app.hermit.clone(),
        PutSandboxRequest {
            person: person.to_owned(),
            project_id,
            image: None,
        },
    );
    tokio::spawn(async move {
        let delays = [std::time::Duration::from_millis(500), std::time::Duration::from_secs(2)];
        for attempt in 0..=delays.len() {
            match hermit.put_sandbox(id, &req).await {
                Ok(_) => return,
                Err(e) if attempt < delays.len() => {
                    tracing::info!(conversation = %id, attempt = attempt + 1, error = %e, "the sandbox wake request failed; retrying");
                    tokio::time::sleep(delays[attempt]).await;
                }
                Err(e) => {
                    tracing::warn!(conversation = %id, error = %e, "the sandbox wake request failed");
                }
            }
        }
    });
}

/// Asks hermit to thaw a frozen sandbox for this conversation.
pub async fn wake(app: &Magpie, ctx: Ctx, id: Uuid) -> Answer<()> {
    answer(
        async {
            let person = Person::from_ctx(&ctx)?;
            person.refuse_view_as()?;
            let row = app
                .pool
                .get()
                .await?
                .query_opt(
                    "select project_id from conversations where id = $1 and person = $2 and deleted_at is null",
                    &[&id, &person.email],
                )
                .await?
                .ok_or_else(crate::error::Error::not_found)?;
            spawn_put_sandbox(app, &person.email, id, row.get::<_, Option<Uuid>>(0));
            Ok(())
        }
        .await,
    )
}

/// Counts a refused send's `unknown_upload` that no old asset path caused (those are counted where they resolve).
pub(crate) fn unknown_upload(app: &Magpie, e: &crate::error::Error) {
    if e.is(&magpie_api::errors::ErrorCode::UnknownUpload) {
        app.legacy.unknown_upload(false);
    }
}

/// M8.
pub async fn cancel(app: &Magpie, ctx: Ctx, id: Uuid) -> Answer<CancelResponse> {
    answer(
        async {
            let person = Person::from_ctx(&ctx)?;
            let res = cancel::cancel(&app.pool, &person, id).await?;
            if res.turn_id.is_some() {
                spawn_wake_if_frozen(app, &person.email, id).await;
            }
            Ok(res)
        }
        .await,
    )
}

/// M11.
pub async fn answer_ask(app: &Magpie, ctx: Ctx, id: Uuid, ask_id: String, body: AgentPermissionResponse) -> Answer<()> {
    answer(
        async {
            let person = Person::from_ctx(&ctx)?;
            let resumed = cancel::answer(&app.pool, &person, id, &ask_id, body).await?;
            // a parked turn's last answer admitted it again (DECISIONS 17): its driver gets it a sandbox
            if let Some(turn) = resumed {
                driver::spawn(Driver::of(app), turn);
            } else {
                // any other answer is a use of the conversation's sandbox: hermit is asked for it, so one that waits
                // frozen (jarvis4 docs/PLAN-fabric.md, the time machine) comes back and its command reads the answer
                let project_id: Option<Uuid> = match app.pool.get().await {
                    Ok(c) => c
                        .query_opt("select project_id from conversations where id = $1", &[&id])
                        .await
                        .ok()
                        .flatten()
                        .and_then(|r| r.get::<_, Option<Uuid>>(0)),
                    Err(_) => None,
                };
                let (hermit, req) = (
                    app.hermit.clone(),
                    PutSandboxRequest {
                        person: person.email.clone(),
                        project_id,
                        image: None,
                    },
                );
                tokio::spawn(async move {
                    if let Err(e) = hermit.put_sandbox(id, &req).await {
                        tracing::info!(conversation = %id, error = %e, "the sandbox of an answered ask was not asked for");
                    }
                });
            }
            Ok(())
        }
        .await,
    )
}
