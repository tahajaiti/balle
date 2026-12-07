use std::collections::{BTreeSet, HashMap};
use std::fs;
use std::path::Path;
use std::sync::Mutex;
use std::time::Instant;

use crate::agents::{Footprint, Footprints};
use crate::directive::Directive;
use crate::fs::{
    canonical, exists, expand, is_dir, measure, process_list, run, run_status, standardize_path,
    tilde, OpenFiles, TreeInfo,
};
use crate::json::now_secs;
use crate::model::{Agent, Proof};

/// Everything a rule needs to judge a path, gathered once per scan.
pub struct Context {
    pub directive: Directive,
    pub open: OpenFiles,
    pub procs: Vec<String>,
    pub now: f64,
    pub deep: bool,
    progress_cb: Box<dyn Fn(&str) + Send + Sync>,
    measured: Mutex<HashMap<String, TreeInfo>>,
    codex_stores: Mutex<HashMap<String, bool>>,
    footprint_cache: Mutex<Option<Footprint>>,
    repos_cache: Mutex<Option<Vec<String>>>,
}

impl Context {
    pub fn new(
        directive: Directive,
        deep: bool,
        open: Option<OpenFiles>,
        progress: Box<dyn Fn(&str) + Send + Sync>,
    ) -> Self {
        progress("checking which files are open");
        let t0 = Instant::now();
        let open_files = open.unwrap_or_else(OpenFiles::load);
        if std::env::var("BALLE_DEBUG").is_ok() {
            eprintln!("  open-files {:.2}s", t0.elapsed().as_secs_f64());
        }
        let procs = process_list();
        Self {
            directive,
            open: open_files,
            procs,
            now: now_secs(),
            deep,
            progress_cb: progress,
            measured: Mutex::new(HashMap::new()),
            codex_stores: Mutex::new(HashMap::new()),
            footprint_cache: Mutex::new(None),
            repos_cache: Mutex::new(None),
        }
    }

    pub fn progress(&self, msg: &str) {
        (self.progress_cb)(msg);
    }

    pub fn info(&self, path: &str) -> TreeInfo {
        if let Some(v) = self.measured.lock().unwrap().get(path).cloned() {
            return v;
        }
        let v = measure(path);
        self.measured
            .lock()
            .unwrap()
            .insert(path.to_string(), v.clone());
        v
    }

    pub fn is_codex(&self, git_dir: &str) -> bool {
        if let Some(&v) = self.codex_stores.lock().unwrap().get(git_dir) {
            return v;
        }
        let v = is_codex_store(git_dir);
        self.codex_stores
            .lock()
            .unwrap()
            .insert(git_dir.to_string(), v);
        v
    }

    pub fn footprint(&self) -> Footprint {
        if let Some(fp) = self.footprint_cache.lock().unwrap().clone() {
            return fp;
        }
        self.progress("reading agent session records");
        let fp = Footprints::discover(60.0, 10.0, &self.directive);
        *self.footprint_cache.lock().unwrap() = Some(fp.clone());
        fp
    }

    pub fn repos(&self) -> Vec<String> {
        if let Some(r) = self.repos_cache.lock().unwrap().clone() {
            return r;
        }
        self.progress("finding repos agents worked in");
        let fp = self.footprint();
        let deep_roots: Vec<String> = fp.deep_workspaces().into_iter().map(|w| w.path.clone()).collect();
        let mut dirs: BTreeSet<String> = find_git_dirs(&deep_roots, 3).into_iter().collect();
        for w in &fp.workspaces {
            if w.broad && is_dir(&format!("{}/.git", w.path)) {
                dirs.insert(format!("{}/.git", w.path));
            }
        }
        let res: Vec<String> = dirs
            .into_iter()
            .filter(|d| self.directive.is_protected(d).is_none())
            .collect();
        *self.repos_cache.lock().unwrap() = Some(res.clone());
        res
    }
}

/// A `.git` that exists only to hold Codex per-turn undo checkpoints: no commits,
/// nothing staged, every ref under `refs/codex/`.
pub fn is_codex_store(git_dir: &str) -> bool {
    let packed = fs::read_to_string(format!("{}/packed-refs", git_dir)).unwrap_or_default();
    if !is_dir(&format!("{}/refs/codex", git_dir)) && !packed.contains("refs/codex/") {
        return false;
    }
    let Some(work) = Path::new(git_dir).parent().map(|p| p.to_string_lossy().into_owned()) else {
        return false;
    };
    if run_status("git", &["-C", &work, "rev-parse", "--verify", "-q", "HEAD"], None) == 0 {
        return false;
    }
    let refs_out = run(
        "git",
        &["-C", &work, "for-each-ref", "--format=%(refname)"],
        None,
        30.0,
    );
    let refs: Vec<&str> = refs_out.lines().filter(|l| !l.is_empty()).collect();
    if refs.is_empty() || !refs.iter().all(|r| r.starts_with("refs/codex/")) {
        return false;
    }
    run("git", &["-C", &work, "ls-files"], None, 30.0)
        .trim()
        .is_empty()
}

pub fn age_str(epoch_secs: f64, now: f64) -> String {
    let s = now - epoch_secs;
    if s < 0.0 {
        "just now".to_string()
    } else if s < 3600.0 {
        format!("{}m", (s / 60.0) as i64)
    } else if s < 86400.0 * 2.0 {
        format!("{}h", (s / 3600.0) as i64)
    } else {
        format!("{}d", (s / 86400.0) as i64)
    }
}

pub fn hours_str(secs: f64) -> String {
    if secs >= 86400.0 * 2.0 {
        format!("{}d", (secs / 86400.0) as i64)
    } else {
        format!("{}h", (secs / 3600.0) as i64)
    }
}

pub fn suffix_path(s: &str, max_chars: usize) -> String {
    let chars: Vec<char> = s.chars().collect();
    if chars.len() <= max_chars {
        s.to_string()
    } else {
        let keep = max_chars.saturating_sub(1);
        let tail: String = chars[chars.len() - keep..].iter().collect();
        format!("…{}", tail)
    }
}

pub struct Guard;

impl Guard {
    pub fn quiet(info: &TreeInfo, ctx: &Context, window: Option<f64>) -> Proof {
        let w = window.unwrap_or_else(|| ctx.directive.quiet_secs());
        let a = ctx.now - info.newest;
        let newest = if info.newest_path.is_empty() {
            String::new()
        } else {
            format!(" ({})", suffix_path(&tilde(&info.newest_path), 48))
        };
        if a >= w {
            Proof::new(
                true,
                "quiet",
                format!(
                    "newest file inside is {} old{}",
                    age_str(info.newest, ctx.now),
                    newest
                ),
            )
        } else {
            Proof::new(
                false,
                "quiet",
                format!(
                    "written {} ago{}, inside the {} quiet window",
                    age_str(info.newest, ctx.now),
                    newest,
                    hours_str(w)
                ),
            )
        }
    }

    pub fn idle(path: &str, ctx: &Context) -> Proof {
        if let Some((proc_name, file)) = ctx.open.holder(path) {
            Proof::new(
                false,
                "idle",
                format!("{} has {} open", proc_name, suffix_path(&tilde(&file), 40)),
            )
        } else {
            Proof::new(true, "idle", "no process has anything inside open")
        }
    }

    pub fn unprotected(path: &str, ctx: &Context) -> Proof {
        if let Some(p) = ctx.directive.is_protected(path) {
            Proof::new(false, "protected", format!("covered by protect rule {}", p))
        } else {
            Proof::new(true, "unprotected", "not on your protect list")
        }
    }

    /// For anything containing a git work tree: no uncommitted or unpushed work.
    pub fn git_safe(path: &str) -> Option<Proof> {
        let git_dirs = find_git_dirs(&[path.to_string()], 4);
        let trees: Vec<String> = git_dirs
            .into_iter()
            .filter_map(|g| Path::new(&g).parent().map(|p| p.to_string_lossy().into_owned()))
            .collect();
        if trees.is_empty() {
            return None;
        }
        let mut dirty = 0usize;
        let mut unpushed = 0usize;
        for t in &trees {
            let st = run(
                "git",
                &["--no-optional-locks", "-C", t, "status", "--porcelain"],
                None,
                30.0,
            );
            dirty += st.lines().filter(|l| !l.trim().is_empty()).count();
            // Check both HEAD and local branches not reachable from any remote tracking ref
            let up = run(
                "git",
                &[
                    "-C",
                    t,
                    "log",
                    "HEAD",
                    "--branches",
                    "--not",
                    "--remotes",
                    "--oneline",
                ],
                None,
                30.0,
            );
            unpushed += up.lines().filter(|l| !l.trim().is_empty()).count();
        }
        if dirty == 0 && unpushed == 0 {
            Some(Proof::new(
                true,
                "git",
                format!(
                    "{} git checkout{} inside, all committed and pushed",
                    trees.len(),
                    if trees.len() == 1 { "" } else { "s" }
                ),
            ))
        } else {
            let total = dirty + unpushed;
            Some(Proof::new(
                false,
                "git",
                format!(
                    "{} uncommitted and {} unpushed change{} inside, salvage first",
                    dirty,
                    unpushed,
                    if total == 1 { "" } else { "s" }
                ),
            ))
        }
    }

    pub fn writable(info: &TreeInfo, allowed: bool) -> Option<Proof> {
        if info.read_only == 0 {
            return None;
        }
        if allowed {
            Some(Proof::new(
                true,
                "writable",
                format!(
                    "{} read-only files; you allowed balle to unlock them",
                    info.read_only
                ),
            ))
        } else {
            Some(Proof::new(
                false,
                "writable",
                format!(
                    "{} files are write-protected, looks deliberate (allow with --force)",
                    info.read_only
                ),
            ))
        }
    }

    pub fn no_writer(procs: &[String]) -> Proof {
        let verbs = [
            "pack-objects",
            "index-pack",
            "repack",
            " gc",
            "git-gc",
            " prune",
            "multi-pack-index",
            "maintenance",
        ];
        let busy = procs.iter().find(|cmd| {
            let exe = cmd.split_whitespace().next().unwrap_or("");
            let is_git = exe == "git" || exe.ends_with("/git") || exe.contains("git-");
            is_git && verbs.iter().any(|v| cmd.contains(v))
        });
        if let Some(b) = busy {
            let short: String = b.chars().take(60).collect();
            Proof::new(false, "writer", format!("git is busy: {}", short))
        } else {
            Proof::new(true, "writer", "no git pack/gc process running")
        }
    }

    pub fn agent(path: &str, ctx: &Context) -> Option<Proof> {
        let fp = ctx.footprint();
        let p = canonical(path);
        if let Some(a) = fp.scratch_refs.get(&p) {
            return Some(Proof::new(
                true,
                "agent",
                format!("a {} transcript from the last 10 days uses it", a.label()),
            ));
        }
        for (h, a) in Footprint::HOMES {
            let eh = standardize_path(&expand(h));
            if p == eh || p.starts_with(&format!("{}/", eh)) {
                return Some(Proof::new(
                    true,
                    "agent",
                    format!("inside {}'s own folder ({})", a.label(), h),
                ));
            }
        }
        if let Some(w) = fp.workspace_for(&p) {
            let who: Vec<&str> = w
                .agents
                .iter()
                .filter(|&&a| a != Agent::You)
                .map(|a| a.label())
                .collect();
            if who.is_empty() {
                return Some(Proof::new(
                    true,
                    "agent",
                    "inside a workspace you registered",
                ));
            }
            return Some(Proof::new(
                true,
                "agent",
                format!(
                    "made by {}: it works in {} ({} session{}, latest {} ago)",
                    who.join(" + "),
                    tilde(&w.path),
                    w.sessions,
                    if w.sessions == 1 { "" } else { "s" },
                    age_str(w.last_seen, ctx.now)
                ),
            ));
        }
        let name = Path::new(&p)
            .file_name()
            .map(|s| s.to_string_lossy().to_lowercase())
            .unwrap_or_default();
        for (needle, label) in [
            ("codex", "codex"),
            ("claude", "claude"),
            ("gemini", "gemini"),
            ("antigravity", "antigravity"),
            ("opencode", "opencode"),
        ] {
            if name.contains(needle) {
                return Some(Proof::new(true, "agent", format!("named for {}", label)));
            }
        }
        None
    }

    pub fn standard(
        path: &str,
        info: &TreeInfo,
        ctx: &Context,
        check_quiet: bool,
        window: Option<f64>,
        check_git: bool,
    ) -> Vec<Proof> {
        let mut p = Vec::new();
        if check_quiet {
            p.push(Self::quiet(info, ctx, window));
        }
        p.push(Self::idle(path, ctx));
        p.push(Self::unprotected(path, ctx));
        if check_git {
            if let Some(g) = Self::git_safe(path) {
                p.push(g);
            }
        }
        p
    }
}

/// `.git` directories (or worktree `.git` files) under `roots`, without descending into heavy dirs.
pub fn find_git_dirs(roots: &[String], max_depth: usize) -> Vec<String> {
    const SKIP: &[&str] = &[
        "node_modules",
        ".build",
        "Library",
        ".Trash",
        "DerivedData",
        ".venv",
        "venv",
        "__pycache__",
        "target",
        "dist",
        ".next",
        "Pods",
        ".cache",
        ".cargo",
        ".rustup",
    ];
    let mut out = Vec::new();
    for r in roots {
        if !is_dir(r) {
            continue;
        }
        let mut stack = vec![(r.trim_end_matches('/').to_string(), 0usize)];
        while let Some((dir, depth)) = stack.pop() {
            let gd = format!("{}/.git", dir);
            if exists(&gd) {
                out.push(gd);
            }
            if depth >= max_depth {
                continue;
            }
            let Ok(rd) = fs::read_dir(&dir) else { continue };
            for entry in rd.flatten() {
                let name = entry.file_name();
                let ns = name.to_string_lossy();
                if ns.starts_with('.') || SKIP.contains(&ns.as_ref()) {
                    continue;
                }
                let p = entry.path();
                if let Ok(m) = fs::symlink_metadata(&p) {
                    if m.file_type().is_dir() {
                        stack.push((p.to_string_lossy().into_owned(), depth + 1));
                    }
                }
            }
        }
    }
    out
}
