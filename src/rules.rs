use std::collections::{HashMap, HashSet};
use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::Path;
use std::sync::{Arc, Mutex};

use crate::fs::{
    canonical, children, exists, expand, is_dir, measure, mtime, physical_offset, run, sha256,
    supports_cow_clone, system_tmp_roots, tilde,
};
use crate::guards::{age_str, hours_str, suffix_path, Context, Guard};
use crate::model::{Action, Advisory, Agent, Candidate, Proof, Tier};
use crate::scanner::fmt_bytes;
use crate::sys;

pub const MB: i64 = 1 << 20;
pub const GB: i64 = 1 << 30;

pub trait Rule: Send + Sync {
    fn id(&self) -> &'static str;
    fn summary(&self) -> &'static str;
    fn deep(&self) -> bool {
        false
    }
    fn default_on(&self) -> bool {
        true
    }
    fn scan(&self, ctx: &Context) -> Vec<Candidate>;
    fn advise(&self, _ctx: &Context) -> Vec<Advisory> {
        Vec::new()
    }
}

pub fn all_rules() -> Vec<Box<dyn Rule>> {
    vec![
        Box::new(ClaudeVersionsRule),
        Box::new(ClaudeTmpRule),
        Box::new(GeminiScratchRule),
        Box::new(AntigravityScratchRule),
        Box::new(OpenCodeSnapshotsRule),
        Box::new(ScratchRule),
        Box::new(GitGarbageRule),
        Box::new(GitUnreachableRule),
        Box::new(CodexUndoStoreRule),
        Box::new(CodexWorktreeRule),
        Box::new(AgentBuildArtifactsRule),
        Box::new(VersionStoreRule),
        Box::new(SessionStoreRule),
        Box::new(TranscriptRule),
        Box::new(DuplicateRule),
        Box::new(StaleWorkRule),
    ]
}

fn file_name(p: &str) -> String {
    Path::new(p)
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| p.to_string())
}

fn parent_dir(p: &str) -> String {
    Path::new(p)
        .parent()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "/".to_string())
}

fn version_key(s: &str) -> Vec<u64> {
    s.split(|c: char| !c.is_ascii_digit())
        .filter(|p| !p.is_empty())
        .filter_map(|p| p.parse::<u64>().ok())
        .collect()
}

// MARK: - 1. Claude versions

struct ClaudeVersionsRule;
impl Rule for ClaudeVersionsRule {
    fn id(&self) -> &'static str {
        "claude.versions"
    }
    fn summary(&self) -> &'static str {
        "old Claude Code versions (keeps newest 2 + any in use)"
    }
    fn scan(&self, ctx: &Context) -> Vec<Candidate> {
        if !ctx.directive.enabled(self.id(), true) {
            return Vec::new();
        }
        let dir = expand("~/.local/share/claude/versions");
        let mut vs = children(&dir);
        vs.sort_by(|a, b| version_key(&file_name(a)).cmp(&version_key(&file_name(b))));
        if vs.len() <= 2 {
            return Vec::new();
        }
        let keep_count = 2;
        let old: Vec<String> = vs[..vs.len() - keep_count]
            .iter()
            .filter(|v| {
                ctx.open.holder(v).is_none() && !ctx.procs.iter().any(|cmd| cmd.contains(v.as_str()))
            })
            .cloned()
            .collect();
        if old.is_empty() {
            return Vec::new();
        }
        let bytes: i64 = old.iter().map(|p| measure(p).bytes).sum();
        if bytes <= 0 {
            return Vec::new();
        }
        let kept: Vec<String> = vs[vs.len() - keep_count..]
            .iter()
            .map(|p| file_name(p))
            .collect();
        let names: Vec<String> = old.iter().map(|p| file_name(p)).collect();
        let title = if old.len() == 1 {
            format!("1 old Claude Code version ({})", names[0])
        } else {
            format!(
                "{} old Claude Code versions ({}…{})",
                old.len(),
                names.first().unwrap(),
                names.last().unwrap()
            )
        };
        vec![Candidate::new(
            self.id(),
            title,
            dir.clone(),
            bytes,
            Tier::Regenerable,
            Agent::Claude,
            format!(
                "keeps {} and anything a running session uses",
                kept.join(", ")
            ),
            Action::Remove { paths: old },
            vec![
                Proof::new(true, "idle", "none of these are running or open"),
                Proof::new(
                    true,
                    "regenerable",
                    format!("reinstallable; newest {} kept", kept.len()),
                ),
                Guard::unprotected(&dir, ctx),
            ],
            None,
            None,
        )]
    }
}

// MARK: - 2. Claude per-session temp dirs

struct ClaudeTmpRule;
impl Rule for ClaudeTmpRule {
    fn id(&self) -> &'static str {
        "claude.scratch"
    }
    fn summary(&self) -> &'static str {
        "Claude Code per-session temp dirs from finished sessions"
    }
    fn scan(&self, ctx: &Context) -> Vec<Candidate> {
        if !ctx.directive.enabled(self.id(), true) {
            return Vec::new();
        }
        let uid = sys::uid();
        let mut candidates = Vec::new();
        for root in system_tmp_roots() {
            let base = format!("{}/claude-{}", root.trim_end_matches('/'), uid);
            if !is_dir(&base) {
                continue;
            }
            let mut stale = Vec::new();
            let mut bytes = 0i64;
            for proj in children(&base) {
                if !is_dir(&proj) {
                    continue;
                }
                for sess in children(&proj) {
                    if !is_dir(&sess) {
                        continue;
                    }
                    let info = measure(&sess);
                    if ctx.now - info.newest >= ctx.directive.quiet_secs()
                        && ctx.open.holder(&sess).is_none()
                    {
                        stale.push(sess);
                        bytes += info.bytes;
                    }
                }
            }
            if bytes >= 10 * MB && !stale.is_empty() {
                candidates.push(Candidate::new(
                    self.id(),
                    format!("{} finished Claude Code session temp dirs", stale.len()),
                    base.clone(),
                    bytes,
                    Tier::Orphan,
                    Agent::Claude,
                    "task output and scratchpads of sessions that ended",
                    Action::Remove { paths: stale },
                    vec![
                        Proof::new(
                            true,
                            "quiet",
                            format!("each untouched for {}+", hours_str(ctx.directive.quiet_secs())),
                        ),
                        Proof::new(true, "idle", "no process has anything inside open"),
                        Guard::unprotected(&base, ctx),
                    ],
                    None,
                    None,
                ));
            }
        }
        candidates
    }
}

// MARK: - 3. Gemini CLI scratch & temp outputs

struct GeminiScratchRule;
impl Rule for GeminiScratchRule {
    fn id(&self) -> &'static str {
        "gemini.scratch"
    }
    fn summary(&self) -> &'static str {
        "stale Gemini CLI temp outputs, shell logs, and checkpoints in ~/.gemini/tmp"
    }
    fn scan(&self, ctx: &Context) -> Vec<Candidate> {
        if !ctx.directive.enabled(self.id(), true) {
            return Vec::new();
        }
        let base = expand("~/.gemini/tmp");
        if !is_dir(&base) {
            return Vec::new();
        }
        let window = ctx.directive.quiet_secs();
        let mut stale = Vec::new();
        let mut bytes = 0i64;
        let mut newest = 0.0f64;

        for entry in children(&base) {
            let name = file_name(&entry);
            if is_dir(&entry) {
                // Inside ~/.gemini/tmp/<project_hash>, preserve `chats` and `.project_root`,
                // clean stale `logs`, `shell`, `checkpoints`, `tmp`, or top-level `bin` scratch
                if name == "bin" {
                    let info = measure(&entry);
                    if ctx.now - info.newest >= window && ctx.open.holder(&entry).is_none() {
                        stale.push(entry);
                        bytes += info.bytes;
                        newest = newest.max(info.newest);
                    }
                    continue;
                }
                for sub in children(&entry) {
                    let sname = file_name(&sub);
                    if sname == "chats" || sname == ".project_root" {
                        continue;
                    }
                    let info = measure(&sub);
                    if info.bytes > 0
                        && ctx.now - info.newest >= window
                        && ctx.open.holder(&sub).is_none()
                    {
                        stale.push(sub);
                        bytes += info.bytes;
                        newest = newest.max(info.newest);
                    }
                }
            } else {
                let info = measure(&entry);
                if info.bytes > 0
                    && ctx.now - info.newest >= window
                    && ctx.open.holder(&entry).is_none()
                {
                    stale.push(entry);
                    bytes += info.bytes;
                    newest = newest.max(info.newest);
                }
            }
        }

        if stale.is_empty() || bytes < 10 * MB {
            return Vec::new();
        }
        vec![Candidate::new(
            self.id(),
            format!("{} stale Gemini CLI temp artifacts", stale.len()),
            base.clone(),
            bytes,
            Tier::Orphan,
            Agent::Gemini,
            "finished Gemini CLI tool outputs, shell logs, and temp scratch (chat history kept)",
            Action::Remove { paths: stale },
            vec![
                Proof::new(true, "agent", "inside gemini's own temp folder (~/.gemini/tmp)"),
                Proof::new(
                    true,
                    "quiet",
                    format!("newest item is {} old", age_str(newest, ctx.now)),
                ),
                Proof::new(true, "idle", "no process has anything inside open"),
                Guard::unprotected(&base, ctx),
            ],
            Some(newest),
            None,
        )]
    }
}

// MARK: - 4. Antigravity conversation scratch & browser sandbox staging

struct AntigravityScratchRule;
impl Rule for AntigravityScratchRule {
    fn id(&self) -> &'static str {
        "antigravity.scratch"
    }
    fn summary(&self) -> &'static str {
        "finished Antigravity scratch/, browser_sandbox/, and task logs (keeps artifacts & transcripts)"
    }
    fn scan(&self, ctx: &Context) -> Vec<Candidate> {
        if !ctx.directive.enabled(self.id(), true) {
            return Vec::new();
        }
        let brain = expand("~/.gemini/antigravity/brain");
        if !is_dir(&brain) {
            return Vec::new();
        }
        let window = ctx.directive.quiet_secs();
        let mut stale = Vec::new();
        let mut bytes = 0i64;
        let mut newest = 0.0f64;

        for conv in children(&brain) {
            if !is_dir(&conv) {
                continue;
            }
            // If the conversation itself had activity recently, skip it completely.
            let conv_info = measure(&conv);
            if ctx.now - conv_info.newest < window || ctx.open.holder(&conv).is_some() {
                continue;
            }
            for sub_rel in ["scratch", "browser_sandbox", ".system_generated/tasks"] {
                let target = format!("{}/{}", conv, sub_rel);
                if is_dir(&target) {
                    let info = measure(&target);
                    if info.bytes > 0 && ctx.open.holder(&target).is_none() {
                        stale.push(target);
                        bytes += info.bytes;
                        newest = newest.max(info.newest);
                    }
                }
            }
        }

        if stale.is_empty() || bytes < 10 * MB {
            return Vec::new();
        }
        vec![Candidate::new(
            self.id(),
            format!("{} finished Antigravity scratch/sandbox dirs", stale.len()),
            brain.clone(),
            bytes,
            Tier::Orphan,
            Agent::Antigravity,
            "temporary scratch files, staged browser uploads, and old task logs (markdown artifacts & transcripts kept)",
            Action::Remove { paths: stale },
            vec![
                Proof::new(
                    true,
                    "agent",
                    "inside Antigravity brain directory (~/.gemini/antigravity/brain)",
                ),
                Proof::new(
                    true,
                    "quiet",
                    format!("conversations untouched for {}+", hours_str(window)),
                ),
                Proof::new(true, "idle", "no process has anything inside open"),
                Guard::unprotected(&brain, ctx),
            ],
            Some(newest),
            None,
        )]
    }
}

// MARK: - 5. OpenCode shadow snapshot stores & stale logs

struct OpenCodeSnapshotsRule;
impl Rule for OpenCodeSnapshotsRule {
    fn id(&self) -> &'static str {
        "opencode.snapshots"
    }
    fn summary(&self) -> &'static str {
        "OpenCode per-turn shadow snapshot stores and stale logs untouched lately"
    }
    fn scan(&self, ctx: &Context) -> Vec<Candidate> {
        if !ctx.directive.enabled(self.id(), true) {
            return Vec::new();
        }
        let window = ctx.directive.quiet_secs().max(72.0 * 3600.0);
        let mut out = Vec::new();

        // 1. Shadow snapshot git stores: ~/.local/share/opencode/snapshot/<project_id>
        let snap_root = expand("~/.local/share/opencode/snapshot");
        for snap in children(&snap_root) {
            if !is_dir(&snap) {
                continue;
            }
            let info = measure(&snap);
            if info.bytes < 50 * MB || ctx.now - info.newest < window {
                continue;
            }
            let mut proofs = vec![Proof::new(
                true,
                "agent",
                "OpenCode per-turn shadow snapshot store (~/.local/share/opencode/snapshot)",
            )];
            proofs.extend(Guard::standard(&snap, &info, ctx, true, Some(window), false));
            proofs.push(Guard::no_writer(&ctx.procs));
            out.push(Candidate::new(
                self.id(),
                format!("OpenCode snapshot store ({})", file_name(&snap)),
                snap.clone(),
                info.bytes,
                Tier::Judgment,
                Agent::OpenCode,
                "per-turn undo snapshots in OpenCode's shadow store; your actual project repo is untouched",
                Action::Remove { paths: vec![snap] },
                proofs,
                Some(info.newest),
                Some(info.newest_path),
            ));
        }

        // 2. Old OpenCode log files: ~/.local/share/opencode/log/*
        let log_root = expand("~/.local/share/opencode/log");
        if is_dir(&log_root) {
            let mut stale_logs = Vec::new();
            let mut log_bytes = 0i64;
            let mut newest = 0.0f64;
            for lf in children(&log_root) {
                let info = measure(&lf);
                if info.bytes > 0
                    && ctx.now - info.newest >= ctx.directive.quiet_secs()
                    && ctx.open.holder(&lf).is_none()
                {
                    stale_logs.push(lf);
                    log_bytes += info.bytes;
                    newest = newest.max(info.newest);
                }
            }
            if log_bytes >= 20 * MB && !stale_logs.is_empty() {
                out.push(Candidate::new(
                    self.id(),
                    format!("{} old OpenCode log files", stale_logs.len()),
                    log_root.clone(),
                    log_bytes,
                    Tier::Orphan,
                    Agent::OpenCode,
                    "diagnostic logs from finished OpenCode runs",
                    Action::Remove { paths: stale_logs },
                    vec![
                        Proof::new(true, "agent", "inside OpenCode data dir (~/.local/share/opencode/log)"),
                        Proof::new(
                            true,
                            "quiet",
                            format!("newest is {} old", age_str(newest, ctx.now)),
                        ),
                        Proof::new(true, "idle", "no process has any of them open"),
                        Guard::unprotected(&log_root, ctx),
                    ],
                    Some(newest),
                    None,
                ));
            }
        }
        out
    }

    fn advise(&self, ctx: &Context) -> Vec<Advisory> {
        let snap_root = expand("~/.local/share/opencode/snapshot");
        if !is_dir(&snap_root) {
            return Vec::new();
        }
        let info = measure(&snap_root);
        if info.bytes >= 5 * GB && ctx.now - info.newest < 86400.0 {
            vec![Advisory {
                title: "OpenCode snapshots are growing fast".to_string(),
                detail: format!(
                    "OpenCode snapshots workspace files into ~/.local/share/opencode/snapshot ({}) so turns can be reverted, including large unignored outputs.",
                    fmt_bytes(info.bytes)
                ),
                fix: "Add large generated folders or datasets to your project's .gitignore so OpenCode skips snapshotting them.".to_string(),
                bytes: info.bytes,
                agent: Agent::OpenCode,
            }]
        } else {
            Vec::new()
        }
    }
}

// MARK: - 6. /tmp & $TMPDIR agent scratch

fn guess_agent(name: &str) -> Agent {
    let n = name.to_lowercase();
    if n.contains("codex") {
        Agent::Codex
    } else if n.contains("claude") {
        Agent::Claude
    } else if n.contains("antigravity") {
        Agent::Antigravity
    } else if n.contains("gemini") {
        Agent::Gemini
    } else if n.contains("opencode") {
        Agent::OpenCode
    } else {
        Agent::Unknown
    }
}

struct ScratchRule;
impl Rule for ScratchRule {
    fn id(&self) -> &'static str {
        "agent.scratch"
    }
    fn summary(&self) -> &'static str {
        "scratch in /tmp and $TMPDIR that coding agents made or used"
    }
    fn scan(&self, ctx: &Context) -> Vec<Candidate> {
        if !ctx.directive.enabled(self.id(), true) {
            return Vec::new();
        }
        let uid = sys::uid();
        let claude_uid_prefix = format!("claude-{}", uid);
        let skip_prefixes = [
            "com.apple",
            "launch",
            ".",
            "powerlog",
            claude_uid_prefix.as_str(),
            "balle",
            "TemporaryItems",
            "systemd-private-",
            "tmux-",
            "ssh-",
            "dbus-",
        ];

        let mut out = Vec::new();
        let fp = ctx.footprint();
        let roots = system_tmp_roots();
        let mut seen = HashSet::new();
        for (idx, root) in roots.iter().enumerate() {
            for p in children(root) {
                let cp = canonical(&p);
                if !seen.insert(cp.clone()) {
                    continue;
                }
                let name = file_name(&p);
                if skip_prefixes.iter().any(|pre| name.starts_with(pre)) {
                    continue;
                }
                let Ok(meta) = fs::symlink_metadata(&p) else {
                    continue;
                };
                if meta.uid() != uid {
                    continue;
                }
                let Some(who) = Guard::agent(&p, ctx) else {
                    continue;
                };
                let info = measure(&p);
                if info.bytes < 10 * MB {
                    continue;
                }
                let agent = fp
                    .scratch_refs
                    .get(&cp)
                    .copied()
                    .unwrap_or_else(|| guess_agent(&name));
                let mut proofs = vec![who];
                proofs.extend(Guard::standard(&p, &info, ctx, true, None, is_dir(&p)));
                if let Some(w) = Guard::writable(&info, false) {
                    proofs.push(w);
                }
                let mut c = Candidate::new(
                    self.id(),
                    name,
                    p.clone(),
                    info.bytes,
                    Tier::Orphan,
                    agent,
                    format!(
                        "agent scratch left in {}",
                        if idx == 0 { "/tmp" } else { "$TMPDIR" }
                    ),
                    Action::Remove { paths: vec![p] },
                    proofs,
                    Some(info.newest),
                    Some(info.newest_path),
                );
                c.needs_force = info.read_only > 0;
                out.push(c);
            }
        }
        out
    }
}

// MARK: - 7. Git garbage (half-written packs & objects)

struct GitGarbageRule;
impl GitGarbageRule {
    fn files(git_dir: &str) -> Vec<String> {
        let objs = format!("{}/objects", git_dir);
        let mut out: Vec<String> = children(&format!("{}/pack", objs))
            .into_iter()
            .filter(|f| file_name(f).starts_with("tmp_"))
            .collect();
        for d in children(&objs) {
            if file_name(&d).len() == 2 {
                for f in children(&d) {
                    if file_name(&f).starts_with("tmp_obj_") {
                        out.push(f);
                    }
                }
            }
        }
        out
    }
}

impl Rule for GitGarbageRule {
    fn id(&self) -> &'static str {
        "git.garbage"
    }
    fn summary(&self) -> &'static str {
        "half-written git packs and objects left by crashed or out-of-space git runs"
    }
    fn scan(&self, ctx: &Context) -> Vec<Candidate> {
        if !ctx.directive.enabled(self.id(), true) {
            return Vec::new();
        }
        ctx.repos()
            .into_iter()
            .filter_map(|g| {
                let all = Self::files(&g);
                let dead: Vec<String> = all
                    .into_iter()
                    .filter(|f| {
                        !ctx.open.paths.contains_key(f)
                            && ctx.now - mtime(f).unwrap_or(ctx.now) > 3600.0
                    })
                    .collect();
                let bytes: i64 = dead.iter().map(|f| measure(f).bytes).sum();
                if bytes < 10 * MB {
                    return None;
                }
                let newest = dead
                    .iter()
                    .filter_map(|f| mtime(f))
                    .fold(0.0f64, f64::max);
                let newest = if newest > 0.0 { newest } else { ctx.now };
                let title = format!(
                    "{} dead git temp file{}",
                    dead.len(),
                    if dead.len() == 1 { "" } else { "s" }
                );
                Some(Candidate::new(
                    self.id(),
                    title,
                    parent_dir(&g),
                    bytes,
                    Tier::Orphan,
                    Agent::Git,
                    "half-written packs from git runs that died, nothing references them",
                    Action::Remove { paths: dead },
                    vec![
                        Guard::agent(&g, ctx)
                            .unwrap_or_else(|| Proof::new(true, "agent", "repo in an agent workspace")),
                        Proof::new(
                            true,
                            "quiet",
                            format!(
                                "newest is {} old (live packs are written continuously)",
                                age_str(newest, ctx.now)
                            ),
                        ),
                        Proof::new(true, "idle", "no process has any of them open"),
                        Guard::no_writer(&ctx.procs),
                        Guard::unprotected(&g, ctx),
                    ],
                    Some(newest),
                    None,
                ))
            })
            .collect()
    }

    fn advise(&self, ctx: &Context) -> Vec<Advisory> {
        ctx.repos()
            .into_iter()
            .filter_map(|g| {
                let today: Vec<String> = Self::files(&g)
                    .into_iter()
                    .filter(|f| ctx.now - mtime(f).unwrap_or(0.0) < 86400.0)
                    .collect();
                if today.len() < 3 {
                    return None;
                }
                let bytes: i64 = today.iter().map(|f| measure(f).bytes).sum();
                let repo_name = tilde(&parent_dir(&g));
                Some(Advisory {
                    title: format!("Git keeps failing to tidy {}", repo_name),
                    detail: format!(
                        "{} half-finished files in the last day ({}). Each failure leaves one behind, which fills the disk, which makes the next one fail.",
                        today.len(),
                        fmt_bytes(bytes)
                    ),
                    fix: "Nothing for you to do. balle cleans the leftovers, and it stops once there's enough free space.".to_string(),
                    bytes,
                    agent: Agent::Git,
                })
            })
            .collect()
    }
}

// MARK: - 8. Unreachable loose git objects

struct GitUnreachableRule;
impl Rule for GitUnreachableRule {
    fn id(&self) -> &'static str {
        "git.unreachable"
    }
    fn summary(&self) -> &'static str {
        "loose git objects unreachable from any ref or reflog (git prune)"
    }
    fn scan(&self, ctx: &Context) -> Vec<Candidate> {
        if !ctx.directive.enabled(self.id(), true) {
            return Vec::new();
        }
        let expire = format!("{}.hours.ago", ctx.directive.quiet_hours as i64);
        let repos = ctx.repos();
        if repos.is_empty() {
            return Vec::new();
        }

        // Pre-filter repos with >= 64 loose fanout directories, then run git prune -n in parallel threads
        let eligible: Vec<String> = repos
            .into_iter()
            .filter(|g| {
                let objs = format!("{}/objects", g);
                children(&objs)
                    .into_iter()
                    .filter(|d| file_name(d).len() == 2)
                    .count()
                    >= 64
            })
            .collect();
        if eligible.is_empty() {
            return Vec::new();
        }

        let queue = Arc::new(Mutex::new(eligible));
        let found: Arc<Mutex<Vec<Candidate>>> = Arc::new(Mutex::new(Vec::new()));
        let workers = std::thread::available_parallelism()
            .map(|n| n.get().min(8))
            .unwrap_or(4);

        std::thread::scope(|s| {
            for _ in 0..workers {
                let q = Arc::clone(&queue);
                let out = Arc::clone(&found);
                let exp = expire.clone();
                s.spawn(move || loop {
                    let g = {
                        let mut lock = q.lock().unwrap();
                        lock.pop()
                    };
                    let Some(g) = g else { break };
                    let objs = format!("{}/objects", g);
                    let work = parent_dir(&g);
                    ctx.progress(&format!("dry-running git prune in {}", tilde(&work)));
                    let exp_arg = format!("--expire={}", exp);
                    let list = run("git", &["-C", &work, "prune", "-n", &exp_arg], None, 180.0);
                    let shas: Vec<&str> = list
                        .lines()
                        .filter_map(|l| l.split_whitespace().next())
                        .filter(|sha| sha.len() >= 40)
                        .collect();
                    if shas.is_empty() {
                        continue;
                    }
                    let mut bytes = 0i64;
                    for sha in &shas {
                        let p = format!("{}/{}/{}", objs, &sha[..2], &sha[2..]);
                        if let Ok(m) = fs::symlink_metadata(&p) {
                            bytes += (m.blocks() as i64).saturating_mul(512);
                        }
                    }
                    if bytes < 50 * MB {
                        continue;
                    }
                    let agent = if ctx.is_codex(&g) {
                        Agent::Codex
                    } else {
                        Agent::Git
                    };
                    let cand = Candidate::new(
                        "git.unreachable",
                        format!("{} unreachable git objects", shas.len()),
                        work.clone(),
                        bytes,
                        Tier::Orphan,
                        agent,
                        "snapshots no branch, tag, checkpoint or reflog points to",
                        Action::GitPrune {
                            repo: work,
                            expire: exp.clone(),
                        },
                        vec![
                            Guard::agent(&g, ctx).unwrap_or_else(|| {
                                Proof::new(true, "agent", "repo in an agent workspace")
                            }),
                            Proof::new(
                                true,
                                "unreachable",
                                "git prune --dry-run lists them; every ref and reflog entry is kept",
                            ),
                            Proof::new(
                                true,
                                "quiet",
                                format!(
                                    "only objects older than {}",
                                    hours_str(ctx.directive.quiet_secs())
                                ),
                            ),
                            Guard::no_writer(&ctx.procs),
                            Guard::unprotected(&g, ctx),
                        ],
                        None,
                        None,
                    );
                    out.lock().unwrap().push(cand);
                });
            }
        });

        let mut res = found.lock().unwrap().clone();
        res.sort_by(|a, b| b.bytes.cmp(&a.bytes));
        res
    }
}

// MARK: - 9. Codex undo stores

struct CodexUndoStoreRule;
impl Rule for CodexUndoStoreRule {
    fn id(&self) -> &'static str {
        "codex.undo"
    }
    fn summary(&self) -> &'static str {
        "Codex undo-checkpoint repos for folders nobody's worked in lately"
    }
    fn scan(&self, ctx: &Context) -> Vec<Candidate> {
        if !ctx.directive.enabled(self.id(), true) {
            return Vec::new();
        }
        let window = ctx.directive.quiet_secs().max(72.0 * 3600.0);
        ctx.repos()
            .into_iter()
            .filter_map(|g| {
                if !ctx.is_codex(&g) {
                    return None;
                }
                let info = ctx.info(&g);
                if info.bytes < 100 * MB || ctx.now - info.newest < window {
                    return None;
                }
                let mut proofs = vec![Proof::new(
                    true,
                    "codex-only",
                    "no commits, nothing staged, every ref is refs/codex/*",
                )];
                proofs.extend(Guard::standard(&g, &info, ctx, true, Some(window), false));
                proofs.push(Guard::no_writer(&ctx.procs));
                Some(Candidate::new(
                    self.id(),
                    "Codex undo store (.git)",
                    g.clone(),
                    info.bytes,
                    Tier::Judgment,
                    Agent::Codex,
                    "per-turn checkpoints only; no commits, nothing staged. You lose undo for those old turns",
                    Action::Remove { paths: vec![g] },
                    proofs,
                    Some(info.newest),
                    Some(info.newest_path),
                ))
            })
            .collect()
    }

    fn advise(&self, ctx: &Context) -> Vec<Advisory> {
        ctx.repos()
            .into_iter()
            .filter_map(|g| {
                if !ctx.is_codex(&g) {
                    return None;
                }
                let info = ctx.info(&g);
                if info.bytes < 5 * GB || ctx.now - info.newest >= 86400.0 {
                    return None;
                }
                let repo_name = tilde(&parent_dir(&g));
                Some(Advisory {
                    title: format!("Codex keeps saving copies of {}", repo_name),
                    detail: format!(
                        "So it can undo, Codex snapshots the whole folder every turn, big generated files included. Those copies are {} and growing.",
                        fmt_bytes(info.bytes)
                    ),
                    fix: "Move generated files (meshes, zips, run folders) out of that folder, or add them to its .gitignore.".to_string(),
                    bytes: info.bytes,
                    agent: Agent::Codex,
                })
            })
            .collect()
    }
}

// MARK: - 10. Agent task worktrees (Codex & Claude Code)

struct CodexWorktreeRule;
impl Rule for CodexWorktreeRule {
    fn id(&self) -> &'static str {
        "codex.worktrees"
    }
    fn summary(&self) -> &'static str {
        "finished Codex and Claude task worktrees (committed & pushed work stays in the main repo)"
    }
    fn scan(&self, ctx: &Context) -> Vec<Candidate> {
        if !ctx.directive.enabled(self.id(), true) {
            return Vec::new();
        }
        let window = ctx.directive.quiet_secs().max(72.0 * 3600.0);
        let mut out = Vec::new();

        // ~/.codex/worktrees/<task>/<repo>
        for task in children(&expand("~/.codex/worktrees")) {
            if !is_dir(&task) {
                continue;
            }
            for wt in children(&task) {
                if is_dir(&wt) && exists(&format!("{}/.git", wt)) {
                    let info = measure(&wt);
                    if info.bytes < 20 * MB {
                        continue;
                    }
                    let task_name = file_name(&task);
                    let wt_name = file_name(&wt);
                    let mut proofs = vec![Proof::new(
                        true,
                        "agent",
                        format!("Codex task worktree ({})", task_name),
                    )];
                    proofs.extend(Guard::standard(&wt, &info, ctx, true, Some(window), true));
                    out.push(Candidate::new(
                        self.id(),
                        format!("Codex worktree {}/{}", task_name, wt_name),
                        wt.clone(),
                        info.bytes,
                        Tier::Judgment,
                        Agent::Codex,
                        "a finished task's checkout; committed work lives on in the main repo",
                        Action::Remove { paths: vec![wt] },
                        proofs,
                        Some(info.newest),
                        Some(info.newest_path),
                    ));
                }
            }
        }

        // <workspace>/.claude/worktrees/<wt>
        for w in ctx.footprint().deep_workspaces() {
            let cw_root = format!("{}/.claude/worktrees", w.path);
            if !is_dir(&cw_root) {
                continue;
            }
            for wt in children(&cw_root) {
                if is_dir(&wt) && exists(&format!("{}/.git", wt)) {
                    let info = measure(&wt);
                    if info.bytes < 20 * MB {
                        continue;
                    }
                    let wt_name = file_name(&wt);
                    let mut proofs = vec![Proof::new(
                        true,
                        "agent",
                        format!("Claude Code worktree ({})", wt_name),
                    )];
                    proofs.extend(Guard::standard(&wt, &info, ctx, true, Some(window), true));
                    out.push(Candidate::new(
                        self.id(),
                        format!("Claude worktree {}", wt_name),
                        wt.clone(),
                        info.bytes,
                        Tier::Judgment,
                        Agent::Claude,
                        "a finished Claude task's git worktree; committed & pushed work stays in the main repo",
                        Action::Remove { paths: vec![wt] },
                        proofs,
                        Some(info.newest),
                        Some(info.newest_path),
                    ));
                }
            }
        }

        out
    }
}

// MARK: - 11. Stale regenerable build caches in agent workspaces

struct AgentBuildArtifactsRule;
impl Rule for AgentBuildArtifactsRule {
    fn id(&self) -> &'static str {
        "agent.build-cache"
    }
    fn summary(&self) -> &'static str {
        "stale multi-hundred-MB compiler caches (target/debug/incremental, .next/cache, .turbo/cache) in inactive agent workspaces"
    }
    fn scan(&self, ctx: &Context) -> Vec<Candidate> {
        if !ctx.directive.enabled(self.id(), true) {
            return Vec::new();
        }
        let window = (ctx.directive.stale_days * 86400.0).max(ctx.directive.quiet_secs());
        let min_bytes = 250 * MB;
        let fp = ctx.footprint();
        let mut out = Vec::new();

        for w in fp.deep_workspaces() {
            if !is_dir(&w.path) || ctx.directive.is_protected(&w.path).is_some() {
                continue;
            }
            let targets = [
                (
                    format!("{}/target/debug/incremental", w.path),
                    format!("{}/Cargo.toml", w.path),
                    "Rust incremental debug cache",
                    "cargo rebuilds incremental artifacts automatically on next compile",
                ),
                (
                    format!("{}/.next/cache", w.path),
                    format!("{}/package.json", w.path),
                    "Next.js build cache",
                    "Next.js regenerates .next/cache automatically on next build/dev",
                ),
                (
                    format!("{}/.turbo/cache", w.path),
                    format!("{}/package.json", w.path),
                    "Turborepo local cache",
                    "Turborepo regenerates .turbo/cache automatically on next run",
                ),
            ];
            for (cache_dir, marker, label, why) in targets {
                if !is_dir(&cache_dir) || !exists(&marker) {
                    continue;
                }
                if ctx.directive.is_protected(&cache_dir).is_some() {
                    continue;
                }
                let info = measure(&cache_dir);
                if info.bytes < min_bytes || ctx.now - info.newest < window {
                    continue;
                }
                let mut proofs = vec![
                    Guard::agent(&w.path, ctx)
                        .unwrap_or_else(|| Proof::new(true, "agent", "agent workspace")),
                    Proof::new(true, "regenerable", why),
                ];
                proofs.extend(Guard::standard(
                    &cache_dir,
                    &info,
                    ctx,
                    true,
                    Some(window),
                    false,
                ));
                out.push(Candidate::new(
                    self.id(),
                    format!("{} in {}", label, file_name(&w.path)),
                    cache_dir.clone(),
                    info.bytes,
                    Tier::Regenerable,
                    fp.agent_for(&w.path).unwrap_or(Agent::Unknown),
                    why,
                    Action::Remove {
                        paths: vec![cache_dir],
                    },
                    proofs,
                    Some(info.newest),
                    Some(info.newest_path),
                ));
            }
        }
        out
    }
}

// MARK: - 12. User-configured version stores

struct VersionStoreRule;
impl Rule for VersionStoreRule {
    fn id(&self) -> &'static str {
        "store.versions"
    }
    fn summary(&self) -> &'static str {
        "your configured tool version folders (keep newest N)"
    }
    fn scan(&self, ctx: &Context) -> Vec<Candidate> {
        if !ctx.directive.enabled(self.id(), true) {
            return Vec::new();
        }
        let mut out = Vec::new();
        for store in &ctx.directive.version_stores {
            let root = expand(&store.path);
            let kids: Vec<String> = children(&root).into_iter().filter(|p| is_dir(p)).collect();
            if kids.is_empty() {
                continue;
            }
            let groups: Vec<Vec<String>> = if kids
                .iter()
                .all(|k| children(k).into_iter().filter(|p| is_dir(p)).count() > store.keep)
            {
                kids.iter()
                    .map(|k| children(k).into_iter().filter(|p| is_dir(p)).collect())
                    .collect()
            } else {
                vec![kids]
            };

            for mut g in groups {
                g.sort_by(|a, b| {
                    mtime(a)
                        .unwrap_or(0.0)
                        .partial_cmp(&mtime(b).unwrap_or(0.0))
                        .unwrap_or(std::cmp::Ordering::Equal)
                });
                if g.len() <= store.keep {
                    continue;
                }
                let old: Vec<String> = g[..g.len() - store.keep]
                    .iter()
                    .filter(|p| ctx.open.holder(p).is_none())
                    .cloned()
                    .collect();
                if old.is_empty() {
                    continue;
                }
                let mut bytes = 0i64;
                let mut ro = 0usize;
                for o in &old {
                    let i = measure(o);
                    bytes += i.bytes;
                    ro += i.read_only;
                }
                let parent = parent_dir(&old[0]);
                let mut proofs = vec![
                    Proof::new(true, "idle", "none open by any process"),
                    Proof::new(true, "keep", format!("newest {} kept", store.keep)),
                    Guard::unprotected(&parent, ctx),
                ];
                if ro > 0 {
                    proofs.push(if store.allow_read_only {
                        Proof::new(
                            true,
                            "writable",
                            format!("{} read-only files; you allowed unlocking", ro),
                        )
                    } else {
                        Proof::new(
                            false,
                            "writable",
                            format!(
                                "{} files are write-protected, looks deliberate (allow with --force)",
                                ro
                            ),
                        )
                    });
                }
                let mut c = Candidate::new(
                    self.id(),
                    format!("{} old tool versions", old.len()),
                    parent,
                    bytes,
                    Tier::Regenerable,
                    Agent::Apps,
                    "tool keeps every version it ever installed",
                    Action::Remove { paths: old },
                    proofs,
                    None,
                    None,
                );
                c.needs_force = ro > 0 && !store.allow_read_only;
                out.append(&mut vec![c]);
            }
        }
        out
    }
}

// MARK: - 13. User-configured session folders

struct SessionStoreRule;
impl Rule for SessionStoreRule {
    fn id(&self) -> &'static str {
        "store.sessions"
    }
    fn summary(&self) -> &'static str {
        "your configured per-run session folders older than N hours"
    }
    fn scan(&self, ctx: &Context) -> Vec<Candidate> {
        if !ctx.directive.enabled(self.id(), true) {
            return Vec::new();
        }
        let mut out = Vec::new();
        for store in &ctx.directive.session_stores {
            let window = (store.older_than_hours * 3600.0).max(ctx.directive.quiet_secs());
            let root = expand(&store.path);
            let mut stale = Vec::new();
            let mut bytes = 0i64;
            let mut newest = 0.0f64;
            for d in children(&root) {
                let info = measure(&d);
                if ctx.now - info.newest >= window && ctx.open.holder(&d).is_none() {
                    stale.push(d);
                    bytes += info.bytes;
                    newest = newest.max(info.newest);
                }
            }
            if stale.is_empty() || bytes <= 10 * MB {
                continue;
            }
            out.push(Candidate::new(
                self.id(),
                format!("{} stale sessions", stale.len()),
                root.clone(),
                bytes,
                Tier::Orphan,
                Agent::Apps,
                format!("finished runs nobody has touched in {}", hours_str(window)),
                Action::Remove { paths: stale },
                vec![
                    Proof::new(
                        true,
                        "quiet",
                        format!("newest file in any of them is {} old", age_str(newest, ctx.now)),
                    ),
                    Proof::new(true, "idle", "none open by any process"),
                    Guard::unprotected(&root, ctx),
                ],
                Some(newest),
                None,
            ));
        }
        out
    }
}

// MARK: - 14. Old transcripts (opt-in, off by default)

struct TranscriptRule;
impl Rule for TranscriptRule {
    fn id(&self) -> &'static str {
        "agent.transcripts"
    }
    fn summary(&self) -> &'static str {
        "agent session transcripts older than 30 days (off by default: they're context)"
    }
    fn default_on(&self) -> bool {
        false
    }
    fn scan(&self, ctx: &Context) -> Vec<Candidate> {
        let on = ctx.directive.enabled(self.id(), false);
        let month = 30.0 * 86400.0;
        let mut out = Vec::new();

        // Codex: ~/.codex/sessions/YYYY/MM
        for y in children(&expand("~/.codex/sessions")) {
            for m in children(&y) {
                if !is_dir(&m) {
                    continue;
                }
                let info = measure(&m);
                if info.bytes <= 50 * MB || ctx.now - info.newest <= month {
                    continue;
                }
                let mut proofs = Guard::standard(&m, &info, ctx, true, Some(month), false);
                if !on {
                    proofs.push(Proof::new(
                        false,
                        "opt-in",
                        "transcripts are context for future sessions; enable with `balle directive rule agent.transcripts on`",
                    ));
                }
                out.push(Candidate::new(
                    self.id(),
                    "old Codex transcripts",
                    m.clone(),
                    info.bytes,
                    Tier::Judgment,
                    Agent::Codex,
                    "old session logs",
                    Action::Remove { paths: vec![m] },
                    proofs,
                    Some(info.newest),
                    Some(info.newest_path),
                ));
            }
        }

        // Claude Code: ~/.claude/projects/<proj>
        for p in children(&expand("~/.claude/projects")) {
            if !is_dir(&p) {
                continue;
            }
            let info = measure(&p);
            if info.bytes <= 50 * MB || ctx.now - info.newest <= month {
                continue;
            }
            let mut proofs = Guard::standard(&p, &info, ctx, true, Some(month), false);
            if !on {
                proofs.push(Proof::new(
                    false,
                    "opt-in",
                    "transcripts are context for future sessions; enable with `balle directive rule agent.transcripts on`",
                ));
            }
            out.push(Candidate::new(
                self.id(),
                format!("old Claude transcripts ({})", file_name(&p)),
                p.clone(),
                info.bytes,
                Tier::Judgment,
                Agent::Claude,
                "old Claude Code project session logs (>30d)",
                Action::Remove { paths: vec![p] },
                proofs,
                Some(info.newest),
                Some(info.newest_path),
            ));
        }

        out
    }
}

// MARK: - 15. Identical large files merged into CoW reflinks (deep)

struct DuplicateRule;
impl DuplicateRule {
    fn group_key(p: &str, roots: &[String]) -> String {
        let Some(r) = roots.iter().find(|r| p.starts_with(&format!("{}/", r))) else {
            return parent_dir(p);
        };
        let rel = &p[r.len() + 1..];
        let parts: Vec<&str> = rel.split('/').collect();
        let take_n = 2.min(parts.len().saturating_sub(1));
        if take_n == 0 {
            r.clone()
        } else {
            format!("{}/{}", r, parts[..take_n].join("/"))
        }
    }
}

impl Rule for DuplicateRule {
    fn id(&self) -> &'static str {
        "dupes.clone"
    }
    fn summary(&self) -> &'static str {
        "identical big files merged into CoW reflinks/clones (lossless)"
    }
    fn deep(&self) -> bool {
        true
    }
    fn scan(&self, ctx: &Context) -> Vec<Candidate> {
        if !ctx.directive.enabled(self.id(), true) {
            return Vec::new();
        }
        let min_bytes = (ctx.directive.dupe_min_mb * 1_048_576.0) as i64;
        let fp = ctx.footprint();
        let roots: Vec<String> = fp
            .deep_workspaces()
            .into_iter()
            .map(|w| w.path.clone())
            .filter(|p| is_dir(p) && ctx.directive.is_protected(p).is_none())
            .collect();
        if roots.is_empty() {
            return Vec::new();
        }

        // Check CoW support per device (`st_dev`) so files across mounts never mix and ext4 won't fail
        let mut dev_cow: HashMap<u64, bool> = HashMap::new();
        // Key by (st_dev, size) so cross-mount duplicates are never paired for clone_file!
        let mut by_dev_size: HashMap<(u64, i64), Vec<String>> = HashMap::new();

        for r in &roots {
            if let Ok(rm) = fs::symlink_metadata(r) {
                let dev = rm.dev();
                let supported = *dev_cow
                    .entry(dev)
                    .or_insert_with(|| supports_cow_clone(r));
                if !supported {
                    continue;
                }
            }
            ctx.progress(&format!("looking for identical files in {}", tilde(r)));
            walk_regular_files(r, &mut |p, m| {
                let size = m.len() as i64;
                if size >= min_bytes && m.nlink() == 1 && ctx.directive.is_protected(p).is_none() {
                    by_dev_size
                        .entry((m.dev(), size))
                        .or_default()
                        .push(p.to_string());
                }
            });
        }

        let mut groups: HashMap<String, (Vec<Vec<String>>, i64)> = HashMap::new();
        for ((_dev, size), paths) in by_dev_size {
            if paths.len() < 2 {
                continue;
            }
            let mut by_head: HashMap<String, Vec<String>> = HashMap::new();
            for p in paths {
                if let Some(h) = sha256(&p, Some(1 << 20)) {
                    by_head.entry(h).or_default().push(p);
                }
            }
            for (_, ps) in by_head {
                if ps.len() < 2 {
                    continue;
                }
                let mut by_full: HashMap<String, Vec<String>> = HashMap::new();
                for p in ps {
                    if let Some(h) = sha256(&p, None) {
                        by_full.entry(h).or_default().push(p);
                    }
                }
                for (_, mut same) in by_full {
                    if same.len() < 2 {
                        continue;
                    }
                    same.sort_by(|a, b| {
                        mtime(a)
                            .unwrap_or(0.0)
                            .partial_cmp(&mtime(b).unwrap_or(0.0))
                            .unwrap_or(std::cmp::Ordering::Equal)
                    });
                    let keep_off = physical_offset(&same[0]);
                    let dups: Vec<String> = same[1..]
                        .iter()
                        .filter(|p| keep_off.is_none() || physical_offset(p) != keep_off)
                        .cloned()
                        .collect();
                    if dups.is_empty() {
                        continue;
                    }
                    let key = Self::group_key(&same[0], &roots);
                    let entry = groups.entry(key).or_insert_with(|| (Vec::new(), 0));
                    let mut set = vec![same[0].clone()];
                    let dup_count = dups.len() as i64;
                    set.extend(dups);
                    entry.0.push(set);
                    entry.1 += size * dup_count;
                }
            }
        }

        let cow_label = if cfg!(target_os = "macos") {
            "APFS clone: editing one later won't change the other"
        } else {
            "CoW reflink (FICLONE): editing one later won't change the other"
        };

        groups
            .into_iter()
            .filter_map(|(key, (sets, bytes))| {
                if bytes < 64 * MB {
                    return None;
                }
                let files: usize = sets.iter().map(|s| s.len() - 1).sum();
                let busy = sets.iter().flatten().find(|p| {
                    ctx.open.paths.contains_key(*p)
                        || ctx.now - mtime(p).unwrap_or(ctx.now) < 3600.0
                });
                let idle_proof = match busy {
                    None => Proof::new(true, "idle", "none open or written in the last hour"),
                    Some(b) => Proof::new(
                        false,
                        "idle",
                        format!("{} is open or just written", suffix_path(&tilde(b), 40)),
                    ),
                };
                Some(Candidate::new(
                    self.id(),
                    format!("{} duplicate file{}", files, if files == 1 { "" } else { "s" }),
                    key.clone(),
                    bytes,
                    Tier::Lossless,
                    fp.agent_for(&key).unwrap_or(Agent::Unknown),
                    format!(
                        "{} set{} of byte-identical files; every path stays, storage gets shared",
                        sets.len(),
                        if sets.len() == 1 { "" } else { "s" }
                    ),
                    Action::CloneMerge { sets },
                    vec![
                        Guard::agent(&key, ctx)
                            .unwrap_or_else(|| Proof::new(true, "agent", "agent workspace")),
                        Proof::new(true, "identical", "SHA-256 match, full contents"),
                        idle_proof,
                        Proof::new(true, "lossless", cow_label),
                    ],
                    None,
                    None,
                ))
            })
            .collect()
    }
}

fn walk_regular_files(root: &str, body: &mut dyn FnMut(&str, &fs::Metadata)) {
    const SKIP: &[&str] = &[".git", "node_modules", ".build", "Library", ".Trash", "target"];
    let Ok(root_meta) = fs::symlink_metadata(root) else {
        return;
    };
    let root_dev = root_meta.dev();
    let mut stack = vec![root.to_string()];
    while let Some(dir) = stack.pop() {
        let Ok(rd) = fs::read_dir(&dir) else { continue };
        for entry in rd.flatten() {
            let name = entry.file_name();
            let ns = name.to_string_lossy();
            let p = entry.path();
            let Ok(m) = fs::symlink_metadata(&p) else {
                continue;
            };
            if m.dev() != root_dev {
                continue;
            }
            let ft = m.file_type();
            if ft.is_dir() {
                if !SKIP.contains(&ns.as_ref()) {
                    stack.push(p.to_string_lossy().into_owned());
                }
            } else if ft.is_file() {
                body(&p.to_string_lossy(), &m);
            }
        }
    }
}

// MARK: - 16. Stale work output (deep, judgment)

struct StaleWorkRule;
impl Rule for StaleWorkRule {
    fn id(&self) -> &'static str {
        "agent.stale-output"
    }
    fn summary(&self) -> &'static str {
        "big folders inside agent workspaces untouched for N days (always asks)"
    }
    fn deep(&self) -> bool {
        true
    }
    fn scan(&self, ctx: &Context) -> Vec<Candidate> {
        if !ctx.directive.enabled(self.id(), true) {
            return Vec::new();
        }
        let min_bytes = (ctx.directive.stale_min_gb * (GB as f64)) as i64;
        let window = ctx.directive.stale_days * 86400.0;
        let fp = ctx.footprint();
        let mut out = Vec::new();

        fn visit(
            dir: &str,
            depth: usize,
            min_bytes: i64,
            window: f64,
            ctx: &Context,
            fp: &crate::agents::Footprint,
            out: &mut Vec<Candidate>,
        ) {
            for c in children(dir) {
                let name = file_name(&c);
                if name.starts_with('.') || !is_dir(&c) {
                    continue;
                }
                if ctx.directive.is_protected(&c).is_some() {
                    continue;
                }
                let info = measure(&c);
                if info.bytes < min_bytes {
                    continue;
                }
                if ctx.now - info.newest >= window {
                    let mut proofs = vec![Guard::agent(&c, ctx)
                        .unwrap_or_else(|| Proof::new(true, "agent", "agent workspace"))];
                    proofs.extend(Guard::standard(&c, &info, ctx, true, Some(window), true));
                    if let Some(w) = Guard::writable(&info, false) {
                        proofs.push(w);
                    }
                    let mut cand = Candidate::new(
                        "agent.stale-output",
                        name,
                        c.clone(),
                        info.bytes,
                        Tier::Judgment,
                        fp.agent_for(&c).unwrap_or(Agent::Unknown),
                        format!(
                            "agent output nobody has touched in {}+ days",
                            ctx.directive.stale_days as i64
                        ),
                        Action::Remove { paths: vec![c] },
                        proofs,
                        Some(info.newest),
                        Some(info.newest_path),
                    );
                    cand.needs_force = info.read_only > 0;
                    out.push(cand);
                } else if depth < 3 {
                    visit(&c, depth + 1, min_bytes, window, ctx, fp, out);
                }
            }
        }

        for w in fp.deep_workspaces() {
            if is_dir(&w.path) && ctx.directive.is_protected(&w.path).is_none() {
                ctx.progress(&format!("measuring output in {}", tilde(&w.path)));
                visit(&w.path, 1, min_bytes, window, ctx, &fp, &mut out);
            }
        }
        out
    }
}
