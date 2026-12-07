use std::collections::HashMap;
use std::fs;
use std::io::{BufRead, BufReader, Read};
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use crate::json::Json;
use crate::sha256::sha256_file;
use crate::sys;

pub fn home() -> String {
    if let Ok(h) = std::env::var("HOME") {
        let trimmed = h.trim_end_matches('/');
        if !trimmed.is_empty() {
            return trimmed.to_string();
        }
    }
    "/tmp".to_string()
}

pub fn expand(p: &str) -> String {
    let h = home();
    if p == "~" {
        return h;
    }
    if let Some(rest) = p.strip_prefix("~/") {
        return format!("{}/{}", h, rest);
    }
    p.to_string()
}

pub fn tilde(p: &str) -> String {
    let h = home();
    if p == h {
        return "~".to_string();
    }
    let prefix = format!("{}/", h);
    if let Some(rest) = p.strip_prefix(&prefix) {
        return format!("~/{}", rest);
    }
    p.to_string()
}

/// Normalize lexically (resolving `.` and `..` without failing on non-existent components).
pub fn standardize_path(p: &str) -> String {
    if p.is_empty() {
        return String::new();
    }
    let path = Path::new(p);
    let is_abs = path.is_absolute();
    let mut parts: Vec<String> = Vec::new();
    for comp in path.components() {
        match comp {
            Component::RootDir => {}
            Component::CurDir => {}
            Component::ParentDir => {
                if !parts.is_empty() {
                    parts.pop();
                }
            }
            Component::Normal(os) => {
                parts.push(os.to_string_lossy().into_owned());
            }
            Component::Prefix(pre) => {
                parts.push(pre.as_os_str().to_string_lossy().into_owned());
            }
        }
    }
    if is_abs {
        format!("/{}", parts.join("/"))
    } else if parts.is_empty() {
        ".".to_string()
    } else {
        parts.join("/")
    }
}

/// Canonical OS spelling for `/tmp` and `/var`.
/// On macOS `/tmp` is a symlink to `/private/tmp`; on Linux `/tmp` is `/tmp` directly!
pub fn canonical(p: &str) -> String {
    let s = standardize_path(p);
    #[cfg(target_os = "macos")]
    {
        if s == "/tmp" || s.starts_with("/tmp/") {
            return format!("/private{}", s);
        }
        if let Some(rest) = s.strip_prefix("/private/var/") {
            return format!("/var/{}", rest);
        }
    }
    #[cfg(not(target_os = "macos"))]
    {
        if let Some(rest) = s.strip_prefix("/private/tmp/") {
            return format!("/tmp/{}", rest);
        }
        if s == "/private/tmp" {
            return "/tmp".to_string();
        }
    }
    s
}

pub fn system_tmp_roots() -> Vec<String> {
    let mut roots = Vec::new();
    #[cfg(target_os = "macos")]
    roots.push("/private/tmp".to_string());
    #[cfg(not(target_os = "macos"))]
    roots.push("/tmp".to_string());

    if let Ok(t) = std::env::var("TMPDIR") {
        if !t.trim().is_empty() {
            let c = canonical(t.trim());
            if !roots.contains(&c) && is_dir(&c) {
                roots.push(c);
            }
        }
    }
    roots
}

// MARK: - Disk

#[derive(Copy, Clone, Debug, Default)]
pub struct DiskStatus {
    pub total: i64,
    pub free: i64,
}

impl DiskStatus {
    pub fn used(&self) -> i64 {
        (self.total - self.free).max(0)
    }

    pub fn fraction(&self) -> f64 {
        if self.total > 0 {
            self.used() as f64 / self.total as f64
        } else {
            0.0
        }
    }

    pub fn current() -> Self {
        Self::current_for(&home())
    }

    /// Queries the filesystem holding `path` (walking up to an existing ancestor if `path` was just removed).
    pub fn current_for(path: &str) -> Self {
        let mut cur = PathBuf::from(if path.is_empty() { home() } else { path.to_string() });
        while !cur.exists() {
            if let Some(parent) = cur.parent() {
                if parent.as_os_str().is_empty() {
                    break;
                }
                cur = parent.to_path_buf();
            } else {
                break;
            }
        }
        let target = cur.to_string_lossy();
        if let Some((total, free)) = sys::disk_space(&target) {
            Self { total, free }
        } else if let Some((total, free)) = sys::disk_space(&home()) {
            Self { total, free }
        } else {
            Self { total: 0, free: 0 }
        }
    }

    pub fn to_json(&self) -> Json {
        Json::obj()
            .with("total", self.total)
            .with("free", self.free)
    }
}

// MARK: - Tree measurement

#[derive(Clone, Debug)]
pub struct TreeInfo {
    pub bytes: i64,
    pub files: usize,
    pub newest: f64,
    pub newest_path: String,
    pub read_only: usize,
    pub exists: bool,
    pub dev: u64,
}

impl Default for TreeInfo {
    fn default() -> Self {
        Self {
            bytes: 0,
            files: 0,
            newest: 0.0,
            newest_path: String::new(),
            read_only: 0,
            exists: true,
            dev: 0,
        }
    }
}

/// Walks a file or directory without following symlinks or crossing mount points (`FTS_PHYSICAL | FTS_XDEV`).
/// Measures allocated blocks (`st_blocks * 512`), file count, read-only count, and newest file mtime anywhere inside.
pub fn measure(path: &str) -> TreeInfo {
    measure_ignoring(path, &|_| false)
}

pub fn measure_ignoring(path: &str, ignoring: &dyn Fn(&str) -> bool) -> TreeInfo {
    let mut info = TreeInfo::default();
    let meta = match fs::symlink_metadata(path) {
        Ok(m) => m,
        Err(_) => {
            info.exists = false;
            return info;
        }
    };
    let root_dev = meta.dev();
    info.dev = root_dev;

    let mut note = |p: &str, m: &fs::Metadata| {
        let mtime = m.mtime() as f64;
        if mtime > info.newest && !ignoring(p) {
            info.newest = mtime;
            info.newest_path = p.to_string();
        }
    };

    if !meta.file_type().is_dir() {
        info.bytes = (meta.blocks() as i64).saturating_mul(512);
        info.files = 1;
        if (meta.mode() & 0o200) == 0 && !meta.file_type().is_symlink() {
            info.read_only = 1;
        }
        note(path, &meta);
        return info;
    }

    let mut stack = vec![PathBuf::from(path)];
    while let Some(dir) = stack.pop() {
        let entries = match fs::read_dir(&dir) {
            Ok(e) => e,
            Err(_) => continue,
        };
        for entry in entries.flatten() {
            let p = entry.path();
            let m = match fs::symlink_metadata(&p) {
                Ok(m) => m,
                Err(_) => continue,
            };
            if m.dev() != root_dev {
                continue; // FTS_XDEV: don't cross filesystem boundaries
            }
            let ft = m.file_type();
            if ft.is_dir() {
                stack.push(p);
            } else {
                info.bytes += (m.blocks() as i64).saturating_mul(512);
                info.files += 1;
                if !ft.is_symlink() && (m.mode() & 0o200) == 0 {
                    info.read_only += 1;
                }
                let ps = p.to_string_lossy();
                note(&ps, &m);
            }
        }
    }

    if info.files == 0 {
        info.newest = meta.mtime() as f64;
        info.newest_path = path.to_string();
    }
    info
}

pub fn children(dir: &str) -> Vec<String> {
    let mut out: Vec<String> = match fs::read_dir(dir) {
        Ok(rd) => rd
            .flatten()
            .map(|e| format!("{}/{}", dir.trim_end_matches('/'), e.file_name().to_string_lossy()))
            .collect(),
        Err(_) => Vec::new(),
    };
    out.sort();
    out
}

pub fn is_dir(p: &str) -> bool {
    fs::metadata(p).map(|m| m.is_dir()).unwrap_or(false)
}

pub fn is_symlink_or_exists(p: &str) -> bool {
    fs::symlink_metadata(p).is_ok()
}

pub fn exists(p: &str) -> bool {
    Path::new(p).exists() || fs::symlink_metadata(p).is_ok()
}

pub fn mtime(p: &str) -> Option<f64> {
    fs::symlink_metadata(p).ok().map(|m| m.mtime() as f64)
}

pub fn file_dev(p: &str) -> Option<u64> {
    fs::symlink_metadata(p).ok().map(|m| m.dev())
}

pub fn make_writable_recursive(p: &str) {
    if let Ok(m) = fs::symlink_metadata(p) {
        if !m.file_type().is_symlink() {
            let mode = m.mode();
            if (mode & 0o200) == 0 {
                let _ = fs::set_permissions(p, fs::Permissions::from_mode(mode | 0o200));
            }
        }
        if m.file_type().is_dir() {
            if let Ok(rd) = fs::read_dir(p) {
                for e in rd.flatten() {
                    make_writable_recursive(&e.path().to_string_lossy());
                }
            }
        }
    }
}

pub fn which(name: &str) -> Option<String> {
    if name.contains('/') {
        return is_executable(name).then(|| name.to_string());
    }
    let path_var = std::env::var("PATH").unwrap_or_default();
    let mut dirs: Vec<String> = path_var
        .split(':')
        .filter(|s| !s.is_empty())
        .map(String::from)
        .collect();
    for extra in [
        expand("~/.local/bin"),
        expand("~/.cargo/bin"),
        expand("~/.bun/bin"),
        expand("~/.npm-global/bin"),
        expand("~/.opencode/bin"),
        expand("~/.gemini/antigravity/bin"),
        "/usr/local/bin".to_string(),
        "/usr/bin".to_string(),
        "/bin".to_string(),
        "/usr/sbin".to_string(),
        "/opt/homebrew/bin".to_string(),
    ] {
        if !dirs.contains(&extra) {
            dirs.push(extra);
        }
    }
    for d in dirs {
        let cand = format!("{}/{}", d.trim_end_matches('/'), name);
        if is_executable(&cand) {
            return Some(cand);
        }
    }
    None
}

pub fn is_executable(p: &str) -> bool {
    fs::metadata(p)
        .map(|m| m.is_file() && (m.mode() & 0o111) != 0)
        .unwrap_or(false)
}

// MARK: - Who has what open (native Linux /proc scanner + lsof fallback)

#[derive(Clone, Debug, Default)]
pub struct OpenFiles {
    pub paths: HashMap<String, String>, // open path -> process name
    sorted: Vec<String>,
}

impl OpenFiles {
    pub fn empty() -> Self {
        Self::default()
    }

    pub fn load() -> Self {
        let mut paths = HashMap::new();
        let my_uid = sys::uid();
        let my_pid = std::process::id();

        #[cfg(target_os = "linux")]
        {
            if let Ok(proc_rd) = fs::read_dir("/proc") {
                for entry in proc_rd.flatten() {
                    let fname = entry.file_name();
                    let pid_str = fname.to_string_lossy();
                    let pid: u32 = match pid_str.parse() {
                        Ok(n) => n,
                        Err(_) => continue,
                    };
                    if pid == my_pid {
                        continue;
                    }
                    let proc_dir = entry.path();
                    if let Ok(meta) = fs::symlink_metadata(&proc_dir) {
                        if meta.uid() != my_uid {
                            continue;
                        }
                    } else {
                        continue;
                    }
                    let comm = fs::read_to_string(proc_dir.join("comm"))
                        .map(|s| s.trim().to_string())
                        .unwrap_or_else(|_| "?".to_string());

                    if let Ok(cwd) = fs::read_link(proc_dir.join("cwd")) {
                        let s = cwd.to_string_lossy();
                        let clean = s.strip_suffix(" (deleted)").unwrap_or(&s);
                        if clean.starts_with('/') {
                            paths.insert(clean.to_string(), comm.clone());
                        }
                    }

                    if let Ok(fds) = fs::read_dir(proc_dir.join("fd")) {
                        for fd in fds.flatten() {
                            if let Ok(target) = fs::read_link(fd.path()) {
                                let s = target.to_string_lossy();
                                let clean = s.strip_suffix(" (deleted)").unwrap_or(&s);
                                if clean.starts_with('/')
                                    && !clean.starts_with("/dev/")
                                    && !clean.starts_with("/proc/")
                                {
                                    paths.entry(clean.to_string()).or_insert_with(|| comm.clone());
                                }
                            }
                        }
                    }
                }
            }
        }

        #[cfg(not(target_os = "linux"))]
        {
            let _ = my_pid;
            if let Some(lsof) = which("lsof") {
                let uid_s = my_uid.to_string();
                let out = run(&lsof, &["-n", "-P", "-w", "-F", "cn", "-u", &uid_s], None, 45.0);
                let mut cmd = "?".to_string();
                for line in out.lines() {
                    if let Some(rest) = line.strip_prefix('c') {
                        cmd = rest.to_string();
                    } else if let Some(rest) = line.strip_prefix('n') {
                        if rest.starts_with('/') {
                            paths.insert(rest.to_string(), cmd.clone());
                        }
                    }
                }
            }
        }

        let mut sorted: Vec<String> = paths.keys().cloned().collect();
        sorted.sort();
        Self { paths, sorted }
    }

    /// First process holding something at or under `prefix`: returns `(process_name, open_path)`.
    pub fn holder(&self, prefix: &str) -> Option<(String, String)> {
        if let Some(proc_name) = self.paths.get(prefix) {
            return Some((proc_name.clone(), prefix.to_string()));
        }
        let pre = if prefix.ends_with('/') {
            prefix.to_string()
        } else {
            format!("{}/", prefix)
        };
        let idx = self.sorted.partition_point(|k| k.as_str() < pre.as_str());
        if idx < self.sorted.len() && self.sorted[idx].starts_with(&pre) {
            let f = &self.sorted[idx];
            return Some((self.paths[f].clone(), f.clone()));
        }
        None
    }
}

// MARK: - Processes

pub fn process_list() -> Vec<String> {
    #[cfg(target_os = "linux")]
    {
        let mut out = Vec::new();
        let my_pid = std::process::id();
        if let Ok(rd) = fs::read_dir("/proc") {
            for entry in rd.flatten() {
                let fname = entry.file_name();
                let pid: u32 = match fname.to_string_lossy().parse() {
                    Ok(n) => n,
                    Err(_) => continue,
                };
                if pid == my_pid {
                    continue;
                }
                if let Ok(bytes) = fs::read(entry.path().join("cmdline")) {
                    if !bytes.is_empty() {
                        let line = bytes
                            .split(|&b| b == 0)
                            .filter(|s| !s.is_empty())
                            .map(|s| String::from_utf8_lossy(s).into_owned())
                            .collect::<Vec<_>>()
                            .join(" ");
                        if !line.is_empty() {
                            out.push(line);
                        }
                    }
                }
            }
        }
        out
    }

    #[cfg(not(target_os = "linux"))]
    {
        if let Some(ps) = which("ps") {
            run(&ps, &["-axo", "command="], None, 10.0)
                .lines()
                .map(String::from)
                .collect()
        } else {
            Vec::new()
        }
    }
}

/// Returns `(cmdline, cwd)` pairs for running processes owned by the current user.
/// On Linux this reads `/proc/<pid>/cwd` directly, catching live agents even without `--working-dir` flags!
pub fn user_processes_with_cwd() -> Vec<(String, Option<String>)> {
    #[cfg(target_os = "linux")]
    {
        let mut out = Vec::new();
        let my_uid = sys::uid();
        let my_pid = std::process::id();
        if let Ok(rd) = fs::read_dir("/proc") {
            for entry in rd.flatten() {
                let pid: u32 = match entry.file_name().to_string_lossy().parse() {
                    Ok(n) => n,
                    Err(_) => continue,
                };
                if pid == my_pid {
                    continue;
                }
                let pdir = entry.path();
                if fs::symlink_metadata(&pdir).map(|m| m.uid() != my_uid).unwrap_or(true) {
                    continue;
                }
                let cmdline = match fs::read(pdir.join("cmdline")) {
                    Ok(b) if !b.is_empty() => b
                        .split(|&c| c == 0)
                        .filter(|s| !s.is_empty())
                        .map(|s| String::from_utf8_lossy(s).into_owned())
                        .collect::<Vec<_>>()
                        .join(" "),
                    _ => continue,
                };
                let cwd = fs::read_link(pdir.join("cwd"))
                    .ok()
                    .map(|p| p.to_string_lossy().into_owned());
                out.push((cmdline, cwd));
            }
        }
        out
    }

    #[cfg(not(target_os = "linux"))]
    {
        process_list().into_iter().map(|c| (c, None)).collect()
    }
}

pub fn run(exe: &str, args: &[&str], cwd: Option<&str>, timeout_secs: f64) -> String {
    let resolved = which(exe).unwrap_or_else(|| exe.to_string());
    let mut cmd = Command::new(resolved);
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    if let Some(d) = cwd {
        cmd.current_dir(d);
    }
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(_) => return String::new(),
    };
    let mut stdout = match child.stdout.take() {
        Some(s) => s,
        None => return String::new(),
    };
    let reader = std::thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = stdout.read_to_end(&mut buf);
        buf
    });
    let deadline = Instant::now() + Duration::from_secs_f64(timeout_secs);
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    break;
                }
                std::thread::sleep(Duration::from_millis(15));
            }
            Err(_) => break,
        }
    }
    let data = reader.join().unwrap_or_default();
    String::from_utf8_lossy(&data).into_owned()
}

pub fn run_status(exe: &str, args: &[&str], cwd: Option<&str>) -> i32 {
    let resolved = which(exe).unwrap_or_else(|| exe.to_string());
    let mut cmd = Command::new(resolved);
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    if let Some(d) = cwd {
        cmd.current_dir(d);
    }
    match cmd.status() {
        Ok(st) => st.code().unwrap_or(-1),
        Err(_) => -1,
    }
}

pub fn run_streaming<F>(
    exe: &str,
    args: &[String],
    cwd: Option<&str>,
    timeout_secs: f64,
    extra_env: &[(&str, &str)],
    mut on_line: F,
) -> i32
where
    F: FnMut(&str),
{
    let resolved = which(exe).unwrap_or_else(|| exe.to_string());
    let mut cmd = Command::new(resolved);
    cmd.args(args)
        .env("BALLE_ENGINE", "1")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    for (k, v) in extra_env {
        cmd.env(k, v);
    }
    if let Some(d) = cwd {
        cmd.current_dir(d);
    }
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(_) => return -1,
    };
    let stdout = match child.stdout.take() {
        Some(s) => s,
        None => return -1,
    };

    let (tx, rx) = std::sync::mpsc::channel::<String>();
    std::thread::spawn(move || {
        let reader = BufReader::new(stdout);
        for line in reader.lines().map_while(Result::ok) {
            if tx.send(line).is_err() {
                break;
            }
        }
    });

    let deadline = Instant::now() + Duration::from_secs_f64(timeout_secs);
    loop {
        while let Ok(line) = rx.try_recv() {
            on_line(&line);
        }
        match child.try_wait() {
            Ok(Some(status)) => {
                while let Ok(line) = rx.try_recv() {
                    on_line(&line);
                }
                return status.code().unwrap_or(-1);
            }
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return -1;
                }
                std::thread::sleep(Duration::from_millis(25));
            }
            Err(_) => return -1,
        }
    }
}

// MARK: - SHA-256 & CoW Reflinks

pub fn sha256(path: &str, limit: Option<usize>) -> Option<String> {
    sha256_file(path, limit)
}

pub fn physical_offset(path: &str) -> Option<u64> {
    sys::cow::physical_offset(path)
}

pub fn supports_cow_clone(dir: &str) -> bool {
    sys::cow::supports_clone(dir)
}

pub fn cow_clone_file(src: &str, dst: &str) -> Result<(), i32> {
    sys::cow::clone_file(src, dst)
}
