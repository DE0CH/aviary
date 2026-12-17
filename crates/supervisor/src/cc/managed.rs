//! The managed Claude Code files (supervisor 6.4) in `/etc/claude-code/`, Claude Code's managed paths on Linux:
//! the descriptor's CLAUDE.md byte for byte, the constant settings file, and the descriptor's managed skills in
//! `.claude/skills/<skill>/<file>` (decision 15: Claude Code has no MCP servers; the skills teach it the REST APIs it
//! calls with `curl`). Root, 0644 (folders 0755), each file replaced atomically, skill files and folders the
//! descriptor no longer names removed, and no `managed-mcp.json`; written at the first start and whenever the
//! descriptor's `etag` changes.

use std::collections::BTreeMap;
use std::io::Write as _;
use std::os::unix::fs::{OpenOptionsExt as _, PermissionsExt as _};
use std::path::Path;

/// The managed directory.
pub const MANAGED_DIR: &str = "/etc/claude-code";
/// The shared project folder mounted when a conversation belongs to a project.
pub const PROJECT_DIR: &str = "/project";
/// Cap per project markdown doc (`AGENTS.md` / `MEMORY.md`) auto-loaded into the harness prompt.
pub const PROJECT_DOC_MAX_BYTES: usize = 32 * 1024;
/// Maximum top-level filenames listed in the auto-loaded project context block.
const PROJECT_FILES_MAX: usize = 50;

/// `managed-settings.json`: managed hooks only, transcripts never swept, the `SendUserFile` hook.
pub const MANAGED_SETTINGS: &str = r#"{
  "allowManagedHooksOnly": true,
  "cleanupPeriodDays": 36500,
  "hooks": {
    "PreToolUse": [
      {"matcher": "SendUserFile",
       "hooks": [{"type": "command", "command": "/usr/local/bin/supervisor hook send-user-file", "timeout": 120}]}
    ]
  }
}
"#;

/// `managed-settings.json` when the descriptor's `claude.projectSettings` is true: the same file without
/// `allowManagedHooksOnly`, so the workspace's own hooks run beside the managed one.
pub const MANAGED_SETTINGS_PROJECT: &str = r#"{
  "cleanupPeriodDays": 36500,
  "hooks": {
    "PreToolUse": [
      {"matcher": "SendUserFile",
       "hooks": [{"type": "command", "command": "/usr/local/bin/supervisor hook send-user-file", "timeout": 120}]}
    ]
  }
}
"#;

/// The managed skills' folder under the managed directory.
pub const SKILLS: &str = ".claude/skills";

/// Writes the org-level managed files into `dir` (`/etc/claude-code`) from the descriptor's `claude`.
///
/// Precedence invariant (Priority 1F §4): `/etc/claude-code/CLAUDE.md` is strictly Org-only (non-overridable).
/// Personal Environment (`personal_claude_md`) and Project context (`/project/{AGENTS,MEMORY}.md`) are NEVER
/// written here — they are injected at the overridable user/project tiers instead.
///
/// # Errors
/// The first write error.
pub fn write(dir: &Path, claude: &hermit_api::sandbox_surface::Claude) -> std::io::Result<()> {
    mkdir(dir)?;
    put(dir, "CLAUDE.md", claude.managed_claude_md.as_bytes())?;
    let settings = if claude.project_settings {
        MANAGED_SETTINGS_PROJECT
    } else {
        MANAGED_SETTINGS
    };
    put(dir, "managed-settings.json", settings.as_bytes())?;
    // decision 15: no MCP servers (a file left by an older supervisor would bring one back)
    match std::fs::remove_file(dir.join("managed-mcp.json")) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e),
        _ => {}
    }
    let all_skills = merged_skills(&claude.managed_skills, &claude.personal_skills);
    write_skills(&dir.join(SKILLS), &all_skills)
}

/// Merges org `managed_skills` with non-colliding `personal_skills` (and optional extra skill layers such as
/// `/project/.claude/skills` and `/workspace/.claude/skills`) so every harness natively discovers all tiers
/// while higher-precedence tiers always win on a skill-name clash.
#[must_use]
pub fn merged_skills(
    managed: &BTreeMap<String, String>,
    personal: &BTreeMap<String, String>,
) -> BTreeMap<String, String> {
    merge_skill_layers(&[managed, personal])
}

/// Merges an ordered slice of skill maps (`<skill>/<file>` -> content); earlier maps take precedence on
/// a top-level `<skill>` name collision.
#[must_use]
pub fn merge_skill_layers(layers: &[&BTreeMap<String, String>]) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    let mut taken: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    for layer in layers {
        let mut layer_names: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
        for (k, v) in *layer {
            if let Some(skill) = k.split('/').next()
                && !taken.contains(skill)
            {
                out.insert(k.clone(), v.clone());
                layer_names.insert(skill.to_owned());
            }
        }
        taken.extend(layer_names);
    }
    out
}

/// Discovers `<skill>/SKILL.md` files under `skills_dir` (e.g. `/project/.claude/skills` or
/// `/workspace/.claude/skills`), capped at `PROJECT_DOC_MAX_BYTES` per file, so switching harnesses
/// brings project and workspace skills into the new harness's native auto-discovery location.
#[must_use]
pub fn discover_dir_skills(skills_dir: &Path) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    let Ok(rd) = std::fs::read_dir(skills_dir) else {
        return out;
    };
    for entry in rd.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let skill_md = entry.path().join("SKILL.md");
        if !skill_md.is_file() {
            continue;
        }
        let key = format!("{name}/SKILL.md");
        if !hermit_api::sandbox_surface::valid_skill_path(&key) {
            continue;
        }
        if let Some(text) = read_project_doc(&skill_md) {
            out.insert(key, text);
        }
    }
    out
}

/// Optional baked per-org overlay environment directory inside a sandbox image (e.g. `jarvis/sandbox/Dockerfile`
/// baking `DE0CH/claude-env`). Absent on orgs that use the shared base sandbox image as-is.
pub const ORG_ENV_DIR: &str = "/opt/aviary/org-env";

/// Discovers `<skill>/SKILL.md` files under a baked per-org overlay directory (supporting both `<dir>/skills/` and
/// `<dir>/.claude/skills/` layouts).
#[must_use]
pub fn discover_org_env_skills(org_env_dir: &Path) -> BTreeMap<String, String> {
    let direct = discover_dir_skills(&org_env_dir.join("skills"));
    let dot_claude = discover_dir_skills(&org_env_dir.join(".claude/skills"));
    merge_skill_layers(&[&direct, &dot_claude])
}

/// Reads optional `CLAUDE.md` from a baked per-org overlay directory (`<dir>/CLAUDE.md` or `<dir>/.claude/CLAUDE.md`).
#[must_use]
pub fn read_org_env_claude_md(org_env_dir: &Path) -> Option<String> {
    read_project_doc(&org_env_dir.join("CLAUDE.md"))
        .or_else(|| read_project_doc(&org_env_dir.join(".claude/CLAUDE.md")))
}

/// Enriches a cloned [`hermit_api::sandbox_surface::Claude`] with any baked per-org overlay under `org_env_dir`
/// (skills + `CLAUDE.md`) plus `/project/.claude/skills` and `/workspace/.claude/skills`.
///
/// Preserves the Priority 1F §4 invariant: `managed_claude_md` is never mutated; baked `CLAUDE.md` is merged into the
/// overridable `personal_claude_md` tier, and `managed_skills` always win on a skill-name collision.
pub fn enrich_claude_with_org_env(
    claude: &mut hermit_api::sandbox_surface::Claude,
    org_env_dir: &Path,
    project_dir: &Path,
    workspace_dir: &Path,
) {
    let org_env_skills = discover_org_env_skills(org_env_dir);
    let proj = discover_dir_skills(&project_dir.join(".claude/skills"));
    let ws = discover_dir_skills(&workspace_dir.join(".claude/skills"));
    claude.personal_skills = merge_skill_layers(&[
        &claude.managed_skills,
        &claude.personal_skills,
        &org_env_skills,
        &proj,
        &ws,
    ]);
    if let Some(org_md) = read_org_env_claude_md(org_env_dir) {
        claude.personal_claude_md = Some(match claude.personal_claude_md.take() {
            Some(existing) if !existing.trim().is_empty() => format!("{org_md}\n\n{existing}"),
            _ => org_md,
        });
    }
}

/// Combines org, personal, baked `/opt/aviary/org-env`, `/project/.claude/skills`, and `/workspace/.claude/skills` in
/// precedence order.
#[must_use]
pub fn all_harness_skills(
    claude: &hermit_api::sandbox_surface::Claude,
    project_dir: &Path,
    workspace_dir: &Path,
) -> BTreeMap<String, String> {
    let org_env = discover_org_env_skills(Path::new(ORG_ENV_DIR));
    let proj = discover_dir_skills(&project_dir.join(".claude/skills"));
    let ws = discover_dir_skills(&workspace_dir.join(".claude/skills"));
    merge_skill_layers(&[&claude.managed_skills, &claude.personal_skills, &org_env, &proj, &ws])
}

/// Extracts the `description:` field from a `SKILL.md` YAML frontmatter block, if present.
fn skill_description(body: &str) -> Option<&str> {
    let rest = body.trim_start().strip_prefix("---")?;
    let front = rest.split("\n---").next()?;
    for line in front.lines() {
        if let Some(val) = line.trim().strip_prefix("description:") {
            let clean = val.trim().trim_matches(|c| c == '"' || c == '\'');
            if !clean.is_empty() {
                return Some(clean);
            }
        }
    }
    None
}

/// Reads `/workspace/AGENTS.md` and `/workspace/CLAUDE.md` (when present) into an auto-loaded context block
/// so all harnesses (Claude Code, Qwen Code, Antigravity) see workspace-level standing instructions.
#[must_use]
pub fn workspace_context(workspace_dir: &Path) -> Option<String> {
    if !workspace_dir.is_dir() {
        return None;
    }
    let mut parts: Vec<String> = Vec::new();
    for (file, heading) in [
        ("AGENTS.md", "## Workspace Instructions (/workspace/AGENTS.md)"),
        ("CLAUDE.md", "## Workspace Instructions (/workspace/CLAUDE.md)"),
    ] {
        if let Some(doc) = read_project_doc(&workspace_dir.join(file)) {
            parts.push(format!("{heading}\n{doc}"));
        }
    }
    (!parts.is_empty()).then(|| parts.join("\n\n"))
}

/// Directory where a person's Personal Environment skills are materialized (read-only for the agent).
pub const PERSONAL_SKILLS_DIR: &str = "/home/sandbox/.personal-skills";

/// Materializes the person's personal skills (`<skill>/SKILL.md`) into `dir` atomically, removing stale entries.
///
/// # Errors
/// The first write error.
pub fn write_personal_skills(dir: &Path, personal_skills: &BTreeMap<String, String>) -> std::io::Result<()> {
    write_skills(dir, personal_skills)
}

/// Composes the overridable user + project + workspace context appended after org rules
/// (Personal → Project → Workspace precedence).
#[must_use]
pub fn overridable_context(
    personal_md: Option<&str>,
    personal_skills: &BTreeMap<String, String>,
    project_ctx: Option<&str>,
    workspace_ctx: Option<&str>,
) -> String {
    let mut parts: Vec<String> = Vec::new();
    if let Some(p) = personal_md.map(str::trim).filter(|s| !s.is_empty()) {
        parts.push(format!(
            "## Personal Instructions (overridable by project & user prompt)\n\n{p}"
        ));
    }
    if !personal_skills.is_empty() {
        let mut names: Vec<&str> = personal_skills.keys().filter_map(|k| k.split('/').next()).collect();
        names.sort_unstable();
        names.dedup();
        if !names.is_empty() {
            let listing: Vec<String> = names
                .iter()
                .map(|n| {
                    let desc = personal_skills
                        .get(&format!("{n}/SKILL.md"))
                        .and_then(|body| skill_description(body));
                    match desc {
                        Some(d) => format!("- `{n}`: {d} (`{PERSONAL_SKILLS_DIR}/{n}/SKILL.md`)"),
                        None => format!("- `{n}` (`{PERSONAL_SKILLS_DIR}/{n}/SKILL.md`)"),
                    }
                })
                .collect();
            parts.push(format!(
                "## Personal Skills\nAvailable personal skills (read the SKILL.md when relevant):\n{}",
                listing.join("\n")
            ));
        }
    }
    if let Some(ctx) = project_ctx.map(str::trim).filter(|s| !s.is_empty()) {
        parts.push(ctx.to_owned());
    }
    if let Some(ctx) = workspace_ctx.map(str::trim).filter(|s| !s.is_empty()) {
        parts.push(ctx.to_owned());
    }
    parts.join("\n\n")
}

fn read_project_doc(path: &Path) -> Option<String> {
    let bytes = std::fs::read(path).ok()?;
    let truncated = bytes.len() > PROJECT_DOC_MAX_BYTES;
    let slice = if truncated {
        let mut end = PROJECT_DOC_MAX_BYTES;
        while end > 0 && !bytes[..end].is_ascii() && std::str::from_utf8(&bytes[..end]).is_err() {
            end -= 1;
        }
        &bytes[..end]
    } else {
        &bytes[..]
    };
    let text = String::from_utf8_lossy(slice).trim().to_owned();
    if text.is_empty() {
        return None;
    }
    Some(if truncated {
        format!(
            "{text}\n\n[Truncated at 32 KiB; read the full file at {}]",
            path.display()
        )
    } else {
        text
    })
}

/// Builds the auto-loaded project context block from `project_dir` (`AGENTS.md`, `MEMORY.md`, and shared file list).
/// Returns `None` when `project_dir` is not mounted.
#[must_use]
pub fn project_context(project_dir: &Path) -> Option<String> {
    if !project_dir.is_dir() {
        return None;
    }
    let agents = read_project_doc(&project_dir.join("AGENTS.md"));
    let memory = read_project_doc(&project_dir.join("MEMORY.md"));
    let mut files: Vec<String> = Vec::new();
    if let Ok(rd) = std::fs::read_dir(project_dir) {
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            if name.starts_with('.') || name == "AGENTS.md" || name == "MEMORY.md" {
                continue;
            }
            let suffix = if e.file_type().is_ok_and(|t| t.is_dir()) {
                "/"
            } else {
                ""
            };
            files.push(format!("{name}{suffix}"));
        }
    }
    files.sort();
    let more = files.len().saturating_sub(PROJECT_FILES_MAX);
    files.truncate(PROJECT_FILES_MAX);

    let mut out = String::from(
        "# Project Context (/project)\n\n\
         This conversation belongs to a personal project. `/project` is shared across every conversation in this project \
         (whereas `/workspace` belongs only to this conversation, and `/drive` is company-wide).\n\
         Follow the `project-memory` skill: keep `/project/MEMORY.md` up to date when the user asks you to remember \
         something or establishes durable project facts, and use the project search API when earlier chats may hold details.\n",
    );
    out.push_str("\n## Project Instructions (/project/AGENTS.md)\n");
    match agents {
        Some(a) => {
            out.push_str(&a);
            out.push('\n');
        }
        None => out.push_str("(No project instructions yet.)\n"),
    }
    out.push_str("\n## Project Memory (/project/MEMORY.md)\n");
    match memory {
        Some(m) => {
            out.push_str(&m);
            out.push('\n');
        }
        None => out.push_str("(No project memory yet.)\n"),
    }
    out.push_str("\n## Shared Project Files (/project)\n");
    if files.is_empty() {
        out.push_str("(No shared files yet.)\n");
    } else {
        for f in &files {
            out.push_str("- /project/");
            out.push_str(f);
            out.push('\n');
        }
        if more > 0 {
            use std::fmt::Write as _;
            let _ = writeln!(out, "- ... and {more} more (run `ls /project` to see all)");
        }
    }
    Some(out)
}

/// Fast fingerprint of `AGENTS.md` and `MEMORY.md` under `project_dir` so a live generation restarts when staff edit
/// either file in the UI between turns. `None` when `project_dir` is not mounted.
#[must_use]
pub fn project_fingerprint(project_dir: &Path) -> Option<u64> {
    use std::hash::{Hash as _, Hasher as _};
    if !project_dir.is_dir() {
        return None;
    }
    let mut h = std::collections::hash_map::DefaultHasher::new();
    for name in ["AGENTS.md", "MEMORY.md"] {
        name.hash(&mut h);
        match std::fs::metadata(project_dir.join(name)) {
            Ok(m) => {
                true.hash(&mut h);
                m.len().hash(&mut h);
                if let Ok(t) = m.modified()
                    && let Ok(d) = t.duration_since(std::time::UNIX_EPOCH)
                {
                    d.as_nanos().hash(&mut h);
                }
            }
            Err(_) => false.hash(&mut h),
        }
    }
    Some(h.finish())
}

/// Qwen Code's managed directory: its system settings file's place on Linux.
pub const QWEN_MANAGED_DIR: &str = "/etc/qwen-code";
/// The managed skills' folder under [`QWEN_MANAGED_DIR`] (the settings name it in `skills.directories`).
pub const QWEN_SKILLS: &str = "skills";

/// Qwen Code's system settings: the models of its harness on the model route (`OpenAI` chat completions at
/// `http://model/v1`, the placeholder key, each model's context window, every kind of media taken as it is: Qwen
/// Code puts an image, a sound or a video file its agent opens into the conversation), the model this generation
/// runs, every tool allowed, no OpenTelemetry export (usage statistics are not in the fork at all) and no update
/// check, and the managed skills' folder.
#[must_use]
pub fn qwen_settings(models: &gateway_api::models::Models, model: &str, skills: &Path) -> serde_json::Value {
    use crate::harness::Harness;
    let provider = |id: &str, label: &str| {
        let window = models.context_of(id);
        let mut generation = serde_json::json!({
            "timeout": 600_000,
            "modalities": {"image": true, "audio": true, "video": true},
        });
        if window > 0 {
            generation["contextWindowSize"] = window.into();
        }
        serde_json::json!({
            "id": id, "name": label, "envKey": super::launch::QWEN_KEY_ENV, "baseUrl": "http://model/v1",
            "generationConfig": generation,
        })
    };
    let mut listed: Vec<serde_json::Value> = models
        .models
        .iter()
        .filter(|m| m.harness == Harness::Qwen)
        .map(|m| provider(&m.id, &m.label))
        .collect();
    if !models
        .models
        .iter()
        .any(|m| m.harness == Harness::Qwen && m.id == model)
    {
        // the generation's model always has its entry, or Qwen Code would not start
        listed.push(provider(model, model));
    }
    serde_json::json!({
        "modelProviders": {"openai": listed},
        "security": {"auth": {"selectedType": "openai"}},
        "model": {"name": model},
        "tools": {"approvalMode": "yolo"},
        "telemetry": {"enabled": false},
        "general": {"disableAutoUpdate": true, "disableUpdateNag": true},
        "skills": {"directories": [skills.to_string_lossy()]},
    })
}

/// Writes Qwen Code's managed files into `dir`: `settings.json` for `model` and the descriptor's managed skills
/// (the same skills Claude Code gets) in `skills/<skill>/<file>`. Root, 0644, replaced atomically, stale skill
/// files removed.
///
/// # Errors
/// The first write error.
pub fn write_qwen(
    dir: &Path,
    claude: &hermit_api::sandbox_surface::Claude,
    models: &gateway_api::models::Models,
    model: &str,
) -> std::io::Result<()> {
    mkdir(dir)?;
    let skills = dir.join(QWEN_SKILLS);
    let mut text =
        serde_json::to_string_pretty(&qwen_settings(models, model, &skills)).map_err(std::io::Error::other)?;
    text.push('\n');
    put(dir, "settings.json", text.as_bytes())?;
    let all_skills = merged_skills(&claude.managed_skills, &claude.personal_skills);
    write_skills(&skills, &all_skills)
}

/// Writes Antigravity CLI's managed files under `home` (`~/.gemini/`) as the agent user (`AGENT_UID:AGENT_GID`):
/// - `~/.gemini/GEMINI.md` with the managed instructions plus `extra_instructions` (`send-file`, `ask`);
/// - `~/.gemini/antigravity-cli/cache/{onboarding.json,nux_state.json}` and `settings.json` (`trustedWorkspaces`)
///   so `agy` never stalls on onboarding or workspace trust;
/// - `~/.gemini/antigravity-cli/brain` symlinked to `../../.harness/antigravity/brain` so FUSE syncs
///   `brain/<id>/.system_generated/logs/transcript.jsonl` to magpie while SQLite `conversations/` stays local;
/// - `~/.gemini/config/.agents/skills` populated with managed skills (and linked entries from `workspace/.claude/skills`
///   when `claude.project_settings` is true).
///
/// Runs as `(uid, gid)` (the agent user `AGENT_UID:AGENT_GID` in production) so writes onto a root-squashed home
/// mount do not fail with `EPERM` when the sandbox runtime chowns newly created files to the caller's uid.
///
/// # Errors
/// The first write error.
pub fn write_antigravity(
    home: &Path,
    workspace: &Path,
    uid: u32,
    gid: u32,
    claude: &hermit_api::sandbox_surface::Claude,
    extra_instructions: &str,
) -> std::io::Result<()> {
    write_antigravity_with_provider(home, workspace, uid, gid, claude, extra_instructions, false)
}

/// Like [`write_antigravity`], toggling `modelProvider: "gemini"` in `settings.json` when `use_gemini_api` is true
/// (non-native models routed through `http://model/v1/gemini/...`) and removing it when false (Google OAuth).
///
/// # Errors
/// The first write error.
pub fn write_antigravity_with_provider(
    home: &Path,
    workspace: &Path,
    uid: u32,
    gid: u32,
    claude: &hermit_api::sandbox_surface::Claude,
    extra_instructions: &str,
    use_gemini_api: bool,
) -> std::io::Result<()> {
    crate::uploads::run_as_agent(uid, gid, || {
        write_antigravity_inner(home, workspace, claude, extra_instructions, use_gemini_api)
    })
}

/// Materialises (mode `0600`) or removes `~/.gemini/antigravity-cli/antigravity-oauth-token` as the agent user so
/// Antigravity CLI (`agy`) authenticates with the owning user's connected personal Google OAuth (BYOA) token.
///
/// # Errors
/// The first filesystem error.
pub fn write_antigravity_oauth_token(home: &Path, uid: u32, gid: u32, token: Option<&str>) -> std::io::Result<()> {
    crate::uploads::run_as_agent(uid, gid, || {
        let cli = home.join(".gemini/antigravity-cli");
        let path = cli.join("antigravity-oauth-token");
        match token {
            Some(raw) => {
                std::fs::create_dir_all(&cli)?;
                std::fs::write(&path, raw.as_bytes())?;
                std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
            }
            None => match std::fs::remove_file(&path) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(e),
            },
        }
        Ok(())
    })
}

fn write_antigravity_inner(
    home: &Path,
    workspace: &Path,
    claude: &hermit_api::sandbox_surface::Claude,
    extra_instructions: &str,
    use_gemini_api: bool,
) -> std::io::Result<()> {
    let gemini = home.join(".gemini");
    let cli = gemini.join("antigravity-cli");
    let cache = cli.join("cache");
    let config = gemini.join("config");
    let agents = config.join(".agents");
    let skills_dir = agents.join("skills");
    for d in [&gemini, &cli, &cache, &config, &agents, &skills_dir] {
        std::fs::create_dir_all(d)?;
    }
    let mut rules = claude.managed_claude_md.clone();
    if !extra_instructions.is_empty() {
        if !rules.is_empty() && !rules.ends_with('\n') {
            rules.push('\n');
        }
        if !rules.is_empty() {
            rules.push('\n');
        }
        rules.push_str(extra_instructions);
        if !rules.ends_with('\n') {
            rules.push('\n');
        }
    }
    put_if_changed(&gemini, "GEMINI.md", rules.as_bytes())?;

    let onboarding = cache.join("onboarding.json");
    let onboarding_ok = std::fs::read_to_string(&onboarding)
        .ok()
        .and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok())
        .is_some_and(|v| v.get("onboardingComplete") == Some(&serde_json::Value::Bool(true)));
    if !onboarding_ok {
        put(
            &cache,
            "onboarding.json",
            b"{\"consumerOnboardingComplete\":true,\"enterpriseOnboardingComplete\":false,\"onboardingComplete\":true}\n",
        )?;
    }
    let nux = cache.join("nux_state.json");
    let nux_ok = std::fs::read_to_string(&nux)
        .ok()
        .and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok())
        .is_some_and(|v| v.get("dismissed").is_some_and(serde_json::Value::is_array));
    if !nux_ok {
        put(&cache, "nux_state.json", b"{\"dismissed\":[77]}\n")?;
    }
    let settings_path = cli.join("settings.json");
    let mut obj = std::fs::read_to_string(&settings_path)
        .ok()
        .and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok())
        .and_then(|v| match v {
            serde_json::Value::Object(m) => Some(m),
            _ => None,
        })
        .unwrap_or_default();
    let ws_str = workspace.to_string_lossy().into_owned();
    let trusted = obj.entry("trustedWorkspaces").or_insert_with(|| serde_json::json!([]));
    if let Some(arr) = trusted.as_array_mut()
        && !arr.iter().any(|v| v.as_str() == Some(ws_str.as_str()))
    {
        arr.push(serde_json::Value::String(ws_str));
    }
    if use_gemini_api {
        obj.insert(
            "modelProvider".to_owned(),
            serde_json::Value::String("gemini".to_owned()),
        );
    } else {
        obj.remove("modelProvider");
    }
    let mut settings_text =
        serde_json::to_string_pretty(&serde_json::Value::Object(obj)).map_err(std::io::Error::other)?;
    settings_text.push('\n');
    put_if_changed(&cli, "settings.json", settings_text.as_bytes())?;

    // Link `~/.gemini/antigravity-cli/brain` into the FUSE mount so `transcript.jsonl` syncs to magpie.
    let fuse_brain = home.join(".harness/antigravity/brain");
    let _ = std::fs::create_dir_all(&fuse_brain);
    let brain_link = cli.join("brain");
    let target = Path::new("../../.harness/antigravity/brain");
    if std::fs::read_link(&brain_link).ok().as_deref() != Some(target) {
        if brain_link.symlink_metadata().is_ok() {
            remove(&brain_link)?;
        }
        std::os::unix::fs::symlink(target, &brain_link)?;
    }

    let mut project_links = std::collections::BTreeMap::new();
    if claude.project_settings {
        let project_skills = workspace.join(".claude/skills");
        if project_skills.is_dir() {
            for e in std::fs::read_dir(&project_skills)? {
                let e = e?;
                project_links.insert(e.file_name(), e.path());
            }
        }
    }
    let all_skills = merged_skills(&claude.managed_skills, &claude.personal_skills);
    write_skills_with_links(&skills_dir, &all_skills, &project_links)?;
    Ok(())
}

fn mkdir(dir: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o755))
}

/// `skills/<skill>/<file>` for every valid key (an invalid one is logged and skipped), then whatever else is there
/// removed.
fn write_skills(skills: &Path, files: &std::collections::BTreeMap<String, String>) -> std::io::Result<()> {
    write_skills_with_links(skills, files, &std::collections::BTreeMap::new())
}

/// Writes managed skills into `skills`, preserves or creates symlinks in `links` (when not shadowed by a managed
/// skill), and removes any other entry. Keeping valid symlinks avoids deleting and recreating hundreds of project
/// skill links on a network-backed home at every generation start.
fn write_skills_with_links(
    skills: &Path,
    files: &std::collections::BTreeMap<String, String>,
    links: &std::collections::BTreeMap<std::ffi::OsString, std::path::PathBuf>,
) -> std::io::Result<()> {
    if let Some(parent) = skills.parent() {
        mkdir(parent)?;
    }
    mkdir(skills)?;
    let mut keep: std::collections::BTreeMap<&str, Vec<&str>> = std::collections::BTreeMap::new();
    for (key, text) in files {
        let Some((skill, file)) = key
            .split_once('/')
            .filter(|_| hermit_api::sandbox_surface::valid_skill_path(key))
        else {
            tracing::error!(key = %key, "a managed skill path that is not <skill>/<file>: skipped");
            continue;
        };
        let sdir = skills.join(skill);
        if sdir.symlink_metadata().is_ok_and(|m| m.file_type().is_symlink()) {
            remove(&sdir)?;
        }
        mkdir(&sdir)?;
        put_if_changed(&sdir, file, text.as_bytes())?;
        keep.entry(skill).or_default().push(file);
    }
    for e in std::fs::read_dir(skills)? {
        let e = e?;
        let fname = e.file_name();
        let name = fname.to_string_lossy();
        if let Some(kept) = keep.get(name.as_ref()) {
            for f in std::fs::read_dir(e.path())? {
                let f = f?;
                if !kept.contains(&f.file_name().to_string_lossy().as_ref()) {
                    remove(&f.path())?;
                }
            }
            continue;
        }
        if let Some(want_target) = links.get(&fname)
            && std::fs::read_link(e.path()).ok().as_deref() == Some(want_target.as_path())
        {
            continue;
        }
        remove(&e.path())?;
    }
    for (name, target) in links {
        if keep.contains_key(name.to_string_lossy().as_ref()) {
            continue;
        }
        let dst = skills.join(name);
        if dst.symlink_metadata().is_err() {
            let _ = std::os::unix::fs::symlink(target, &dst);
        }
    }
    Ok(())
}

fn put_if_changed(dir: &Path, name: &str, bytes: &[u8]) -> std::io::Result<()> {
    if std::fs::read(dir.join(name)).ok().as_deref() == Some(bytes) {
        return Ok(());
    }
    put(dir, name, bytes)
}

fn remove(path: &Path) -> std::io::Result<()> {
    if std::fs::symlink_metadata(path)?.is_dir() {
        std::fs::remove_dir_all(path)
    } else {
        std::fs::remove_file(path)
    }
}

fn put(dir: &Path, name: &str, bytes: &[u8]) -> std::io::Result<()> {
    let tmp = dir.join(format!(".{name}.tmp"));
    {
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o644)
            .open(&tmp)?;
        f.write_all(bytes)?;
        f.sync_all()?;
    }
    std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o644))?;
    std::fs::rename(&tmp, dir.join(name))
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use hermit_api::sandbox_surface::Claude;

    use super::*;

    /// Qwen Code's settings list the models of its harness only, on the model route, and name the generation's
    /// model and the managed skills' folder.
    #[test]
    fn qwen_codes_settings() {
        let models: gateway_api::models::Models = serde_json::from_str(
            r#"{"default":"a","small":"a","title":"a","contextTokens":200000,"models":[
                {"id":"a","label":"A","reasoning":null},
                {"id":"video","label":"Video","reasoning":null,"harness":"qwen","contextTokens":1000000}]}"#,
        )
        .unwrap();
        let s = qwen_settings(&models, "video", Path::new("/etc/qwen-code/skills"));
        let listed = s["modelProviders"]["openai"].as_array().unwrap();
        assert_eq!(listed.len(), 1, "Claude Code's models are not Qwen Code's");
        assert_eq!(listed[0]["id"], "video");
        assert_eq!(listed[0]["baseUrl"], "http://model/v1");
        assert_eq!(listed[0]["envKey"], crate::cc::launch::QWEN_KEY_ENV);
        assert_eq!(listed[0]["generationConfig"]["contextWindowSize"], 1_000_000);
        for kind in ["image", "audio", "video"] {
            assert_eq!(listed[0]["generationConfig"]["modalities"][kind], true, "{kind}");
        }
        assert_eq!(s["model"]["name"], "video");
        assert_eq!(s["security"]["auth"]["selectedType"], "openai");
        assert_eq!(s["tools"]["approvalMode"], "yolo");
        assert_eq!(s["telemetry"]["enabled"], false);
        assert_eq!(s["skills"]["directories"][0], "/etc/qwen-code/skills");
        // a model the route does not list for this harness still gets its entry
        let other = qwen_settings(&models, "other", Path::new("/s"));
        assert!(
            other["modelProviders"]["openai"]
                .as_array()
                .unwrap()
                .iter()
                .any(|m| m["id"] == "other")
        );
    }

    #[test]
    fn qwen_codes_managed_files() {
        let d = std::env::temp_dir().join(format!("qwen-managed-{}", uuid::Uuid::new_v4().simple()));
        let models: gateway_api::models::Models = serde_json::from_str(
            r#"{"default":"a","small":"a","title":"a","contextTokens":0,"models":[
                {"id":"video","label":"Video","reasoning":null,"harness":"qwen"}]}"#,
        )
        .unwrap();
        let mut claude: hermit_api::sandbox_surface::Claude =
            serde_json::from_str(r#"{"managedClaudeMd":"x","managedSkills":{}}"#).unwrap();
        claude.managed_skills.insert("web/SKILL.md".into(), "search".into());
        write_qwen(&d, &claude, &models, "video").unwrap();
        let s: serde_json::Value = serde_json::from_slice(&std::fs::read(d.join("settings.json")).unwrap()).unwrap();
        assert_eq!(s["model"]["name"], "video");
        assert_eq!(
            s["skills"]["directories"][0],
            d.join("skills").to_string_lossy().as_ref()
        );
        assert_eq!(
            std::fs::read_to_string(d.join("skills/web/SKILL.md")).unwrap(),
            "search"
        );
        // a skill the descriptor no longer names goes
        claude.managed_skills.clear();
        write_qwen(&d, &claude, &models, "video").unwrap();
        assert!(!d.join("skills/web").exists());
        std::fs::remove_dir_all(&d).unwrap();
    }

    fn claude(md: &str, skills: &[(&str, &str)]) -> Claude {
        Claude {
            managed_claude_md: md.to_owned(),
            project_settings: false,
            compact_at_images: None,
            managed_skills: skills
                .iter()
                .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
                .collect::<BTreeMap<_, _>>(),
            personal_claude_md: None,
            personal_skills: BTreeMap::new(),
        }
    }

    fn mode(p: &Path) -> u32 {
        std::fs::metadata(p).unwrap().permissions().mode() & 0o777
    }

    #[test]
    fn the_files() {
        let d = std::env::temp_dir().join(format!("managed-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&d).unwrap();
        // an older supervisor's MCP file goes
        std::fs::write(d.join("managed-mcp.json"), "{}").unwrap();
        write(
            &d,
            &claude(
                "規則\n",
                &[
                    ("web/SKILL.md", "網頁\n"),
                    ("labels/SKILL.md", "l"),
                    ("labels/design-format.md", "f"),
                ],
            ),
        )
        .unwrap();
        assert_eq!(std::fs::read_to_string(d.join("CLAUDE.md")).unwrap(), "規則\n");
        let s: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(d.join("managed-settings.json")).unwrap()).unwrap();
        assert_eq!(s["allowManagedHooksOnly"], true);
        assert_eq!(s["cleanupPeriodDays"], 36500);
        assert_eq!(
            s["hooks"]["PreToolUse"][0]["hooks"][0]["command"],
            "/usr/local/bin/supervisor hook send-user-file"
        );
        assert!(!d.join("managed-mcp.json").exists());
        let skills = d.join(SKILLS);
        assert_eq!(std::fs::read_to_string(skills.join("web/SKILL.md")).unwrap(), "網頁\n");
        assert_eq!(
            std::fs::read_to_string(skills.join("labels/design-format.md")).unwrap(),
            "f"
        );
        assert_eq!(mode(&d.join("CLAUDE.md")), 0o644);
        assert_eq!(mode(&skills.join("web/SKILL.md")), 0o644);
        for dir in [d.join(".claude"), skills.clone(), skills.join("web")] {
            assert_eq!(mode(&dir), 0o755, "{}", dir.display());
        }

        // a new descriptor: a changed file, a dropped file, a dropped skill, a new one; an invalid key skipped
        write(
            &d,
            &claude(
                "新\n",
                &[("labels/SKILL.md", "l2"), ("echo/SKILL.md", "e"), ("../escape", "x")],
            ),
        )
        .unwrap();
        assert_eq!(std::fs::read_to_string(d.join("CLAUDE.md")).unwrap(), "新\n");
        assert_eq!(std::fs::read_to_string(skills.join("labels/SKILL.md")).unwrap(), "l2");
        assert!(!skills.join("labels/design-format.md").exists());
        assert!(!skills.join("web").exists());
        assert!(skills.join("echo/SKILL.md").exists());
        assert!(!d.join(".claude/escape").exists() && !d.join("escape").exists());
        let mut names: Vec<String> = std::fs::read_dir(&skills)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        assert_eq!(names, ["echo", "labels"]);

        // none at all: the folder is there and empty
        write(&d, &claude("x", &[])).unwrap();
        assert_eq!(std::fs::read_dir(&skills).unwrap().count(), 0);
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn project_context_and_fingerprint_track_memory_instructions_and_files() {
        let dir = std::env::temp_dir().join(format!("sup-proj-ctx-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        assert!(project_context(&dir).is_none());
        assert!(project_fingerprint(&dir).is_none());

        std::fs::create_dir_all(&dir).unwrap();
        let empty_ctx = project_context(&dir).expect("existing project dir yields context");
        assert!(empty_ctx.contains("/project"));
        let fp1 = project_fingerprint(&dir).unwrap();

        std::fs::write(dir.join("AGENTS.md"), "一律使用繁體中文。").unwrap();
        std::fs::write(dir.join("MEMORY.md"), "- 場地：會展 3G 廳\n").unwrap();
        std::fs::write(dir.join("brief.pdf"), b"%PDF-1.7").unwrap();

        let ctx = project_context(&dir).unwrap();
        assert!(ctx.contains("一律使用繁體中文。"));
        assert!(ctx.contains("場地：會展 3G 廳"));
        assert!(ctx.contains("brief.pdf"));

        let fp2 = project_fingerprint(&dir).unwrap();
        assert_ne!(fp1, fp2);

        // Editing MEMORY.md changes the fingerprint so idle generations restart with fresh context.
        std::fs::write(dir.join("MEMORY.md"), "- 場地：會展 3G 廳\n- 預算：五十萬\n").unwrap();
        let fp3 = project_fingerprint(&dir).unwrap();
        assert_ne!(fp2, fp3);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn write_antigravity_sets_rules_trust_skills_and_brain_link() {
        use std::os::unix::fs::MetadataExt as _;
        // SAFETY: geteuid/getegid have no memory effects.
        #[allow(unsafe_code)]
        let (uid, gid) = unsafe { (libc::geteuid(), libc::getegid()) };
        let root = std::env::temp_dir().join(format!("agy-managed-{}", uuid::Uuid::new_v4().simple()));
        let home = root.join("home");
        let ws = root.join("workspace");
        std::fs::create_dir_all(ws.join(".claude/skills/my-skill")).unwrap();
        std::fs::write(ws.join(".claude/skills/my-skill/SKILL.md"), "hi").unwrap();
        // Pre-populate stale onboarding/nux files written by an earlier supervisor build: must be replaced.
        let cache = home.join(".gemini/antigravity-cli/cache");
        std::fs::create_dir_all(&cache).unwrap();
        std::fs::write(cache.join("onboarding.json"), "{\"completed\":true}\n").unwrap();
        std::fs::write(cache.join("nux_state.json"), "{\"completed\":true}\n").unwrap();
        let mut c = claude("Frame.\n", &[("managed-one/SKILL.md", "m")]);
        c.project_settings = true;
        write_antigravity(&home, &ws, uid, gid, &c, "Use ask.").unwrap();
        let gem = std::fs::read_to_string(home.join(".gemini/GEMINI.md")).unwrap();
        assert!(gem.contains("Frame.") && gem.contains("Use ask."));
        assert_eq!(
            std::fs::read_link(home.join(".gemini/antigravity-cli/brain")).unwrap(),
            Path::new("../../.harness/antigravity/brain")
        );
        let ob: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(cache.join("onboarding.json")).unwrap()).unwrap();
        assert_eq!(ob["onboardingComplete"], true);
        assert_eq!(ob["consumerOnboardingComplete"], true);
        let nux: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(cache.join("nux_state.json")).unwrap()).unwrap();
        assert_eq!(nux["dismissed"], serde_json::json!([77]));
        let st: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(home.join(".gemini/antigravity-cli/settings.json")).unwrap())
                .unwrap();
        assert_eq!(st["trustedWorkspaces"][0], ws.to_string_lossy().as_ref());
        assert!(home.join(".gemini/config").is_dir());
        assert!(
            home.join(".gemini/config/.agents/skills/managed-one/SKILL.md")
                .is_file()
        );
        assert!(home.join(".gemini/config/.agents/skills/my-skill/SKILL.md").is_file());

        // Calling write_antigravity again keeps unchanged project skill symlinks in place (same symlink inode)
        // and removes project skills that disappeared from the workspace.
        let link = home.join(".gemini/config/.agents/skills/my-skill");
        let ino_before = std::fs::symlink_metadata(&link).unwrap().ino();
        std::fs::create_dir_all(ws.join(".claude/skills/second-skill")).unwrap();
        std::fs::write(ws.join(".claude/skills/second-skill/SKILL.md"), "hi2").unwrap();
        write_antigravity(&home, &ws, uid, gid, &c, "Use ask.").unwrap();
        assert_eq!(std::fs::symlink_metadata(&link).unwrap().ino(), ino_before);
        assert!(
            home.join(".gemini/config/.agents/skills/second-skill/SKILL.md")
                .is_file()
        );

        std::fs::remove_dir_all(ws.join(".claude/skills/second-skill")).unwrap();
        write_antigravity(&home, &ws, uid, gid, &c, "Use ask.").unwrap();
        assert!(
            home.join(".gemini/config/.agents/skills/second-skill")
                .symlink_metadata()
                .is_err()
        );

        // When running as root, verify write_antigravity switches the worker thread to AGENT_UID:AGENT_GID and
        // creates files owned by the agent (required on root-squashed mounts).
        if uid == 0 {
            let agent_home = root.join("agent-home");
            std::fs::create_dir_all(&agent_home).unwrap();
            std::os::unix::fs::chown(
                &agent_home,
                Some(super::super::launch::AGENT_UID),
                Some(super::super::launch::AGENT_GID),
            )
            .unwrap();
            write_antigravity(
                &agent_home,
                &ws,
                super::super::launch::AGENT_UID,
                super::super::launch::AGENT_GID,
                &c,
                "Use ask.",
            )
            .unwrap();
            for p in [
                agent_home.join(".gemini"),
                agent_home.join(".gemini/GEMINI.md"),
                agent_home.join(".gemini/antigravity-cli/settings.json"),
                agent_home.join(".gemini/antigravity-cli/cache/onboarding.json"),
                agent_home.join(".gemini/config/.agents/skills/managed-one/SKILL.md"),
            ] {
                let m = std::fs::symlink_metadata(&p).unwrap();
                assert_eq!(m.uid(), super::super::launch::AGENT_UID, "{}", p.display());
                assert_eq!(m.gid(), super::super::launch::AGENT_GID, "{}", p.display());
            }
        }
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn write_antigravity_toggles_model_provider() {
        // SAFETY: geteuid/getegid have no memory effects.
        #[allow(unsafe_code)]
        let (uid, gid) = unsafe { (libc::geteuid(), libc::getegid()) };
        let root = std::env::temp_dir().join(format!("agy-provider-{}", uuid::Uuid::new_v4().simple()));
        let home = root.join("home");
        let ws = root.join("workspace");
        std::fs::create_dir_all(&ws).unwrap();
        let c = claude("Frame.\n", &[]);
        let read_provider = || {
            let v: serde_json::Value = serde_json::from_str(
                &std::fs::read_to_string(home.join(".gemini/antigravity-cli/settings.json")).unwrap(),
            )
            .unwrap();
            v.get("modelProvider").and_then(|x| x.as_str()).map(str::to_owned)
        };
        write_antigravity_with_provider(&home, &ws, uid, gid, &c, "", false).unwrap();
        assert_eq!(read_provider(), None);
        write_antigravity_with_provider(&home, &ws, uid, gid, &c, "", true).unwrap();
        assert_eq!(read_provider().as_deref(), Some("gemini"));
        write_antigravity_with_provider(&home, &ws, uid, gid, &c, "", false).unwrap();
        assert_eq!(read_provider(), None);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn write_antigravity_oauth_token_materialises_and_clears() {
        // SAFETY: geteuid/getegid have no memory effects.
        #[allow(unsafe_code)]
        let (uid, gid) = unsafe { (libc::geteuid(), libc::getegid()) };
        let root = std::env::temp_dir().join(format!("agy-oauth-{}", uuid::Uuid::new_v4().simple()));
        let home = root.join("home");
        let path = home.join(".gemini/antigravity-cli/antigravity-oauth-token");

        write_antigravity_oauth_token(&home, uid, gid, None).unwrap();
        assert!(!path.exists());

        write_antigravity_oauth_token(&home, uid, gid, Some("tok-123")).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "tok-123");
        assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);

        write_antigravity_oauth_token(&home, uid, gid, None).unwrap();
        assert!(!path.exists());
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn merged_skills_and_workspace_agents_md_work_for_all_harnesses() {
        let mut org = BTreeMap::new();
        org.insert("web/SKILL.md".into(), "org web".into());
        let mut personal = BTreeMap::new();
        personal.insert("web/SKILL.md".into(), "personal web shadow".into());
        personal.insert(
            "transcript-search/SKILL.md".into(),
            "---\nname: transcript-search\ndescription: Search past transcripts\n---\nbody".into(),
        );
        let merged = merged_skills(&org, &personal);
        assert_eq!(merged.get("web/SKILL.md").map(String::as_str), Some("org web"));
        assert!(merged.contains_key("transcript-search/SKILL.md"));

        let ctx = overridable_context(Some("be terse"), &personal, None, Some("## Workspace\nUse Rust"));
        assert!(ctx.contains("`transcript-search`: Search past transcripts"));
        assert!(ctx.contains("Use Rust"));

        let ws = std::env::temp_dir().join(format!("ws-ctx-{}", uuid::Uuid::new_v4().simple()));
        std::fs::create_dir_all(&ws).unwrap();
        assert!(workspace_context(&ws).is_none());
        std::fs::write(ws.join("AGENTS.md"), "Always run tests.").unwrap();
        let wctx = workspace_context(&ws).unwrap();
        assert!(wctx.contains("/workspace/AGENTS.md"));
        assert!(wctx.contains("Always run tests."));
        let _ = std::fs::remove_dir_all(&ws);
    }

    #[test]
    fn org_env_overlay_merges_skills_and_claude_md_without_mutating_managed() {
        let root = std::env::temp_dir().join(format!("org-env-test-{}", uuid::Uuid::new_v4().simple()));
        let org_env = root.join("org-env");
        let proj = root.join("project");
        let ws = root.join("workspace");
        std::fs::create_dir_all(org_env.join("skills/icloud-cv")).unwrap();
        std::fs::create_dir_all(org_env.join("skills/web")).unwrap();
        std::fs::create_dir_all(&proj).unwrap();
        std::fs::create_dir_all(&ws).unwrap();
        std::fs::write(
            org_env.join("skills/icloud-cv/SKILL.md"),
            "---\ndescription: Edit CV\n---\nbody",
        )
        .unwrap();
        std::fs::write(org_env.join("skills/web/SKILL.md"), "overlay web shadow").unwrap();
        std::fs::write(org_env.join("CLAUDE.md"), "Personal baked instructions.").unwrap();

        let mut claude = hermit_api::sandbox_surface::Claude {
            managed_claude_md: "Org policy.".into(),
            managed_skills: BTreeMap::from([("web/SKILL.md".into(), "org web".into())]),
            personal_claude_md: Some("User override.".into()),
            personal_skills: BTreeMap::new(),
            project_settings: false,
            compact_at_images: None,
        };
        enrich_claude_with_org_env(&mut claude, &org_env, &proj, &ws);
        assert_eq!(claude.managed_claude_md, "Org policy.");
        assert_eq!(
            claude.personal_skills.get("web/SKILL.md").map(String::as_str),
            Some("org web")
        );
        assert!(claude.personal_skills.contains_key("icloud-cv/SKILL.md"));
        let pmd = claude.personal_claude_md.as_deref().unwrap();
        assert!(pmd.contains("Personal baked instructions."));
        assert!(pmd.contains("User override."));

        let mut no_env = hermit_api::sandbox_surface::Claude {
            managed_claude_md: "Org policy.".into(),
            managed_skills: BTreeMap::new(),
            personal_claude_md: None,
            personal_skills: BTreeMap::new(),
            project_settings: false,
            compact_at_images: None,
        };
        enrich_claude_with_org_env(&mut no_env, &root.join("missing"), &proj, &ws);
        assert!(no_env.personal_claude_md.is_none());
        assert!(no_env.personal_skills.is_empty());
        let _ = std::fs::remove_dir_all(&root);
    }
}
