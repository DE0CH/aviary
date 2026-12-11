//! `hermit`: `serve` (the replica), `catalogue-check <file>` (the catalogue rules alone, for YYC's CI),
//! `--version` (the build and its protocol numbers, which the image's labels are made from, platform 5.3), and the
//! switch's one-shot commands `jfs-owner` and `legacy-cleanup [--confirm]` (`hermit::legacy`).

use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

use aviary_core::auth::{Caller, Callers};
use aviary_core::{drain, env, log, ops, version};
use clap::{Parser, Subcommand};
use hermit::app::{App, StartOptions};
use hermit::catalogue::{self, Catalogue};
use hermit::config::{CONFIG_PATH, Config};
use hermit::fabric::gvisor::{Deps, Gvisor, HostSecrets, Port7070};
use hermit::fabric::network::{EgressSource, Fixed, Watched};
use hermit::fabric::{Providers, ec2, sandboxd};
use hermit::tokens::Keys;
use hermit::workspaces::{JuiceCli, JuiceFs, MOUNT};

#[derive(Parser, Debug)]
#[command(about = "hermit: sandbox lifecycle", disable_version_flag = true)]
struct Args {
    /// Print `hermit <sha12> protocols=<json>` and exit.
    #[arg(long)]
    version: bool,
    #[command(subcommand)]
    command: Option<Command>,
}

/// hermit's build facts: the surfaces it serves (hermit-api's numbers).
fn build() -> version::Build {
    version::Build::new("hermit")
        .surface(hermit_api::CORE.0, hermit_api::CORE.1)
        .surface(hermit_api::SANDBOX.0, hermit_api::SANDBOX.1)
}

#[derive(Subcommand, Debug)]
enum Command {
    /// Serve the API on :8080 and the ops endpoints on :9090.
    Serve,
    /// Check a catalogue file against the rules hermit applies (hermit 3.4.1).
    CatalogueCheck { file: PathBuf },
    /// Validate every configured AWS EC2 launch candidate with `RunInstances(DryRun = true)` (`$0`, no instances launched).
    CheckAws { file: PathBuf },
    /// Everything under `/jfs/ws` to uid/gid 1000 (hermit 15.4; Job `hermit-jfs-owner`, as root, unsquashed mount).
    JfsOwner {
        #[arg(long, default_value = MOUNT)]
        root: PathBuf,
    },
    /// Removes `users/`, `sent/`, the empty `ws/` folders and the clones of old shares revoked or deleted that magpie
    /// no longer references (hermit 22.3 step 6), once every old share is carried over. Without `--confirm` it prints
    /// the plan and removes nothing. Check first that magpie's import is complete (its last `verify --all` clean):
    /// hermit sees only that magpie answers. Env: `HERMIT_DATABASE_URL`, `HERMIT_TOKEN_MAGPIE`, the `JuiceFS` pair.
    LegacyCleanup {
        #[arg(long)]
        confirm: bool,
        /// Lets one old share folder with no committed share row go (a failed make of the old UI), once it is 24 h
        /// old; repeatable, each logged and listed in the plan's `dropped`.
        #[arg(long = "drop-share", value_name = "SHARE_ID")]
        drop_share: Vec<String>,
    },
}

fn main() -> ExitCode {
    let args = Args::parse();
    if args.version {
        let _ = std::io::Write::write_all(
            &mut std::io::stdout(),
            format!("{}\n", build().version_line()).as_bytes(),
        );
        return ExitCode::SUCCESS;
    }
    let Some(command) = args.command else {
        let _ = std::io::Write::write_all(
            &mut std::io::stderr(),
            b"usage: hermit serve | catalogue-check <file> | jfs-owner | legacy-cleanup [--confirm] [--drop-share <id>]... | --version\n",
        );
        return ExitCode::from(2);
    };
    match command {
        Command::CatalogueCheck { file } => {
            let mut err = std::io::stderr();
            match catalogue::check_file(&file) {
                Ok(c) => {
                    let _ = std::io::Write::write_fmt(
                        &mut err,
                        format_args!(
                            "ok: {} users, {} domains, {} admins\n",
                            c.users.len(),
                            c.domains.len(),
                            c.admins.len()
                        ),
                    );
                    ExitCode::SUCCESS
                }
                Err(e) => {
                    let _ = std::io::Write::write_fmt(&mut err, format_args!("refused: {e}\n"));
                    ExitCode::FAILURE
                }
            }
        }
        Command::Serve => {
            let Ok(rt) = tokio::runtime::Runtime::new() else {
                return ExitCode::FAILURE;
            };
            rt.block_on(serve())
        }
        Command::JfsOwner { root } => one_shot("jfs-owner", jfs_owner(root)),
        Command::CheckAws { file } => one_shot("check-aws", check_aws(file)),
        Command::LegacyCleanup { confirm, drop_share } => {
            one_shot("legacy-cleanup", legacy_cleanup(confirm, drop_share))
        }
    }
}

/// Runs a one-shot command: logs to stdout like `serve`, exits with what it returns.
fn one_shot(name: &str, f: impl std::future::Future<Output = ExitCode>) -> ExitCode {
    log::init(&build(), Some(name.to_owned()), log::Output::Stdout);
    let Ok(rt) = tokio::runtime::Runtime::new() else {
        return ExitCode::FAILURE;
    };
    rt.block_on(f)
}

fn pool(var: &str, name: &str) -> Result<aviary_pg::Pool, ExitCode> {
    aviary_pg::connect(&env::required(var), name, 2, Duration::from_secs(120)).map_err(|e| {
        tracing::error!(name = var, error = %e, "invalid database url");
        ExitCode::from(2)
    })
}

async fn check_aws(file: PathBuf) -> ExitCode {
    let text = match std::fs::read_to_string(&file) {
        Ok(t) => t,
        Err(e) => {
            tracing::error!(path = %file.display(), error = %e, "check-aws: read config failed");
            return ExitCode::FAILURE;
        }
    };
    let parsed: hermit::config::HermitJson = match serde_json::from_str(&text) {
        Ok(c) => c,
        Err(e) => {
            tracing::error!(path = %file.display(), error = %e, "check-aws: invalid hermit.json");
            return ExitCode::FAILURE;
        }
    };
    if let Err(e) = hermit::config::validate_aws_instance_sizing(&parsed) {
        tracing::error!(path = %file.display(), error = %e, "check-aws: instance sizing validation failed");
        return ExitCode::FAILURE;
    }
    let key_id = env::try_required("HERMIT_AWS_ACCESS_KEY_ID").or_else(|_| env::try_required("AWS_ACCESS_KEY_ID"));
    let secret =
        env::try_required("HERMIT_AWS_SECRET_ACCESS_KEY").or_else(|_| env::try_required("AWS_SECRET_ACCESS_KEY"));
    let (Ok(key_id), Ok(secret)) = (key_id, secret) else {
        tracing::error!("check-aws: set HERMIT_AWS_ACCESS_KEY_ID/SECRET or AWS_ACCESS_KEY_ID/SECRET");
        return ExitCode::from(2);
    };
    let client = ec2::Aws::new(&parsed.fabric.aws.region, &key_id, &secret);
    match hermit::fabric::infra_pool::check_aws_launches(&client, &parsed.fabric.aws).await {
        Ok(n) => {
            tracing::info!(checked = n, template = %parsed.fabric.aws.launch_template, "check-aws passed");
            ExitCode::SUCCESS
        }
        Err(e) => {
            tracing::error!(error = %e, "check-aws failed");
            ExitCode::FAILURE
        }
    }
}

async fn jfs_owner(root: PathBuf) -> ExitCode {
    let res = tokio::task::spawn_blocking(move || {
        hermit::legacy::fix_owner(&root, hermit::legacy::SANDBOX_UID, hermit::legacy::SANDBOX_UID, 16)
    })
    .await;
    match res {
        Ok(Ok(r)) => {
            tracing::info!(report = %serde_json::to_string(&r).unwrap_or_default(), "jfs-owner done");
            if r.error_count == 0 {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            }
        }
        Ok(Err(e)) => {
            tracing::error!(error = %e, "jfs-owner: ws/ not read");
            ExitCode::FAILURE
        }
        Err(e) => {
            tracing::error!(error = %e, "jfs-owner");
            ExitCode::FAILURE
        }
    }
}

async fn legacy_cleanup(confirm: bool, drop: Vec<String>) -> ExitCode {
    let hermit = match pool("HERMIT_DATABASE_URL", "hermit:legacy-cleanup") {
        Ok(h) => h,
        Err(e) => return e,
    };
    let cli = JuiceCli::new(
        env::required("HERMIT_JUICEFS_META_URL"),
        env::required("HERMIT_JUICEFS_META_PASSWORD"),
    );
    let magpie = magpie_api::client::Client::new(
        hermit::ops::http(),
        "http://magpie",
        aviary_core::auth::outbound_token("HERMIT", "MAGPIE"),
    );
    match hermit::legacy::legacy_cleanup(std::path::Path::new(MOUNT), &hermit, &magpie, &cli, confirm, &drop).await {
        Ok(hermit::legacy::Cleanup::Refused { plan }) => {
            let shown = serde_json::to_string(&plan).unwrap_or_default();
            tracing::warn!(plan = %shown, "legacy-cleanup refused without --confirm: nothing removed");
            ExitCode::from(2)
        }
        Ok(hermit::legacy::Cleanup::Blocked { plan }) => {
            let shown = serde_json::to_string(&plan).unwrap_or_default();
            tracing::error!(plan = %shown, "legacy-cleanup refused: old share folders are not carried over (shares_not_carried); nothing removed");
            ExitCode::FAILURE
        }
        Ok(hermit::legacy::Cleanup::Done { plan, done }) => {
            let (p, d) = (
                serde_json::to_string(&plan).unwrap_or_default(),
                serde_json::to_string(&done).unwrap_or_default(),
            );
            if let Some(why) = &plan.trees_held {
                tracing::error!(plan = %p, done = %d, why = %why, "legacy-cleanup kept users/ and sent/ (the folders were cleaned up)");
            } else {
                tracing::info!(plan = %p, done = %d, "legacy-cleanup done");
            }
            if done.complete(&plan) {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            }
        }
        Err(e) => {
            tracing::error!(error = %e, "legacy-cleanup failed (nothing removed when the plan failed)");
            ExitCode::FAILURE
        }
    }
}

const CALLERS: [Caller; 6] = [
    Caller::Pigeon,
    Caller::Magpie,
    Caller::Gateway,
    Caller::Tools,
    Caller::Monitor,
    Caller::Admin,
];

#[allow(clippy::too_many_lines)] // the start sequence in order: env, config, start, listener, drain
async fn serve() -> ExitCode {
    let build = build();
    let pod = env::field("HERMIT_POD");
    log::init(&build, Some(pod.clone()), log::Output::Stdout);
    let mut registry = ops::registry(&build);
    let config_path = std::path::Path::new(CONFIG_PATH);
    // hermit.json is read before the registry is handed over, so the catalogue's counter can be registered
    let config = Config::load(config_path);
    let staff = config
        .as_ref()
        .ok()
        .map(|c| Arc::new(Catalogue::new(c.file.catalogue.clone())));
    if let Some(s) = &staff {
        registry.register(
            "catalogue_refused",
            "Catalogue re-reads refused (the last good catalogue kept)",
            s.refusals_counter(),
        );
    }
    registry.register(
        "held_requests",
        "Long-polls this replica holds now",
        hermit::feed::held_gauge(),
    );
    registry.register(
        "hermit_sandbox_long_pauses",
        "Active sandbox pauses exceeding 1 second during live migration or Spot evacuation",
        hermit::fabric::gvisor::long_pauses_counter(),
    );
    registry.register(
        "hermit_sandbox_rollbacks",
        "Tier-4 generational snapshot rollbacks triggered after sudden host loss",
        hermit::fabric::gvisor::rollbacks_counter(),
    );
    let ops = ops::Ops::new(build, registry);
    if let Err(e) = ops.spawn(ops::ADDR).await {
        tracing::error!(error = %e, "ops listener");
        return ExitCode::FAILURE;
    }
    let readiness = ops.readiness().clone();
    let config_gate = readiness.gate("config");
    let migrations_gate = readiness.gate("migrations");
    let catalogue_gate = readiness.gate("catalogue");

    // secrets and pod facts only (8.4); everything else is hermit.json
    let database_url = env::required("HERMIT_DATABASE_URL");
    let keys = match Keys::parse(&env::required("HERMIT_TOKEN_KEYS")) {
        Ok(k) => Arc::new(k),
        Err(e) => {
            tracing::error!(name = "HERMIT_TOKEN_KEYS", error = %e, "invalid env");
            std::process::exit(env::EXIT_CONFIG);
        }
    };
    let callers = Callers::from_env("HERMIT", &CALLERS);
    let magpie_token = aviary_core::auth::outbound_token("HERMIT", "MAGPIE");
    let egress_token = aviary_core::auth::outbound_token("HERMIT", "EGRESS");
    let namespace = env::field("HERMIT_NAMESPACE");
    // the fabric's credentials (8.4): mTLS to sandboxd, the AWS hosts' certificate, EC2, optional JuiceFS
    let fabric_tls = sandboxd_api::Tls {
        ca_pem: env::required("HERMIT_FABRIC_CA"),
        cert_pem: env::required("HERMIT_FABRIC_CLIENT_CERT"),
        key_pem: env::required("HERMIT_FABRIC_CLIENT_KEY"),
    };
    let host_cert = env::required("HERMIT_FABRIC_HOST_CERT");
    let host_key = env::required("HERMIT_FABRIC_HOST_KEY");
    let aws_key = (
        env::required("HERMIT_AWS_ACCESS_KEY_ID"),
        env::required("HERMIT_AWS_SECRET_ACCESS_KEY"),
    );

    let config = match config {
        Ok(c) => Arc::new(c),
        Err(e) => {
            // never ready: the old pods keep serving (hermit 9)
            tracing::error!(error = %e, "hermit.json refused");
            std::future::pending::<()>().await;
            return ExitCode::FAILURE;
        }
    };
    let (jfs_url, jfs_pw) = if config.file.sandbox.storage.is_nvme_s3() {
        (
            env::try_required("HERMIT_JUICEFS_META_URL").unwrap_or_default(),
            env::try_required("HERMIT_JUICEFS_META_PASSWORD").unwrap_or_default(),
        )
    } else {
        (
            env::required("HERMIT_JUICEFS_META_URL"),
            env::required("HERMIT_JUICEFS_META_PASSWORD"),
        )
    };
    let host_secrets = HostSecrets {
        ca: fabric_tls.ca_pem.clone(),
        cert: host_cert,
        key: host_key,
        juicefs_meta_url: jfs_url.clone(),
        juicefs_meta_password: jfs_pw.clone(),
    };
    config_gate.open();
    let Some(staff) = staff else {
        return ExitCode::FAILURE;
    };
    let ws = &config.file.sandbox.workspace;
    let aws = Arc::new(ec2::Aws::new(&config.file.fabric.aws.region, &aws_key.0, &aws_key.1));
    let (workspaces, nvme_ws): (
        Arc<dyn hermit::fabric::Workspaces>,
        Option<Arc<hermit::nvme_workspaces::NvmeS3Workspaces>>,
    ) = match &config.file.sandbox.storage {
        hermit::config::StorageJson::JuiceFs => {
            let juicefs = JuiceCli::new(jfs_url, jfs_pw);
            if let Some(d) = &config.file.sandbox.drive {
                // the shared folder is there before a sandbox asks for it (sandboxd creates nothing: 409 `drive missing`)
                let dir = std::path::Path::new(MOUNT).join(d);
                if let Err(e) = std::fs::create_dir_all(&dir) {
                    tracing::error!(error = %e, dir = %dir.display(), "the shared folder could not be made");
                    return ExitCode::FAILURE;
                }
            }
            let mounts = config
                .file
                .sandbox
                .mounts
                .iter()
                .map(|m| hermit::workspaces::MountFolder {
                    name: m.name.clone(),
                    quota_gib: m.quota_gib,
                    quota_inodes: m.quota_inodes,
                });
            (
                Arc::new(
                    JuiceFs::new(MOUNT, Arc::new(juicefs), ws.quota_gib, ws.quota_inodes).with_mounts(mounts.collect()),
                ),
                None,
            )
        }
        hermit::config::StorageJson::NvmeS3 { bucket, region, .. } => {
            let s3_client = if let Some(r) = region {
                ec2::Aws::new(r, &aws_key.0, &aws_key.1).s3_client()
            } else {
                aws.s3_client()
            };
            let store = Arc::new(hermit::nvme_workspaces::AwsS3Store::new(s3_client));
            let nvme = Arc::new(hermit::nvme_workspaces::NvmeS3Workspaces::new(
                bucket.clone(),
                ws.quota_gib,
                ws.quota_inodes,
                store,
            ));
            (nvme.clone(), Some(nvme))
        }
    };
    // the Kubernetes client builds its TLS from the process's provider: ring, the workspace's only one
    let _ = rustls::crypto::ring::default_provider().install_default();
    let egress: Arc<dyn EgressSource> = if let Some(t) = config.file.fabric.egress_target {
        // a load balancer in front of the proxy: the gateway's one target, nothing to watch
        Arc::new(Fixed::new(Some(vec![t.to_string()])))
    } else {
        match Watched::start(&namespace, &config.file.fabric.egress_service).await {
            Ok(w) => Arc::new(w),
            Err(e) => {
                // the gateway keeps its last targets; the ops page shows that none were read
                tracing::error!(error = %e, "egress endpoint watch not started");
                Arc::new(Fixed::default())
            }
        }
    };
    let fabric = Arc::new(Gvisor::new(Deps {
        connect: Arc::new(sandboxd::Mtls::new(fabric_tls)),
        ec2: Some(aws),
        egress,
        host_secrets: Some(host_secrets),
        control: Arc::new(Port7070),
        // a deployment that freezes (hermit.json fabric.freeze) names its key; one that does not, none
        freeze_key: match env::try_required("HERMIT_FREEZE_KEY") {
            Ok(k) => match hermit::fabric::freezekey::FreezeKey::parse(&k) {
                Ok(k) => Some(k),
                Err(e) => {
                    tracing::error!(name = "HERMIT_FREEZE_KEY", error = %e, "invalid env");
                    return ExitCode::FAILURE;
                }
            },
            Err(_) => None,
        },
    }));

    let spawn_signer = match env::try_required("HERMIT_SPAWN_SIGNING_KEY") {
        Ok(k) => match hermit::spawn_cert::SpawnSigner::parse(&k) {
            Ok(s) => {
                tracing::info!(public_key = %s.public_key_b64(), "spawn signing key loaded");
                Some(Arc::new(s))
            }
            Err(e) => {
                tracing::error!(name = "HERMIT_SPAWN_SIGNING_KEY", error = %e, "invalid env");
                return ExitCode::FAILURE;
            }
        },
        Err(_) => None,
    };

    let app = loop {
        let options = StartOptions {
            config: config.clone(),
            catalogue: staff.clone(),
            reload_catalogue: true,
            keys: keys.clone(),
            spawn_signer: spawn_signer.clone(),
            database_url: database_url.clone(),
            pod: pod.clone(),
            pool_size: 10,
            providers: Providers {
                fabric: fabric.clone(),
                workspaces: workspaces.clone(),
            },
            timings: hermit::Timings::default(),
            callers: callers.clone(),
            upstreams: hermit::ops::Upstreams::new(
                "http://magpie",
                magpie_token.clone(),
                &format!("http://{}", config.file.fabric.egress_service),
                egress_token.clone(),
                Arc::new(hermit::ops::InCluster::new(namespace.clone())),
            )
            .with_openrouter(env::try_required("HERMIT_OPENROUTER_KEY").ok()),
        };
        match App::start(options).await {
            Ok(app) => break Arc::new(app),
            Err(hermit::app::StartError::MissingKid(k)) => {
                tracing::error!(kids = ?k, "a live sandbox's token key is missing from HERMIT_TOKEN_KEYS");
                std::future::pending::<()>().await;
            }
            Err(e) => {
                tracing::warn!(error = %e, "start failed (retrying)");
                tokio::time::sleep(Duration::from_secs(2)).await;
            }
        }
    };
    migrations_gate.open();
    if let Some(nvme) = nvme_ws {
        nvme.attach_live(app.core(), &fabric);
    }
    {
        let app = app.clone();
        tokio::spawn(async move {
            while !app.ready() {
                tokio::time::sleep(Duration::from_millis(500)).await;
            }
            catalogue_gate.open();
        });
    }

    let listener = match tokio::net::TcpListener::bind("0.0.0.0:8080").await {
        Ok(l) => l,
        Err(e) => {
            tracing::error!(error = %e, "api listener");
            return ExitCode::FAILURE;
        }
    };
    let router = app
        .router()
        .layer(axum::middleware::from_fn(aviary_core::http::defaults))
        .layer(axum::middleware::from_fn(aviary_core::http::request_id));
    let (stop_tx, stop_rx) = tokio::sync::watch::channel(false);
    let server = tokio::spawn(async move {
        let mut rx = stop_rx;
        let _ = axum::serve(listener, router)
            .with_graceful_shutdown(async move {
                let _ = rx.wait_for(|s| *s).await;
            })
            .await;
    });
    readiness.started();

    let mut d = drain::Drain::new(readiness);
    hermit::app::drain_hooks(&mut d, app, move || async move {
        let _ = stop_tx.send(true);
        let _ = server.await;
    });
    let Ok(mut signals) = drain::Signals::os() else {
        return ExitCode::FAILURE;
    };
    drain::exit(d.run(&mut signals).await)
}
