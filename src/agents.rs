use std::collections::{BTreeSet, HashMap};
use std::fs::{self, File};
use std::io::Read;
use std::path::Path;

use crate::directive::Directive;
use crate::fs::{
    canonical, children, exists, expand, home, is_dir, mtime, standardize_path, system_tmp_roots,
    user_processes_with_cwd, which,
};
use crate::json::{extract_json_string_values, now_secs, Json};
use crate::model::Agent;

#[derive(Clone, Debug)]
pub struct Workspace {
    pub path: String,
    pub agents: BTreeSet<Agent>,
    pub last_seen: f64,
    pub sessions: usize,
    pub broad: bool,
}

#[derive(Clone, Debug, Default)]
pub struct Footprint {
    pub workspaces: Vec<Workspace>,
    pub scratch_refs: HashMap<String, Agent>,
    pub installed: HashMap<Agent, String>,
}

impl Footprint {
    /// Ordered most-specific first so `~/.gemini/antigravity` matches before `~/.gemini`.
    pub const HOMES: &'static [(&'static str, Agent)] = &[
        ("~/.gemini/antigravity", Agent::Antigravity),
        ("~/.gemini/tmp", Agent::Gemini),
        ("~/.gemini/history", Agent::Gemini),
        ("~/.gemini/cli", Agent::Gemini),
        ("~/.gemini", Agent::Gemini),
        ("~/.local/share/claude", Agent::Claude),
        ("~/.claude", Agent::Claude),
        ("~/.codex", Agent::Codex),
        ("~/.local/share/opencode", Agent::OpenCode),
        ("~/.cache/opencode", Agent::OpenCode),
        ("~/.config/opencode", Agent::OpenCode),
    ];

    pub fn deep_workspaces(&self) -> Vec<&Workspace> {
        self.workspaces.iter().filter(|w| !w.broad).collect()
    }

    pub fn agent_for(&self, path: &str) -> Option<Agent> {
        let p = canonical(path);
        if let Some(&a) = self.scratch_refs.get(&p) {
            return Some(a);
        }
        for (h, a) in Self::HOMES {
            let eh = standardize_path(&expand(h));
            if p == eh || p.starts_with(&format!("{}/", eh)) {
                return Some(*a);
            }
        }
        let ws = self.workspace_for(&p)?;
        ws.agents
            .iter()
            .copied()
            .find(|&a| a != Agent::You)
            .or_else(|| ws.agents.iter().next().copied())
    }

    pub fn workspace_for(&self, path: &str) -> Option<&Workspace> {
        let p = standardize_path(path);
        self.workspaces
            .iter()
            .filter(|w| p == w.path || p.starts_with(&format!("{}/", w.path)))
            .max_by_key(|w| w.path.len())
    }
}

pub struct Footprints;

impl Footprints {
    pub fn discover(days: f64, scratch_days: f64, directive: &Directive) -> Footprint {
        let mut ws: HashMap<String, Workspace> = HashMap::new();
        let now = now_secs();
        let since = now - days * 86400.0;

        let mut add = |raw: &str, agent: Agent, at: f64, add_sessions: usize| {
            let trimmed = raw.trim();
            if !trimmed.starts_with('/') {
                return;
            }
            let p = standardize_path(trimmed);
            if !is_dir(&p) || directive.is_protected(&p).is_some() {
                return;
            }
            // Agent homes and temp scratch are handled separately
            for (h, _) in Footprint::HOMES {
                let eh = standardize_path(&expand(h));
                if p == eh || p.starts_with(&format!("{}/", eh)) {
                    return;
                }
            }
            let h = home();
            let inside_home = p == h || p.starts_with(&format!("{}/", h));
            if !inside_home
                && (p == "/tmp"
                    || p.starts_with("/tmp/")
                    || p == "/private/tmp"
                    || p.starts_with("/private/tmp/")
                    || p.starts_with("/var/folders/")
                    || p.starts_with("/private/var/")
                    || p.starts_with("/var/tmp/"))
            {
                return;
            }
            let entry = ws.entry(p.clone()).or_insert_with(|| Workspace {
                broad: Self::is_broad(&p),
                path: p,
                agents: BTreeSet::new(),
                last_seen: 0.0,
                sessions: 0,
            });
            entry.agents.insert(agent);
            if at > entry.last_seen {
                entry.last_seen = at;
            }
            entry.sessions += add_sessions.max(1);
        };

        // 1. Claude Code: ~/.claude/projects/<encoded>/<session>.jsonl
        for proj in children(&expand("~/.claude/projects")) {
            if !is_dir(&proj) {
                continue;
            }
            let files: Vec<String> = children(&proj)
                .into_iter()
                .filter(|f| f.ends_with(".jsonl"))
                .collect();
            let mut newest_file: Option<(String, f64)> = None;
            let mut recent_count = 0usize;
            for f in &files {
                if let Some(m) = mtime(f) {
                    if m >= since {
                        recent_count += 1;
                    }
                    if newest_file.as_ref().map(|x| m > x.1).unwrap_or(true) {
                        newest_file = Some((f.clone(), m));
                    }
                }
            }
            if let Some((newest, m)) = newest_file {
                if m >= since {
                    let head = Self::read_head(&newest, 64 * 1024);
                    let cwds = extract_json_string_values(&head, "cwd");
                    for cwd in cwds {
                        add(&cwd, Agent::Claude, m, recent_count.max(1));
                    }
                }
            }
        }

        // 2. Codex: ~/.codex/sessions/YYYY/MM/DD/*.jsonl
        Self::walk_files_with_ext(&expand("~/.codex/sessions"), ".jsonl", 5, &mut |f, m| {
            if m < since {
                return;
            }
            let head = Self::first_line(f, 32 * 1024);
            for cwd in extract_json_string_values(&head, "cwd") {
                add(&cwd, Agent::Codex, m, 1);
            }
            if let Some(idx) = head.find("\"runtime_workspace_roots\":[") {
                let rest = &head[idx + "\"runtime_workspace_roots\":[".len()..];
                if let Some(end) = rest.find(']') {
                    let arr_txt = format!("[{}]", &rest[..end]);
                    if let Ok(Json::Array(items)) = Json::parse(&arr_txt) {
                        for item in items {
                            if let Some(s) = item.as_str() {
                                add(s, Agent::Codex, m, 1);
                            }
                        }
                    }
                }
            }
        });

        // 3. Gemini CLI: ~/.gemini/projects.json and ~/.gemini/tmp/<hash>/(.project_root | chats/*.json)
        let gemini_projects = expand("~/.gemini/projects.json");
        if exists(&gemini_projects) {
            let m = mtime(&gemini_projects).unwrap_or(now);
            if let Ok(raw) = fs::read_to_string(&gemini_projects) {
                if let Ok(j) = Json::parse(&raw) {
                    if let Some(obj) = j.get("projects").and_then(|x| x.as_object()).or_else(|| j.as_object()) {
                        for (k, v) in obj {
                            if k.starts_with('/') {
                                add(k, Agent::Gemini, m, 1);
                            } else if let Some(s) = v.as_str() {
                                if s.starts_with('/') {
                                    add(s, Agent::Gemini, m, 1);
                                }
                            }
                        }
                    }
                }
            }
        }
        for proj_dir in children(&expand("~/.gemini/tmp")) {
            if !is_dir(&proj_dir) {
                continue;
            }
            let dir_m = mtime(&proj_dir).unwrap_or(0.0);
            let root_marker = format!("{}/.project_root", proj_dir);
            if exists(&root_marker) {
                let m = mtime(&root_marker).unwrap_or(dir_m);
                if m >= since {
                    if let Ok(p) = fs::read_to_string(&root_marker) {
                        add(p.trim(), Agent::Gemini, m, 1);
                    }
                }
            }
            let chats_dir = format!("{}/chats", proj_dir);
            if is_dir(&chats_dir) {
                for chat in children(&chats_dir) {
                    if !chat.ends_with(".json") && !chat.ends_with(".jsonl") {
                        continue;
                    }
                    let Some(m) = mtime(&chat) else { continue };
                    if m < since {
                        continue;
                    }
                    let head = Self::read_head(&chat, 32 * 1024);
                    for key in ["cwd", "projectRoot", "workspace"] {
                        for val in extract_json_string_values(&head, key) {
                            add(&val, Agent::Gemini, m, 1);
                        }
                    }
                }
            }
        }

        // 4. Antigravity: ~/.gemini/antigravity/brain/<conv-id>/.system_generated/logs/transcript.jsonl
        for conv in children(&expand("~/.gemini/antigravity/brain")) {
            if !is_dir(&conv) {
                continue;
            }
            let transcript = format!("{}/.system_generated/logs/transcript.jsonl", conv);
            if !exists(&transcript) {
                continue;
            }
            let Some(m) = mtime(&transcript) else { continue };
            if m < since {
                continue;
            }
            let head = Self::read_head(&transcript, 128 * 1024);
            for marker in ["Command Working Directory: ", "Active Workspaces:\\n- "] {
                let mut search = head.as_str();
                while let Some(pos) = search.find(marker) {
                    let after = &search[pos + marker.len()..];
                    let end = after
                        .find(|c: char| matches!(c, '\n' | '\r' | '"' | '\\' | '<'))
                        .unwrap_or(after.len());
                    let candidate = after[..end].trim();
                    if candidate.starts_with('/') {
                        add(candidate, Agent::Antigravity, m, 1);
                    }
                    search = &after[end..];
                }
            }
        }

        // 5. OpenCode: ~/.local/share/opencode/storage/project/*.json & session/**/*.json
        for pf in children(&expand("~/.local/share/opencode/storage/project")) {
            if !pf.ends_with(".json") {
                continue;
            }
            let Some(m) = mtime(&pf) else { continue };
            if m < since {
                continue;
            }
            let head = Self::read_head(&pf, 16 * 1024);
            for wt in extract_json_string_values(&head, "worktree") {
                add(&wt, Agent::OpenCode, m, 1);
            }
        }
        Self::walk_files_with_ext(
            &expand("~/.local/share/opencode/storage/session"),
            ".json",
            4,
            &mut |f, m| {
                if m < since {
                    return;
                }
                let head = Self::read_head(f, 16 * 1024);
                for dir in extract_json_string_values(&head, "directory") {
                    add(&dir, Agent::OpenCode, m, 1);
                }
            },
        );

        // 6. Live agent processes (catches /proc/<pid>/cwd on Linux + --working-dir flags!)
        for (cmd, proc_cwd) in user_processes_with_cwd() {
            let first_arg = cmd.split_whitespace().next().unwrap_or("");
            let bin_name = Path::new(first_arg)
                .file_name()
                .map(|s| s.to_string_lossy().to_lowercase())
                .unwrap_or_default();
            let agent = if bin_name == "codex" || cmd.contains("/codex ") {
                Some(Agent::Codex)
            } else if bin_name == "claude" || cmd.contains("/claude ") {
                Some(Agent::Claude)
            } else if bin_name == "gemini" || cmd.contains("/gemini ") {
                Some(Agent::Gemini)
            } else if bin_name == "opencode" || cmd.contains("/opencode ") {
                Some(Agent::OpenCode)
            } else {
                None
            };
            if let Some(ag) = agent {
                if let Some(cwd) = proc_cwd {
                    add(&cwd, ag, now, 1);
                }
                if let Some(idx) = cmd.find("--working-dir ") {
                    let tail = &cmd[idx + "--working-dir ".len()..];
                    if let Some(dir) = tail.split_whitespace().next() {
                        add(dir, ag, now, 1);
                    }
                }
            }
        }

        // 7. User-configured extra roots
        for extra in &directive.roots {
            add(&expand(extra), Agent::You, now, 1);
        }

        // Installed agents
        let mut installed = HashMap::new();
        if let Some(c) = which("claude") {
            installed.insert(Agent::Claude, c);
        }
        if let Some(c) = which("codex").or_else(|| {
            let mac_app =
                "/Applications/ChatGPT.app/Contents/Resources/codex-cli/CodexCLI.app/Contents/MacOS/codex";
            exists(mac_app).then(|| mac_app.to_string())
        }) {
            installed.insert(Agent::Codex, c);
        }
        if let Some(c) = which("gemini") {
            installed.insert(Agent::Gemini, c);
        }
        if let Some(c) = which("opencode") {
            installed.insert(Agent::OpenCode, c);
        }
        if let Some(c) = which("antigravity").or_else(|| which("agy")) {
            installed.insert(Agent::Antigravity, c);
        } else if is_dir(&expand("~/.gemini/antigravity/brain")) {
            installed.insert(Agent::Antigravity, expand("~/.gemini/antigravity"));
        }

        let mut workspaces: Vec<Workspace> = ws.into_values().collect();
        workspaces.sort_by(|a, b| {
            b.last_seen
                .partial_cmp(&a.last_seen)
                .unwrap_or(std::cmp::Ordering::Equal)
        });

        let scratch_refs = if scratch_days > 0.0 {
            Self::discover_scratch_refs(scratch_days)
        } else {
            HashMap::new()
        };

        Footprint {
            workspaces,
            scratch_refs,
            installed,
        }
    }

    pub fn is_broad(p: &str) -> bool {
        let broad_list = [
            "~",
            "~/Desktop",
            "~/Documents",
            "~/Downloads",
            "~/Developer",
            "~/code",
            "~/src",
            "~/projects",
            "~/personal",
            "~/work",
            "~/repos",
            "~/Library",
            "/",
            "/home",
            "/Users",
            "/Applications",
        ];
        let h = home();
        if p.len() <= h.len() {
            return true;
        }
        broad_list
            .iter()
            .map(|b| standardize_path(&expand(b)))
            .any(|b| b == p)
    }

    /// Scans recent session logs across all 5 agents for `/tmp/...` and `$TMPDIR/...` scratch entries.
    fn discover_scratch_refs(days: f64) -> HashMap<String, Agent> {
        let mut refs: HashMap<String, Agent> = HashMap::new();
        let since = now_secs() - days * 86400.0;
        let tmp_roots = system_tmp_roots();
        let primary_tmp = tmp_roots
            .first()
            .cloned()
            .unwrap_or_else(|| "/tmp".to_string());

        let sources: Vec<(String, Agent, usize)> = vec![
            (expand("~/.claude/projects"), Agent::Claude, 4),
            (expand("~/.codex/sessions"), Agent::Codex, 5),
            (expand("~/.gemini/tmp"), Agent::Gemini, 4),
            (expand("~/.gemini/antigravity/brain"), Agent::Antigravity, 5),
            (
                expand("~/.local/share/opencode/storage"),
                Agent::OpenCode,
                5,
            ),
        ];

        let is_allowed_byte = |b: u8| -> bool {
            b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'@' | b'+' | b'-')
        };

        for (root, agent, max_depth) in sources {
            if !is_dir(&root) {
                continue;
            }
            Self::walk_log_files(&root, max_depth, &mut |f, m| {
                if m < since {
                    return;
                }
                let Ok(data) = fs::read(f) else { return };
                for (needle, target_root) in [
                    (&b"/tmp/"[..], primary_tmp.as_str()),
                    (&b"/private/tmp/"[..], primary_tmp.as_str()),
                    (&b"/T/"[..], tmp_roots.last().unwrap_or(&primary_tmp).as_str()),
                ] {
                    let mut i = 0usize;
                    while i + needle.len() < data.len() {
                        if let Some(rel) = find_subslice(&data[i..], needle) {
                            let start = i + rel + needle.len();
                            let mut end = start;
                            while end < data.len() && is_allowed_byte(data[end]) {
                                end += 1;
                            }
                            if end > start {
                                if let Ok(name) = std::str::from_utf8(&data[start..end]) {
                                    if !Self::app_owned(name) {
                                        let full = canonical(&format!("{}/{}", target_root, name));
                                        refs.entry(full).or_insert(agent);
                                    }
                                }
                            }
                            i = end.max(i + rel + 1);
                        } else {
                            break;
                        }
                    }
                }
            });
        }

        refs.retain(|path, _| exists(path));
        refs
    }

    pub fn app_owned(name: &str) -> bool {
        let parts: Vec<&str> = name.split('.').collect();
        if parts.len() >= 3
            && matches!(
                parts[0].to_ascii_lowercase().as_str(),
                "com" | "org" | "net" | "io" | "ai" | "dev" | "app"
            )
        {
            return true;
        }
        // Systemd & X11/Wayland/desktop private temp dirs on Linux + macOS apps
        if name.starts_with("systemd-private-")
            || name.starts_with(".X")
            || name.starts_with("ssh-")
            || name.starts_with("tmux-")
            || name.starts_with("dbus-")
            || name.starts_with("pulse-")
            || name.starts_with("pipewire-")
            || name.starts_with("wayland-")
            || name.starts_with("mozilla_")
            || name.starts_with("Temp-")
        {
            return true;
        }
        matches!(
            name,
            "Neutron"
                | "Autodesk"
                | "TemporaryItems"
                | "Cleanup At Startup"
                | "itunescloudd"
                | "powerlog"
                | "AlTauten"
                | "msoclip"
                | "ExmanProcessMutex"
                | "WebKit"
                | "CrashReporter"
                | "lost+found"
        )
    }

    fn walk_files_with_ext(
        root: &str,
        ext: &str,
        max_depth: usize,
        cb: &mut dyn FnMut(&str, f64),
    ) {
        if !is_dir(root) {
            return;
        }
        let mut stack = vec![(root.to_string(), 0usize)];
        while let Some((dir, depth)) = stack.pop() {
            let Ok(rd) = fs::read_dir(&dir) else { continue };
            for entry in rd.flatten() {
                let p = entry.path();
                let Ok(m) = fs::symlink_metadata(&p) else {
                    continue;
                };
                let ps = p.to_string_lossy().into_owned();
                if m.file_type().is_dir() {
                    if depth < max_depth {
                        stack.push((ps, depth + 1));
                    }
                } else if ps.ends_with(ext) {
                    cb(&ps, m.mtime() as f64);
                }
            }
        }
    }

    fn walk_log_files(root: &str, max_depth: usize, cb: &mut dyn FnMut(&str, f64)) {
        if !is_dir(root) {
            return;
        }
        let mut stack = vec![(root.to_string(), 0usize)];
        while let Some((dir, depth)) = stack.pop() {
            let Ok(rd) = fs::read_dir(&dir) else { continue };
            for entry in rd.flatten() {
                let p = entry.path();
                let Ok(m) = fs::symlink_metadata(&p) else {
                    continue;
                };
                let ps = p.to_string_lossy().into_owned();
                if m.file_type().is_dir() {
                    let name = entry.file_name();
                    let ns = name.to_string_lossy();
                    if depth < max_depth && ns != "snapshot" && ns != "browser_sandbox" {
                        stack.push((ps, depth + 1));
                    }
                } else if (ps.ends_with(".jsonl") || ps.ends_with(".json"))
                    && m.len() <= 64 * 1024 * 1024
                {
                    cb(&ps, m.mtime() as f64);
                }
            }
        }
    }

    fn read_head(path: &str, limit: usize) -> String {
        let Ok(mut f) = File::open(path) else {
            return String::new();
        };
        let mut buf = vec![0u8; limit];
        let n = f.read(&mut buf).unwrap_or(0);
        String::from_utf8_lossy(&buf[..n]).into_owned()
    }

    fn first_line(path: &str, limit: usize) -> String {
        let s = Self::read_head(path, limit);
        s.lines().next().unwrap_or("").to_string()
    }
}

use std::os::unix::fs::MetadataExt;

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || haystack.len() < needle.len() {
        return None;
    }
    let first = needle[0];
    let max = haystack.len() - needle.len();
    let mut i = 0;
    while i <= max {
        if haystack[i] == first && &haystack[i..i + needle.len()] == needle {
            return Some(i);
        }
        i += 1;
    }
    None
}
