//! Personal projects (src/projects): CRUD, per-person isolation, `/project` file storage via hermit,
//! conversation creation inside a project, and sandbox-scoped sibling conversation recall.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::too_many_lines,
    clippy::many_single_char_names,
    clippy::assert_is_empty
)]

mod common;

use aviary_fakes::hermit::{FakeHermit, HermitConfig, Running};
use magpie_api::client::{Client, ClientError};
use magpie_api::conversations::{CreateRequest, ListQuery, ListState};
use magpie_api::errors::ErrorCode;
use magpie_api::projects::{
    CreateProjectRequest, PatchProjectRequest, ProjectFilesQuery, ProjectListQuery, ProjectRawFileQuery,
    SandboxProjectMessagesQuery, SandboxProjectSearchRequest,
};
use magpie_api::turns::SendRequest;
use reqwest::header::{HeaderMap, HeaderValue};
use uuid::Uuid;

const ALICE: &str = "tony.leung@example.org";
const BOB: &str = "maggie.cheung@example.org";

struct World {
    _db: common::TestDb,
    t: common::Tokens,
    _hermit: Running,
    a: common::Replica,
}

impl World {
    async fn new(test: &str) -> Self {
        let db = common::fresh_db(test).await;
        let t = common::Tokens::new();
        let hermit = FakeHermit::unguarded(HermitConfig::default()).serve().await.unwrap();
        let a = common::replica_with(&db.url, &t, &hermit.url(), common::idle()).await;
        Self {
            _db: db,
            t,
            _hermit: hermit,
            a,
        }
    }

    async fn create_conv(&self, person: &str, project_id: Option<Uuid>, text: &str) -> Uuid {
        let key = Uuid::new_v4().to_string();
        self.a
            .pigeon()
            .person(person)
            .create_conversation(&CreateRequest {
                harness: magpie_api::Harness::default(),
                auth_source: magpie_api::AuthSource::Org,
                model: None,
                thinking: None,
                idempotency_key: key.clone(),
                message: SendRequest {
                    client_message_id: format!("{key}:m"),
                    text: text.to_owned(),
                    images: Vec::new(),
                    files: Vec::new(),
                },
                project_id,
            })
            .await
            .unwrap()
            .get()
            .conversation
            .id
    }

    fn ai(&self, conv: Uuid, person: &str) -> Client {
        let mut h = HeaderMap::new();
        h.insert(
            "aviary-sandbox-id",
            HeaderValue::from_str(&Uuid::new_v4().to_string()).unwrap(),
        );
        h.insert(
            "aviary-sandbox-conversation",
            HeaderValue::from_str(&conv.to_string()).unwrap(),
        );
        h.insert("aviary-sandbox-person", HeaderValue::from_str(person).unwrap());
        let build = aviary_core::version::Build::new("magpie-test");
        let http = aviary_core::http::client_builder(&build, None)
            .default_headers(h)
            .build()
            .unwrap();
        Client::new(http, self.a.url.clone(), self.t.gateway.clone())
    }
}

fn code(e: &ClientError) -> ErrorCode {
    e.code().cloned().unwrap_or_else(|| panic!("not an API error: {e:?}"))
}

#[tokio::test]
async fn project_crud_and_person_isolation() {
    let w = World::new("proj_crud").await;
    let pigeon = w.a.pigeon();
    let alice = pigeon.person(ALICE);
    let bob = pigeon.person(BOB);

    let created = alice
        .create_project(&CreateProjectRequest {
            name: "  香港電影節籌備  ".into(),
            isolated: false,
        })
        .await
        .unwrap();
    assert_eq!(created.name, "香港電影節籌備");
    assert_eq!(created.conversation_count, 0);

    // Alice sees it; Bob does not.
    let alice_list = alice.list_projects(&ProjectListQuery::default()).await.unwrap();
    assert_eq!(alice_list.projects.len(), 1);
    assert_eq!(alice_list.projects[0].id, created.id);
    assert!(
        bob.list_projects(&ProjectListQuery::default())
            .await
            .unwrap()
            .projects
            .is_empty()
    );

    // Bob cannot get, rename, delete, restore, purge, or create a conversation in Alice's project.
    assert_eq!(
        code(&bob.get_project(created.id).await.unwrap_err()),
        ErrorCode::NotFound
    );
    assert_eq!(
        code(
            &bob.rename_project(created.id, &PatchProjectRequest { name: "hack".into() })
                .await
                .unwrap_err()
        ),
        ErrorCode::NotFound
    );
    assert_eq!(
        code(&bob.delete_project(created.id).await.unwrap_err()),
        ErrorCode::NotFound
    );
    assert_eq!(
        code(&bob.restore_project(created.id).await.unwrap_err()),
        ErrorCode::NotFound
    );
    assert_eq!(
        code(&bob.purge_project(created.id).await.unwrap_err()),
        ErrorCode::NotFound
    );
    let bob_bad_conv = bob
        .create_conversation(&CreateRequest {
            harness: magpie_api::Harness::default(),
            auth_source: magpie_api::AuthSource::Org,
            model: None,
            thinking: None,
            idempotency_key: "bob-bad".into(),
            message: SendRequest {
                client_message_id: "bob-bad:m".into(),
                text: "hi".into(),
                images: Vec::new(),
                files: Vec::new(),
            },
            project_id: Some(created.id),
        })
        .await
        .unwrap_err();
    assert_eq!(code(&bob_bad_conv), ErrorCode::NotFound);

    // Rename succeeds for Alice.
    let renamed = alice
        .rename_project(
            created.id,
            &PatchProjectRequest {
                name: "電影節 2026".into(),
            },
        )
        .await
        .unwrap();
    assert_eq!(renamed.name, "電影節 2026");

    // Soft-delete moves project to Recently deleted (not active, visible in deleted list).
    let deleted = alice.delete_project(created.id).await.unwrap();
    assert!(deleted.deleted_at.is_some());
    assert!(deleted.purge_at.is_some());
    assert!(
        alice
            .list_projects(&ProjectListQuery::default())
            .await
            .unwrap()
            .projects
            .is_empty()
    );
    let trashed = alice
        .list_projects(&ProjectListQuery {
            state: Some(ListState::Deleted),
        })
        .await
        .unwrap();
    assert_eq!(trashed.projects.len(), 1);
    assert_eq!(trashed.projects[0].id, created.id);
}

#[tokio::test]
async fn project_files_round_trip() {
    let w = World::new("proj_files").await;
    let pigeon = w.a.pigeon();
    let alice = pigeon.person(ALICE);
    let p = alice
        .create_project(&CreateProjectRequest {
            name: "品牌專案".into(),
            isolated: false,
        })
        .await
        .unwrap();

    alice
        .project_file_put(
            p.id,
            &ProjectRawFileQuery {
                path: "MEMORY.md".into(),
                inline: false,
            },
            b"# Memory\n- Venue: HKCEC\n".to_vec(),
        )
        .await
        .unwrap();

    let listing = alice.project_files(p.id, &ProjectFilesQuery::default()).await.unwrap();
    assert_eq!(listing.entries.len(), 1);
    assert_eq!(listing.entries[0].name, "MEMORY.md");

    let resp = alice
        .project_file_get(
            p.id,
            &ProjectRawFileQuery {
                path: "MEMORY.md".into(),
                inline: true,
            },
            None,
        )
        .await
        .unwrap();
    assert_eq!(resp.text().await.unwrap(), "# Memory\n- Venue: HKCEC\n");

    alice
        .project_file_delete(
            p.id,
            &ProjectRawFileQuery {
                path: "MEMORY.md".into(),
                inline: false,
            },
        )
        .await
        .unwrap();
    let after = alice.project_files(p.id, &ProjectFilesQuery::default()).await.unwrap();
    assert!(after.entries.is_empty());
}

#[tokio::test]
async fn sandbox_project_recall_is_strictly_scoped() {
    let w = World::new("proj_recall").await;
    let pigeon = w.a.pigeon();
    let alice = pigeon.person(ALICE);

    let p1 = alice
        .create_project(&CreateProjectRequest {
            name: "專案甲".into(),
            isolated: false,
        })
        .await
        .unwrap();
    let p2 = alice
        .create_project(&CreateProjectRequest {
            name: "專案乙".into(),
            isolated: false,
        })
        .await
        .unwrap();

    let c1 = w
        .create_conv(ALICE, Some(p1.id), "場地最終定於香港會展 3G 廳，預算五十萬。")
        .await;
    let c2 = w.create_conv(ALICE, Some(p1.id), "請幫我跟進嘉賓名單。").await;
    let c_other = w.create_conv(ALICE, Some(p2.id), "專案乙機密：香港會展 VIP 廳。").await;
    let c_standalone = w.create_conv(ALICE, None, "獨立對話：香港會展私人約會。").await;

    // Conversation count reflects the two chats in p1.
    let got_p1 = alice.get_project(p1.id).await.unwrap();
    assert_eq!(got_p1.conversation_count, 2);

    // Standalone chat gets 404 from sandbox project endpoints.
    let standalone_ai = w.ai(c_standalone, ALICE);
    assert_eq!(
        code(
            &standalone_ai
                .sandbox(None)
                .sandbox_project_conversations()
                .await
                .unwrap_err()
        ),
        ErrorCode::NotFound
    );

    // From c2's sandbox, sibling list includes c1 only (excludes self c2, excludes p2 and standalone).
    let c2_ai = w.ai(c2, ALICE);
    let siblings = c2_ai.sandbox(None).sandbox_project_conversations().await.unwrap();
    assert_eq!(siblings.project_id, p1.id);
    assert_eq!(siblings.project_name, "專案甲");
    assert_eq!(siblings.conversations.len(), 1);
    assert_eq!(siblings.conversations[0].id, c1);

    // Search from c2 finds c1 only — never c_other or c_standalone!
    let search = c2_ai
        .sandbox(None)
        .sandbox_project_search(&SandboxProjectSearchRequest {
            q: "香港會展".into(),
            limit: Some(10),
            embedding: None,
        })
        .await
        .unwrap();
    assert_eq!(search.hits.len(), 1);
    assert_eq!(search.hits[0].conversation_id, c1);

    // Reading c1's messages succeeds; reading c_other or c_standalone returns 404.
    let msgs = c2_ai
        .sandbox(None)
        .sandbox_project_messages(
            c1,
            &SandboxProjectMessagesQuery {
                after: Some(0),
                limit: Some(50),
            },
        )
        .await
        .unwrap();
    assert_eq!(msgs.conversation_id, c1);
    assert!(msgs.messages.iter().any(|m| m.text.contains("3G 廳")));

    assert_eq!(
        code(
            &c2_ai
                .sandbox(None)
                .sandbox_project_messages(c_other, &SandboxProjectMessagesQuery::default())
                .await
                .unwrap_err()
        ),
        ErrorCode::NotFound
    );
    assert_eq!(
        code(
            &c2_ai
                .sandbox(None)
                .sandbox_project_messages(c_standalone, &SandboxProjectMessagesQuery::default())
                .await
                .unwrap_err()
        ),
        ErrorCode::NotFound
    );
}

#[tokio::test]
async fn project_resumable_upload_and_snapshot_share() {
    use magpie_api::projects::{CreateProjectUploadRequest, PatchProjectUploadQuery};

    let w = World::new("proj_up_share").await;
    let pigeon = w.a.pigeon();
    let alice = pigeon.person(ALICE);
    let bob = pigeon.person(BOB);

    let p = alice
        .create_project(&CreateProjectRequest {
            name: "梁朝偉品牌發布會".into(),
            isolated: false,
        })
        .await
        .unwrap();

    // Seed AGENTS.md, MEMORY.md, and a private conversation belonging to Alice.
    alice
        .project_file_put(
            p.id,
            &ProjectRawFileQuery {
                path: "AGENTS.md".into(),
                inline: false,
            },
            b"Use Traditional Chinese.".to_vec(),
        )
        .await
        .unwrap();
    alice
        .project_file_put(
            p.id,
            &ProjectRawFileQuery {
                path: "MEMORY.md".into(),
                inline: false,
            },
            b"# Memory v1\nDinner 7:30pm\n".to_vec(),
        )
        .await
        .unwrap();
    alice
        .create_conversation(&CreateRequest {
            harness: magpie_api::Harness::default(),
            auth_source: magpie_api::AuthSource::Org,
            model: None,
            thinking: None,
            idempotency_key: "alice-private-chat".into(),
            message: SendRequest {
                client_message_id: "alice-private:m".into(),
                text: "Secret private chat detail".into(),
                images: Vec::new(),
                files: Vec::new(),
            },
            project_id: Some(p.id),
        })
        .await
        .unwrap();

    // 1. Resumable chunked upload: create -> chunk1 -> mismatch 409 -> get offset -> chunk2 -> committed.
    let c1 = b"chunk-one-bytes-";
    let c2 = b"chunk-two-bytes!";
    let total = (c1.len() + c2.len()) as u64;
    let up = alice
        .project_upload_create(
            p.id,
            &CreateProjectUploadRequest {
                path: "brief.bin".into(),
                length: total,
            },
        )
        .await
        .unwrap();
    assert_eq!(up.offset, 0);
    assert!(!up.completed);

    // Non-owner cannot touch Alice's upload.
    assert_eq!(
        code(&bob.project_upload_get(p.id, up.id).await.unwrap_err()),
        ErrorCode::NotFound
    );

    let u1 = alice
        .project_upload_patch(
            p.id,
            up.id,
            &PatchProjectUploadQuery { offset: 0 },
            reqwest::Body::from(c1.to_vec()),
        )
        .await
        .unwrap();
    assert_eq!(u1.offset, c1.len() as u64);
    assert!(!u1.completed);

    // Stale offset rejected with 409 OffsetMismatch.
    let bad_off = alice
        .project_upload_patch(
            p.id,
            up.id,
            &PatchProjectUploadQuery { offset: 0 },
            reqwest::Body::from(c2.to_vec()),
        )
        .await
        .unwrap_err();
    assert_eq!(code(&bad_off), ErrorCode::OffsetMismatch);

    // HEAD/GET returns persisted offset, then resume completes atomically.
    let head = alice.project_upload_get(p.id, up.id).await.unwrap();
    assert_eq!(head.offset, c1.len() as u64);

    let done = alice
        .project_upload_patch(
            p.id,
            up.id,
            &PatchProjectUploadQuery { offset: head.offset },
            reqwest::Body::from(c2.to_vec()),
        )
        .await
        .unwrap();
    assert!(done.completed);
    assert_eq!(done.offset, total);

    let body = alice
        .project_file_get(
            p.id,
            &ProjectRawFileQuery {
                path: "brief.bin".into(),
                inline: false,
            },
            None,
        )
        .await
        .unwrap()
        .bytes()
        .await
        .unwrap();
    assert_eq!(&body[..], b"chunk-one-bytes-chunk-two-bytes!");

    // Cancel an in-flight upload cleans up cleanly.
    let abort = alice
        .project_upload_create(
            p.id,
            &CreateProjectUploadRequest {
                path: "cancelled.bin".into(),
                length: 100,
            },
        )
        .await
        .unwrap();
    alice.project_upload_delete(p.id, abort.id).await.unwrap();
    assert_eq!(
        code(&alice.project_upload_get(p.id, abort.id).await.unwrap_err()),
        ErrorCode::NotFound
    );

    // 2. Project Snapshot Share (/p/<id>): CoW freeze -> later edits don't leak -> Bob previews + downloads + copies.
    let share = alice.create_project_share(p.id).await.unwrap();
    let live_links = alice.list_project_shares(p.id).await.unwrap();
    assert_eq!(live_links.shares.len(), 1);
    assert_eq!(live_links.shares[0].id, share.id);

    // Mutate Alice's MEMORY.md AFTER creating the share -> snapshot must remain frozen at v1!
    alice
        .project_file_put(
            p.id,
            &ProjectRawFileQuery {
                path: "MEMORY.md".into(),
                inline: false,
            },
            b"# Memory v2 (post-share)\n".to_vec(),
        )
        .await
        .unwrap();

    // Bob previews the share: sees frozen v1 memory, instructions, files, is_owner=false.
    let view = bob.get_project_share(&share.id).await.unwrap();
    assert_eq!(view.name, "梁朝偉品牌發布會");
    assert_eq!(view.owner_name, "tony.leung");
    assert!(!view.is_owner);
    assert_eq!(view.instructions.as_deref(), Some("Use Traditional Chinese."));
    assert_eq!(view.memory.as_deref(), Some("# Memory v1\nDinner 7:30pm\n"));
    assert!(view.files.iter().any(|f| f.name == "brief.bin"));

    // Bob can download shared file directly.
    let shared_bytes = bob
        .project_share_file_get(
            &share.id,
            &ProjectRawFileQuery {
                path: "brief.bin".into(),
                inline: false,
            },
            None,
        )
        .await
        .unwrap()
        .bytes()
        .await
        .unwrap();
    assert_eq!(&shared_bytes[..], b"chunk-one-bytes-chunk-two-bytes!");

    // Bob clicks "Copy to my projects" -> gets his own brand-new project with 0 conversations & frozen files.
    let bob_copy = bob.copy_project_share(&share.id).await.unwrap();
    assert_ne!(bob_copy.id, p.id);
    assert_eq!(bob_copy.name, "梁朝偉品牌發布會");
    assert_eq!(bob_copy.conversation_count, 0);

    let bob_mem = bob
        .project_file_get(
            bob_copy.id,
            &ProjectRawFileQuery {
                path: "MEMORY.md".into(),
                inline: true,
            },
            None,
        )
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert_eq!(bob_mem, "# Memory v1\nDinner 7:30pm\n");

    // Non-owner cannot revoke Alice's share.
    assert_eq!(
        code(&bob.revoke_project_share(&share.id).await.unwrap_err()),
        ErrorCode::NotFound
    );

    // Owner revokes -> share vanishes for everyone, while Bob's copied project stays intact!
    alice.revoke_project_share(&share.id).await.unwrap();
    assert_eq!(
        code(&bob.get_project_share(&share.id).await.unwrap_err()),
        ErrorCode::NotFound
    );
    assert_eq!(
        code(&bob.copy_project_share(&share.id).await.unwrap_err()),
        ErrorCode::NotFound
    );
    assert_eq!(bob.get_project(bob_copy.id).await.unwrap().name, "梁朝偉品牌發布會");
}

#[tokio::test]
async fn project_trash_restore_and_purge_lifecycle() {
    let w = World::new("proj_trash").await;
    let pigeon = w.a.pigeon();
    let alice = pigeon.person(ALICE);
    let bob = pigeon.person(BOB);

    let p = alice
        .create_project(&CreateProjectRequest {
            name: "可還原專案".into(),
            isolated: false,
        })
        .await
        .unwrap();
    alice
        .project_file_put(
            p.id,
            &ProjectRawFileQuery {
                path: "MEMORY.md".into(),
                inline: false,
            },
            b"- Keep this memory intact\n".to_vec(),
        )
        .await
        .unwrap();
    let share = alice.create_project_share(p.id).await.unwrap();

    // Two active conversations in the project, plus one deleted individually BEFORE deleting the project,
    // plus one standalone conversation deleted individually.
    let c_active_1 = w.create_conv(ALICE, Some(p.id), "first project chat").await;
    let c_active_2 = w.create_conv(ALICE, Some(p.id), "second project chat").await;
    let c_pre_deleted = w.create_conv(ALICE, Some(p.id), "deleted before project").await;
    let c_standalone_deleted = w.create_conv(ALICE, None, "standalone deleted").await;
    alice.delete_conversation(c_pre_deleted).await.unwrap();
    alice.delete_conversation(c_standalone_deleted).await.unwrap();

    // Cannot purge an active project directly.
    assert_eq!(
        code(&alice.purge_project(p.id).await.unwrap_err()),
        ErrorCode::NotDeleted
    );

    // Soft-delete the project: moves project + its 2 active conversations into Trash atomically.
    let deleted = alice.delete_project(p.id).await.unwrap();
    assert!(deleted.deleted_at.is_some());
    assert!(deleted.purge_at.is_some());
    assert_eq!(deleted.conversation_count, 2);

    // Active lists are empty for this project and its conversations.
    assert!(
        alice
            .list_projects(&ProjectListQuery::default())
            .await
            .unwrap()
            .projects
            .is_empty()
    );
    let active_convs = alice.list_conversations(&ListQuery::default()).await.unwrap();
    assert!(active_convs.conversations.is_empty());

    // Trash shows the project as one unit (conversation_count = 2) and ONLY the standalone deleted conversation
    // in the flat deleted conversations list (conversations belonging to a deleted project are not scattered as orphans).
    let deleted_projects = alice
        .list_projects(&ProjectListQuery {
            state: Some(ListState::Deleted),
        })
        .await
        .unwrap();
    assert_eq!(deleted_projects.projects.len(), 1);
    assert_eq!(deleted_projects.projects[0].id, p.id);
    assert_eq!(deleted_projects.projects[0].conversation_count, 2);

    let deleted_convs = alice
        .list_conversations(&ListQuery {
            state: Some(ListState::Deleted),
            ..ListQuery::default()
        })
        .await
        .unwrap();
    let deleted_conv_ids: Vec<Uuid> = deleted_convs.conversations.iter().map(|c| c.id).collect();
    assert_eq!(deleted_conv_ids, vec![c_standalone_deleted]);

    // Attempting to restore a conversation individually while its parent project is in Trash is refused (409).
    assert_eq!(
        code(&alice.restore_conversation(c_active_1).await.unwrap_err()),
        ErrorCode::ProjectDeleted
    );

    // Share link is unavailable while the project is in Trash.
    assert_eq!(
        code(&bob.get_project_share(&share.id).await.unwrap_err()),
        ErrorCode::NotFound
    );

    // Restore the whole project: project, its MEMORY.md, its share, and the 2 conversations deleted with it all return!
    // Meanwhile c_pre_deleted (which was deleted BEFORE the project) stays in Trash (and now reappears in deleted convs).
    let restored = alice.restore_project(p.id).await.unwrap();
    assert!(restored.deleted_at.is_none());
    assert!(restored.purge_at.is_none());
    assert_eq!(restored.conversation_count, 2);

    let active_convs = alice.list_conversations(&ListQuery::default()).await.unwrap();
    let active_ids: Vec<Uuid> = active_convs.conversations.iter().map(|c| c.id).collect();
    assert_eq!(active_ids.len(), 2);
    assert!(active_ids.contains(&c_active_1));
    assert!(active_ids.contains(&c_active_2));

    let mem = alice
        .project_file_get(
            p.id,
            &ProjectRawFileQuery {
                path: "MEMORY.md".into(),
                inline: true,
            },
            None,
        )
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert_eq!(mem, "- Keep this memory intact\n");
    assert_eq!(bob.get_project_share(&share.id).await.unwrap().name, "可還原專案");

    let deleted_convs_after = alice
        .list_conversations(&ListQuery {
            state: Some(ListState::Deleted),
            ..ListQuery::default()
        })
        .await
        .unwrap();
    let deleted_ids_after: Vec<Uuid> = deleted_convs_after.conversations.iter().map(|c| c.id).collect();
    assert!(deleted_ids_after.contains(&c_pre_deleted));
    assert!(deleted_ids_after.contains(&c_standalone_deleted));

    // Delete again and permanently purge: project, all its conversations, and its share are gone for good.
    alice.delete_project(p.id).await.unwrap();
    alice.purge_project(p.id).await.unwrap();
    assert!(
        alice
            .list_projects(&ProjectListQuery {
                state: Some(ListState::Deleted),
            })
            .await
            .unwrap()
            .projects
            .is_empty()
    );
    assert_eq!(code(&alice.get_project(p.id).await.unwrap_err()), ErrorCode::NotFound);
    assert_eq!(
        code(&bob.get_project_share(&share.id).await.unwrap_err()),
        ErrorCode::NotFound
    );
}
