//! aviary-deploy: the deploy run's decisions (docs/DEPLOY.md).
//!
//!   aviary-deploy tags deploy/images.json [REV]           image → tag (JSON)
//!   aviary-deploy ready HEAD WORKFLOW,… [--again]          go SHA | wait … | nothing … (stdout); red = exit 1:
//!                                                           the newest green commit newer than what runs (decide.rs)
//!   aviary-deploy wait-built CONFIG REV [--except P,…]   until REV's images are in GHCR: waits while the runs that build
//!                                                           them run, fails once they are over without them (built.rs)
//!   aviary-deploy digests TAGS.json                         image → {tag, digest}; a missing image = exit 1
//!   aviary-deploy set KUSTOMIZATION TAGS.json               the tags written into its `images:`
//!   aviary-deploy fabric DIR TAGS.json DIGESTS.json         Jarvis 4's fabric (DE0CH/jarvis4 k8s/cluster/fabric): hermit's tag and
//!                                                           digest, hermit.json's fabric.sandboxd
//!   aviary-deploy yyc DIR TAGS.json                         YYC's folder (yyc/deploy): its kustomization's tags, hermit.json's
//!                                                           release and sandbox digest, gateway.release
//!
//! `ready` reads GitHub with `GITHUB_TOKEN` for `GITHUB_REPOSITORY` (`GITHUB_API_URL`, default api.github.com).

mod built;
mod decide;
mod kustomize;
mod missing;
mod registry;
mod tags;
mod yyc;

use std::collections::BTreeMap;

use anyhow::{Context, Result, bail};

fn env(k: &str) -> Result<String> {
    std::env::var(k).with_context(|| format!("{k} is not set"))
}

fn read_tags(p: &str) -> Result<BTreeMap<String, String>> {
    serde_json::from_str(&std::fs::read_to_string(p).with_context(|| format!("read {p}"))?)
        .with_context(|| format!("parse {p}"))
}

fn gh(path: &str) -> Result<serde_json::Value> {
    let api = std::env::var("GITHUB_API_URL").unwrap_or_else(|_| "https://api.github.com".into());
    let tok = env("GITHUB_TOKEN")?;
    ureq::get(&format!("{api}{path}"))
        .header("Authorization", &format!("Bearer {tok}"))
        .header("Accept", "application/vnd.github+json")
        .call()
        .with_context(|| format!("GET {path}"))?
        .body_mut()
        .read_json()
        .with_context(|| format!("GET {path} body"))
}

/// `f` tried again while it fails (a network call: a dropped connection, a registry's 5xx), at most 6 times
fn retried<T>(what: &str, mut f: impl FnMut() -> Result<T>) -> Result<T> {
    let mut pause = std::time::Duration::from_secs(2);
    for attempt in 1..=6 {
        match f() {
            Ok(v) => return Ok(v),
            Err(e) if attempt < 6 => {
                eprintln!("{what}: {e:#} (try {attempt} of 6)");
                std::thread::sleep(pause);
                pause = (pause * 2).min(std::time::Duration::from_secs(30));
            }
            Err(e) => return Err(e.context(format!("{what}: 6 tries"))),
        }
    }
    unreachable!()
}

/// whether this repository has the GitHub release `tag`
fn release_exists(tag: &str) -> Result<bool> {
    let api = std::env::var("GITHUB_API_URL").unwrap_or_else(|_| "https://api.github.com".into());
    let repo = std::env::var("GITHUB_REPOSITORY").unwrap_or_else(|_| "DE0CH/aviary".into());
    let mut req = ureq::Agent::config_builder()
        .http_status_as_error(false)
        .build()
        .new_agent()
        .get(&format!("{api}/repos/{repo}/releases/tags/{tag}"))
        .header("Accept", "application/vnd.github+json");
    if let Ok(tok) = env("GITHUB_TOKEN") {
        req = req.header("Authorization", &format!("Bearer {tok}"));
    }
    let r = req.call().with_context(|| format!("GET release {tag}"))?;
    match r.status().as_u16() {
        200 => Ok(true),
        404 => Ok(false),
        s => bail!("GET release {tag}: HTTP {s}"),
    }
}

/// the git of the checkout, in the current directory
fn git(args: &[&str]) -> Result<String> {
    let out = std::process::Command::new("git").args(args).output().context("git")?;
    if !out.status.success() {
        bail!(
            "git {}: {}",
            args.join(" "),
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

/// whether GHCR has `image:tag` (or, for `release:<part>`, whether the release aviary-<tag> exists)
fn present(image: &str, tag: &str) -> Result<bool> {
    if image.starts_with("release:") {
        retried(&format!("release aviary-{tag}"), || {
            release_exists(&format!("aviary-{tag}"))
        })
    } else {
        retried(&format!("ghcr.io/de0ch/{image}:{tag}"), || {
            Ok(registry::digest(image, tag)?.is_some())
        })
    }
}

/// `wait-built CONFIG REV [--except PARTS]`: REV's images (and aviary's release) all in GHCR, or the reason they never
/// will be. Each pass asks GHCR and the absent parts' workflow runs (built.rs); between passes it waits 60 s, a poll of
/// GitHub, not a deadline: the runs it waits for end the wait
fn wait_built(config: &str, rev: &str, except: &[&str]) -> Result<()> {
    let repo = env("GITHUB_REPOSITORY")?;
    let mut cfg: tags::Config = serde_json::from_str(&std::fs::read_to_string(config)?)?;
    cfg.retain(|part, _| !except.contains(&part.as_str()));
    let dir = std::path::Path::new(".");
    let commits = tags::commits(&cfg, |p| tags::git_last(dir, rev, p))?;
    loop {
        let todo = missing::missing(&cfg, &commits, Some("aviary"), present)?;
        let mut absent = Vec::new();
        for (part, sha) in &todo {
            let workflow = built::workflow_of(&cfg[part].paths);
            let mut runs = Vec::new();
            if let Some(w) = &workflow {
                // the commits that build the part's tag: its own and every later one up to REV
                let mut shas: Vec<String> = git(&["rev-list", "--max-count=50", rev, &format!("^{sha}")])?
                    .lines()
                    .map(String::from)
                    .collect();
                shas.push(sha.clone());
                for c in shas {
                    let v = retried(&format!("runs of {c}"), || {
                        gh(&format!("/repos/{repo}/actions/runs?head_sha={c}&per_page=100"))
                    })?;
                    for r in v["workflow_runs"].as_array().into_iter().flatten() {
                        if r["path"].as_str() == Some(w.as_str()) {
                            runs.push(built::Run {
                                id: r["id"].as_u64().unwrap_or_default(),
                                path: w.clone(),
                                status: r["status"].as_str().unwrap_or_default().to_string(),
                                conclusion: r["conclusion"].as_str().map(String::from),
                            });
                        }
                    }
                }
            }
            absent.push(built::Absent {
                part: part.clone(),
                workflow,
                runs,
            });
        }
        match built::verdict(&absent) {
            built::Verdict::Ready => {
                println!("ready: every image of {rev} is in GHCR");
                return Ok(());
            }
            built::Verdict::Wait(parts) => {
                eprintln!(
                    "waiting for the builds of {} (their runs are not over)",
                    parts.join(", ")
                );
                std::thread::sleep(std::time::Duration::from_secs(60));
            }
            built::Verdict::Fail(why) => bail!("{}", why.join("; ")),
        }
    }
}

fn runs_of(v: &serde_json::Value) -> Vec<(String, decide::Run)> {
    v["workflow_runs"]
        .as_array()
        .map(|a| {
            a.iter()
                .map(|r| {
                    let run = decide::Run {
                        id: r["id"].as_u64().unwrap_or_default(),
                        workflow: r["name"].as_str().unwrap_or_default().to_string(),
                        status: r["status"].as_str().unwrap_or_default().to_string(),
                        conclusion: r["conclusion"].as_str().map(String::from),
                        on_main: r["head_branch"].as_str() == Some("main")
                            && matches!(r["event"].as_str(), Some("push" | "workflow_dispatch" | "schedule")),
                    };
                    (r["head_sha"].as_str().unwrap_or_default().to_string(), run)
                })
                .collect()
        })
        .unwrap_or_default()
}

fn deployment_records(repo: &str, environment: &str) -> Result<Vec<decide::DeploymentRecord>> {
    let v = retried(&format!("deployments/{environment}"), || {
        gh(&format!(
            "/repos/{repo}/deployments?environment={environment}&per_page=30"
        ))
    })?;
    let mut out = Vec::new();
    for d in v.as_array().into_iter().flatten() {
        let Some(sha) = d["sha"].as_str().filter(|s| !s.is_empty()) else {
            continue;
        };
        let payload = &d["payload"];
        let rollback = payload["rollback"].as_bool().unwrap_or(false)
            || d["description"].as_str().is_some_and(|s| s.contains("rollback"));
        let blocked_sha = payload["blocked_sha"]
            .as_str()
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);
        out.push(decide::DeploymentRecord {
            sha: sha.to_owned(),
            rollback,
            blocked_sha,
        });
    }
    Ok(out)
}

/// `ready HEAD WORKFLOWS [--again]` in a checkout of main at HEAD with its tags: the newest commit main has pointed at
/// that is newer than every deploy (`deploy-<sha12>` tags) and whose parts are green; `--again` (the schedule's
/// re-apply) lets the deployed commit itself count. Respects active rollbacks recorded in GitHub Deployments so a
/// rolled-back SHA (and its ancestors) is never re-deployed automatically.
fn ready(head: &str, workflows: &str, again: bool) -> Result<()> {
    let repo = env("GITHUB_REPOSITORY")?;
    let ws: Vec<String> = workflows
        .split(',')
        .map(|w| w.trim().to_string())
        .filter(|w| !w.is_empty())
        .collect();
    // what runs: the deploy tags in HEAD's history, plus any blocked_sha from an active rollback on jarvis or yyc-ai
    let mut stop_at: Vec<String> = git(&["tag", "-l", "deploy-*", "--merged", head])?
        .lines()
        .map(|t| git(&["rev-parse", &format!("{t}^{{commit}}")]))
        .collect::<Result<_>>()?;
    let mut rollback_pinned: Option<String> = None;
    for env_name in ["yyc-ai", "jarvis"] {
        if let Ok(recs) = deployment_records(&repo, env_name)
            && let Some((pinned, blocked)) = decide::active_rollback(&recs)
        {
            if rollback_pinned.is_none() {
                rollback_pinned = Some(pinned.to_owned());
            }
            if let Some(b) = blocked {
                stop_at.push(b.to_owned());
            }
        }
    }
    let not: Vec<String> = stop_at.iter().map(|d| format!("^{d}")).collect();
    let mut range = vec!["rev-list", head];
    range.extend(not.iter().map(String::as_str));
    let mut newer: std::collections::HashSet<String> = git(&range)?.lines().map(String::from).collect();
    if again {
        if let Some(pinned) = rollback_pinned {
            // Re-apply the active rollback target (never clobber it with a newer blocked deploy-* tag).
            println!("go {pinned}");
            return Ok(());
        }
        if !stop_at.is_empty() {
            let mut tips = vec!["merge-base", "--independent"];
            tips.extend(stop_at.iter().map(String::as_str));
            newer.extend(git(&tips)?.lines().map(String::from));
        }
    }
    // the commits main has pointed at: those with main's own runs, newest push first
    let mut first_run: std::collections::HashMap<String, u64> = std::collections::HashMap::new();
    for page in 1..=5 {
        let v = gh(&format!(
            "/repos/{repo}/actions/runs?branch=main&per_page=100&page={page}"
        ))?;
        let list = runs_of(&v);
        let n = list.len();
        for (sha, r) in list.into_iter().filter(|(_, r)| r.on_main) {
            if newer.contains(&sha) {
                let e = first_run.entry(sha).or_insert(r.id);
                *e = (*e).min(r.id);
            }
        }
        if n < 100 {
            break;
        }
    }
    let mut shas: Vec<(String, u64)> = first_run.into_iter().collect();
    shas.sort_by_key(|s| std::cmp::Reverse(s.1));
    let mut commits = Vec::new();
    for (sha, _) in shas.into_iter().take(30) {
        let mut runs = Vec::new();
        for page in 1..=10 {
            let list = runs_of(&gh(&format!(
                "/repos/{repo}/actions/runs?head_sha={sha}&per_page=100&page={page}"
            ))?);
            let n = list.len();
            runs.extend(list.into_iter().map(|(_, r)| r));
            if n < 100 {
                break;
            }
        }
        commits.push(decide::Commit { sha, runs });
    }
    match decide::pick(&ws, &commits) {
        decide::Pick::Go(sha) => println!("go {sha}"),
        decide::Pick::Nothing(None) => println!("nothing newer than what runs"),
        decide::Pick::Nothing(Some((sha, decide::Ready::Fail(f)))) => {
            bail!("red, and nothing older is ready: {sha} {}", f.join("; "))
        }
        decide::Pick::Nothing(Some((sha, r))) => println!("wait: the newest, {sha}, is {r:?}"),
    }
    Ok(())
}

fn previous_good_cmd(environment: &str, rest: &[&str]) -> Result<()> {
    let repo = env("GITHUB_REPOSITORY")?;
    let exclude = match rest {
        ["--exclude", sha] => Some(*sha),
        [] => None,
        _ => bail!("usage: aviary-deploy previous-good ENV [--exclude SHA]"),
    };
    let recs = deployment_records(&repo, environment)?;
    let Some(sha) = decide::previous_good(&recs, exclude) else {
        bail!("no previous known-good deployment found for environment {environment}");
    };
    println!("{sha}");
    Ok(())
}

fn main() -> Result<()> {
    let a: Vec<String> = std::env::args().skip(1).collect();
    match a.iter().map(String::as_str).collect::<Vec<_>>().as_slice() {
        ["tags", config, rest @ ..] => {
            let rev = rest.first().copied().unwrap_or("HEAD");
            let cfg: tags::Config = serde_json::from_str(&std::fs::read_to_string(config)?)?;
            let dir = std::path::Path::new(".");
            let t = tags::tags(&cfg, |p| tags::git_last(dir, rev, p))?;
            println!("{}", serde_json::to_string_pretty(&t)?);
        }
        ["missing", config, rev] => {
            // the parts the deploy builds first (missing.rs), one `<part with _>=<commit>` line each, for $GITHUB_OUTPUT
            let cfg: tags::Config = serde_json::from_str(&std::fs::read_to_string(config)?)?;
            let dir = std::path::Path::new(".");
            let commits = tags::commits(&cfg, |p| tags::git_last(dir, rev, p))?;
            let todo = missing::missing(&cfg, &commits, Some("aviary"), present)?;
            for (part, sha) in todo {
                println!("{}={sha}", part.replace('-', "_"));
            }
        }
        ["wait-built", config, rev] => wait_built(config, rev, &[])?,
        ["wait-built", config, rev, "--except", parts] => {
            wait_built(config, rev, &parts.split(',').collect::<Vec<_>>())?;
        }
        ["ready", head, workflows] => ready(head, workflows, false)?,
        ["ready", head, workflows, "--again"] => ready(head, workflows, true)?,
        ["previous-good", environment, rest @ ..] => previous_good_cmd(environment, rest)?,
        ["digests", tags] => {
            let mut out = BTreeMap::new();
            let mut missing = Vec::new();
            for (image, tag) in read_tags(tags)? {
                match retried(&format!("ghcr.io/de0ch/{image}:{tag}"), || {
                    registry::digest(&image, &tag)
                })? {
                    Some(d) => {
                        out.insert(image, serde_json::json!({"tag": tag, "digest": d}));
                    }
                    None => missing.push(format!("ghcr.io/de0ch/{image}:{tag}")),
                }
            }
            if !missing.is_empty() {
                bail!("not built: {}", missing.join(", "));
            }
            println!("{}", serde_json::to_string_pretty(&out)?);
        }
        ["set", kustomization, tags] => {
            let text = std::fs::read_to_string(kustomization)?;
            std::fs::write(kustomization, kustomize::set_tags(&text, &read_tags(tags)?)?)?;
        }
        ["fabric", dir, tags, digests] => {
            let tag_of = read_tags(tags)?;
            let digest_of: BTreeMap<String, String> =
                serde_json::from_str::<BTreeMap<String, serde_json::Value>>(&std::fs::read_to_string(digests)?)?
                    .into_iter()
                    .filter_map(|(k, v)| v["digest"].as_str().map(|d| (k, d.to_string())))
                    .collect();
            let dir = std::path::Path::new(dir);
            let kust = dir.join("kustomization.yaml");
            std::fs::write(
                &kust,
                kustomize::set_images(&std::fs::read_to_string(&kust)?, &tag_of, &digest_of)?,
            )?;
            let Some(aviary) = tag_of.get("sandboxd") else {
                bail!("no tag for sandboxd")
            };
            let Some(sandbox_digest) = digest_of.get("hermit-sandbox") else {
                bail!("no digest for hermit-sandbox")
            };
            let h = dir.join("hermit.json");
            std::fs::write(
                &h,
                yyc::hermit_json(&std::fs::read_to_string(&h)?, aviary, sandbox_digest)?,
            )?;
            std::fs::write(dir.join("gateway.release"), format!("aviary-{aviary}\n"))?;
        }
        ["yyc", dir, tags] => {
            let t = read_tags(tags)?;
            let dir = std::path::Path::new(dir);
            let k = dir.join("kustomization.yaml");
            std::fs::write(&k, kustomize::set_tags(&std::fs::read_to_string(&k)?, &t)?)?;
            let Some(aviary) = t.get("sandboxd") else {
                bail!("no tag for sandboxd")
            };
            let Some(digest) = registry::digest("hermit-sandbox", aviary)? else {
                bail!("not built: ghcr.io/de0ch/hermit-sandbox:{aviary}")
            };
            let h = dir.join("hermit/hermit.json");
            std::fs::write(&h, yyc::hermit_json(&std::fs::read_to_string(&h)?, aviary, &digest)?)?;
            std::fs::write(dir.join("hermit/gateway.release"), format!("aviary-{aviary}\n"))?;
        }
        _ => bail!(
            "usage: aviary-deploy tags CONFIG [REV] | missing CONFIG REV | wait-built CONFIG REV [--except PARTS] | ready HEAD WORKFLOWS [--again] | digests TAGS | set KUSTOMIZATION TAGS | yyc DIR TAGS"
        ),
    }
    Ok(())
}
