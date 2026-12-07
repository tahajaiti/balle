use std::collections::HashSet;
use std::fmt;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use crate::directive::Directive;
use crate::fs::{
    children, cow_clone_file, exists, is_dir, make_writable_recursive, measure, process_list,
    run_status, sha256, tilde, DiskStatus, OpenFiles,
};
use crate::guards::{age_str, Guard};
use crate::json::{format_iso8601, now_secs, parse_iso8601, Json};
use crate::ledger::{Event, EventKind, Ledger};
use crate::model::{Action, Candidate, Tier};
use crate::rules::MB;
use crate::scanner::LastScan;

#[derive(Clone, Debug)]
pub struct Outcome {
    pub id: String,
    pub title: String,
    pub ok: bool,
    pub freed: i64,
    pub held: bool,
    pub note: String,
}

impl Outcome {
    pub fn to_json(&self) -> Json {
        Json::obj()
            .with("id", self.id.clone())
            .with("title", self.title.clone())
            .with("ok", self.ok)
            .with("freed", self.freed)
            .with("held", self.held)
            .with("note", self.note.clone())
    }
}

#[derive(Clone, Debug)]
pub enum CompactError {
    GuardFailed(String),
    NotFound(String),
    Io(String),
}

impl fmt::Display for CompactError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CompactError::GuardFailed(s) => write!(f, "guard failed: {}", s),
            CompactError::NotFound(_) => write!(f, "already gone"),
            CompactError::Io(s) => write!(f, "{}", s),
        }
    }
}

pub struct Compactor;

impl Compactor {
    pub fn run(
        c: &Candidate,
        hold: bool,
        force: bool,
        directive: &Directive,
        open: Option<&OpenFiles>,
    ) -> Outcome {
        let owned_open;
        let open_ref = match open {
            Some(o) => o,
            None => {
                owned_open = OpenFiles::load();
                &owned_open
            }
        };

        // Measure free space on the actual mount holding the candidate!
        let probe_path = c
            .action
            .touched()
            .into_iter()
            .find(|p| exists(p))
            .unwrap_or_else(|| c.path.clone());
        let before = DiskStatus::current_for(&probe_path).free;

        let mut note = String::new();
        let mut held = false;

        if let Err(err) = Self::recheck(c, directive, open_ref, force).and_then(|_| {
            Self::perform(
                &c.action,
                c,
                hold,
                force,
                directive,
                &mut note,
                &mut held,
            )
        }) {
            if matches!(err, CompactError::NotFound(_)) {
                LastScan::drop_ids(&HashSet::from([c.id.clone()]));
            }
            return Outcome {
                id: c.id.clone(),
                title: c.title.clone(),
                ok: false,
                freed: 0,
                held: false,
                note: err.to_string(),
            };
        }

        let after = DiskStatus::current_for(&probe_path).free;
        let mut freed = (after - before).max(0);
        // On tmpfs or busy filesystems where statvfs coarseness reports 0 despite removing files,
        // fall back to candidate bytes for small/medium items so reporting isn't misleadingly 0 B.
        if !held && freed == 0 && c.bytes > 0 && c.bytes < 64 * MB {
            freed = c.bytes;
        }

        Ledger::append(
            Event::new(if held {
                EventKind::Held
            } else {
                EventKind::Compacted
            })
            .with_rule(c.rule.clone())
            .with_path(c.path.clone())
            .with_bytes(if held { c.bytes } else { freed })
            .with_agent(c.agent),
        );

        if !held && freed < c.bytes / 3 && c.bytes > 100 * MB && note.is_empty() {
            note = "freed less than its size: some blocks are shared with other files (CoW reflinks/snapshots)".to_string();
        }
        LastScan::drop_ids(&HashSet::from([c.id.clone()]));

        Outcome {
            id: c.id.clone(),
            title: c.title.clone(),
            ok: true,
            freed,
            held,
            note,
        }
    }

    fn perform(
        action: &Action,
        c: &Candidate,
        hold: bool,
        force: bool,
        directive: &Directive,
        note: &mut String,
        held: &mut bool,
    ) -> Result<(), CompactError> {
        match action {
            Action::Many(actions) => {
                for a in actions {
                    Self::perform(a, c, hold, force, directive, note, held)?;
                }
            }
            Action::Remove { paths } => {
                let hold_this = hold && c.tier != Tier::Regenerable && c.tier != Tier::Lossless;
                let existing: Vec<String> = paths.iter().filter(|p| exists(p)).cloned().collect();
                if hold_this {
                    Holding::hold(c, &existing)?;
                    *held = true;
                    *note = format!(
                        "in holding bay for {}h, `balle rescue {}` to undo",
                        directive.hold_hours as i64, c.id
                    );
                } else {
                    for p in existing {
                        Self::remove_path(&p, force)?;
                    }
                }
            }
            Action::Empty { dir } => {
                for p in children(dir) {
                    Self::remove_path(&p, force)?;
                }
            }
            Action::CloneMerge { sets } => {
                let mut n = 0usize;
                for s in sets {
                    if s.len() >= 2 {
                        n += Self::clone_merge(&s[0], &s[1..])?;
                    }
                }
                *note = format!("{} files now share storage", n);
            }
            Action::GitPrune { repo, expire } => {
                let exp_arg = format!("--expire={}", expire);
                let st = run_status("git", &["-C", repo, "prune", &exp_arg], None);
                if st != 0 {
                    return Err(CompactError::Io(format!("git prune exited {}", st)));
                }
            }
        }
        Ok(())
    }

    fn real_git_dir(work: &str) -> String {
        let g = format!("{}/.git", work.trim_end_matches('/'));
        if let Ok(txt) = fs::read_to_string(&g) {
            if let Some(rest) = txt.strip_prefix("gitdir:") {
                let d = rest.trim();
                return if d.starts_with('/') {
                    d.to_string()
                } else {
                    format!("{}/{}", work.trim_end_matches('/'), d)
                };
            }
        }
        g
    }

    /// Re-runs every relevant guard immediately before touching disk!
    pub fn recheck(
        c: &Candidate,
        directive: &Directive,
        open: &OpenFiles,
        force: bool,
    ) -> Result<(), CompactError> {
        let touched = c.action.touched();
        if !touched.iter().any(|p| exists(p)) {
            return Err(CompactError::NotFound(c.path.clone()));
        }

        for p in &touched {
            if let Some(r) = directive.is_protected(p) {
                return Err(CompactError::GuardFailed(format!(
                    "{} is protected ({})",
                    tilde(p),
                    r
                )));
            }
            let scope = if matches!(c.action, Action::GitPrune { .. }) {
                format!("{}/objects", Self::real_git_dir(p))
            } else {
                p.clone()
            };
            if let Some((proc_name, f)) = open.holder(&scope) {
                return Err(CompactError::GuardFailed(format!(
                    "{} has {} open",
                    proc_name,
                    tilde(&f)
                )));
            }
        }

        if c.needs_force && !force {
            return Err(CompactError::GuardFailed(
                "write-protected; rerun with --force if you mean it".to_string(),
            ));
        }

        // Re-check quiet window for all time-sensitive rules
        let quiet_rules = [
            "agent.scratch",
            "claude.scratch",
            "gemini.scratch",
            "antigravity.scratch",
            "opencode.snapshots",
            "store.sessions",
            "agent.stale-output",
            "agent.build-cache",
            "codex.undo",
            "codex.worktrees",
            "agent.transcripts",
            "engine",
        ];
        if quiet_rules.contains(&c.rule.as_str()) {
            let window = match c.rule.as_str() {
                "agent.stale-output" | "agent.build-cache" => {
                    (directive.stale_days * 86400.0).max(directive.quiet_secs())
                }
                "codex.undo" | "codex.worktrees" => directive.quiet_secs().max(72.0 * 3600.0),
                "agent.transcripts" => 30.0 * 86400.0,
                _ => directive.quiet_secs(),
            };
            let now = now_secs();
            for p in &touched {
                if !exists(p) {
                    continue;
                }
                let info = measure(p);
                if info.exists && now - info.newest < window {
                    return Err(CompactError::GuardFailed(format!(
                        "{} was written {} ago",
                        tilde(&info.newest_path),
                        age_str(info.newest, now)
                    )));
                }
            }
        }

        // Re-check git writer lock for git object/pack/snapshot rules
        if matches!(
            c.rule.as_str(),
            "git.garbage" | "git.unreachable" | "codex.undo" | "opencode.snapshots"
        ) || matches!(c.action, Action::GitPrune { .. })
        {
            let writer_proof = Guard::no_writer(&process_list());
            if !writer_proof.ok {
                return Err(CompactError::GuardFailed(writer_proof.detail));
            }
        }

        // Re-check gitSafe for worktree / directory removals that originally verified git state
        let had_git_proof = c.proofs.iter().any(|p| p.check == "git");
        if had_git_proof {
            for p in &touched {
                if is_dir(p) {
                    if let Some(gp) = Guard::git_safe(p) {
                        if !gp.ok {
                            return Err(CompactError::GuardFailed(gp.detail));
                        }
                    }
                }
            }
        }

        Ok(())
    }

    pub fn remove_path(p: &str, force: bool) -> Result<(), CompactError> {
        let meta = match fs::symlink_metadata(p) {
            Ok(m) => m,
            Err(_) => return Ok(()),
        };
        let try_rm = || -> std::io::Result<()> {
            if meta.file_type().is_dir() {
                fs::remove_dir_all(p)
            } else {
                fs::remove_file(p)
            }
        };
        match try_rm() {
            Ok(()) => Ok(()),
            Err(e) => {
                if !force {
                    return Err(CompactError::Io(format!("{}: {}", tilde(p), e)));
                }
                make_writable_recursive(p);
                try_rm().map_err(|e2| CompactError::Io(format!("{}: {}", tilde(p), e2)))
            }
        }
    }

    /// Replace each dup with a CoW reflink/clone of `keep`, after re-verifying SHA-256 contents.
    pub fn clone_merge(keep: &str, dups: &[String]) -> Result<usize, CompactError> {
        let Some(want) = sha256(keep, None) else {
            return Err(CompactError::NotFound(keep.to_string()));
        };
        let mut n = 0usize;
        for d in dups {
            if sha256(d, None).as_deref() != Some(want.as_str()) {
                continue; // Changed since scan: leave untouched
            }
            let orig_meta = fs::symlink_metadata(d).ok();
            let tmp = format!("{}.balle-clone", d);
            let _ = fs::remove_file(&tmp);
            if let Err(errno) = cow_clone_file(keep, &tmp) {
                let _ = fs::remove_file(&tmp);
                return Err(CompactError::Io(format!(
                    "CoW clone failed for {}: errno {}",
                    tilde(d),
                    errno
                )));
            }
            if let Some(m) = orig_meta {
                let _ = fs::set_permissions(&tmp, fs::Permissions::from_mode(m.permissions().mode()));
            }
            if let Err(e) = fs::rename(&tmp, d) {
                let _ = fs::remove_file(&tmp);
                return Err(CompactError::Io(format!(
                    "rename failed for {}: {}",
                    tilde(d),
                    e
                )));
            }
            n += 1;
        }
        Ok(n)
    }
}

// MARK: - Holding bay (supports cross-mount moves on Linux tmpfs -> /home!)

#[derive(Clone, Debug)]
pub struct HoldItem {
    pub original: String,
    pub stored: String,
}

impl HoldItem {
    pub fn to_json(&self) -> Json {
        Json::obj()
            .with("original", self.original.clone())
            .with("stored", self.stored.clone())
    }

    pub fn from_json(j: &Json) -> Option<Self> {
        Some(Self {
            original: j.get("original")?.as_str()?.to_string(),
            stored: j.get("stored")?.as_str()?.to_string(),
        })
    }
}

#[derive(Clone, Debug)]
pub struct Hold {
    pub id: String,
    pub rule: String,
    pub title: String,
    pub bytes: i64,
    pub at: f64,
    pub items: Vec<HoldItem>,
}

impl Hold {
    pub fn to_json(&self) -> Json {
        Json::obj()
            .with("id", self.id.clone())
            .with("rule", self.rule.clone())
            .with("title", self.title.clone())
            .with("bytes", self.bytes)
            .with("at", format_iso8601(self.at))
            .with(
                "items",
                self.items.iter().map(HoldItem::to_json).collect::<Vec<_>>(),
            )
    }

    pub fn from_json(j: &Json) -> Option<Self> {
        Some(Self {
            id: j.get("id")?.as_str()?.to_string(),
            rule: j.get("rule")?.as_str()?.to_string(),
            title: j.get("title")?.as_str()?.to_string(),
            bytes: j.get("bytes")?.as_i64()?,
            at: parse_iso8601(j.get("at")?.as_str()?)?,
            items: j
                .get("items")?
                .as_array()?
                .iter()
                .filter_map(HoldItem::from_json)
                .collect(),
        })
    }
}

pub struct Holding;

impl Holding {
    pub fn dir() -> String {
        format!("{}/holding", Directive::dir())
    }

    pub fn hold(c: &Candidate, paths: &[String]) -> Result<(), CompactError> {
        let bay = format!("{}/{}-{}", Self::dir(), now_secs() as i64, c.id);
        fs::create_dir_all(&bay).map_err(|e| CompactError::Io(e.to_string()))?;
        let mut items = Vec::new();
        for (i, p) in paths.iter().enumerate() {
            if !exists(p) {
                continue;
            }
            let fname = Path::new(p)
                .file_name()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_else(|| "item".to_string());
            let dest = format!("{}/{}-{}", bay, i, fname);
            move_across_mounts(p, &dest).map_err(|e| {
                CompactError::Io(format!("can't move {} to holding bay: {}", tilde(p), e))
            })?;
            items.push(HoldItem {
                original: p.clone(),
                stored: dest,
            });
        }
        let h = Hold {
            id: c.id.clone(),
            rule: c.rule.clone(),
            title: c.title.clone(),
            bytes: c.bytes,
            at: now_secs(),
            items,
        };
        fs::write(
            format!("{}/manifest.json", bay),
            h.to_json().to_string_pretty(),
        )
        .map_err(|e| CompactError::Io(e.to_string()))?;
        Ok(())
    }

    pub fn list() -> Vec<(String, Hold)> {
        let mut out: Vec<(String, Hold)> = children(&Self::dir())
            .into_iter()
            .filter_map(|bay| {
                let raw = fs::read_to_string(format!("{}/manifest.json", bay)).ok()?;
                let j = Json::parse(&raw).ok()?;
                let h = Hold::from_json(&j)?;
                Some((bay, h))
            })
            .collect();
        out.sort_by(|a, b| {
            a.1.at
                .partial_cmp(&b.1.at)
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        out
    }

    pub fn rescue(id: &str) -> Result<Hold, CompactError> {
        let bays: Vec<(String, Hold)> = Self::list()
            .into_iter()
            .filter(|(bay, h)| h.id == id || bay.ends_with(id))
            .collect();
        let Some((_, first_hold)) = bays.first() else {
            return Err(CompactError::NotFound(format!(
                "nothing with id {} in the holding bay",
                id
            )));
        };
        let mut merged = first_hold.clone();
        merged.items = bays.iter().flat_map(|(_, h)| h.items.clone()).collect();
        for (bay, h) in &bays {
            Self::restore(bay, h)?;
        }
        Ok(merged)
    }

    fn restore(bay: &str, h: &Hold) -> Result<(), CompactError> {
        for it in &h.items {
            if exists(&it.original) {
                return Err(CompactError::Io(format!(
                    "{} exists again; not overwriting",
                    tilde(&it.original)
                )));
            }
            if let Some(parent) = Path::new(&it.original).parent() {
                fs::create_dir_all(parent).map_err(|e| CompactError::Io(e.to_string()))?;
            }
            move_across_mounts(&it.stored, &it.original).map_err(|e| {
                CompactError::Io(format!("couldn't restore {}: {}", tilde(&it.original), e))
            })?;
        }
        let _ = fs::remove_dir_all(bay);
        let mut ev = Event::new(EventKind::Rescued)
            .with_rule(h.rule.clone())
            .with_bytes(h.bytes);
        if let Some(first) = h.items.first() {
            ev = ev.with_path(first.original.clone());
        }
        Ledger::append(ev);
        Ok(())
    }

    pub fn purge(directive: &Directive, all: bool) -> i64 {
        let mut freed_total = 0i64;
        let floor = (directive.floor_gb * 1e9) as i64;
        let now = now_secs();
        for (bay, h) in Self::list() {
            let expired = now - h.at > directive.hold_hours * 3600.0;
            let pressure = DiskStatus::current_for(&bay).free < floor;
            if !(all || expired || pressure) {
                continue;
            }
            let before = DiskStatus::current_for(&bay).free;
            make_writable_recursive(&bay);
            let _ = fs::remove_dir_all(&bay);
            let mut freed = (DiskStatus::current_for(&bay).free - before).max(0);
            if freed == 0 && h.bytes > 0 && h.bytes < 64 * MB {
                freed = h.bytes;
            }
            freed_total += freed;
            let mut ev = Event::new(EventKind::Purged)
                .with_rule(h.rule.clone())
                .with_bytes(freed);
            if let Some(first) = h.items.first() {
                ev = ev.with_path(first.original.clone());
            }
            Ledger::append(ev);
        }
        freed_total
    }
}

/// Tries atomic `fs::rename`; on cross-device link (`EXDEV`, errno 18), copies tree + metadata and deletes source.
fn move_across_mounts(src: &str, dst: &str) -> std::io::Result<()> {
    match fs::rename(src, dst) {
        Ok(()) => Ok(()),
        Err(e) if e.raw_os_error() == Some(18) => {
            copy_recursive(Path::new(src), Path::new(dst))?;
            let meta = fs::symlink_metadata(src)?;
            if meta.file_type().is_dir() {
                fs::remove_dir_all(src)
            } else {
                fs::remove_file(src)
            }
        }
        Err(e) => Err(e),
    }
}

fn copy_recursive(src: &Path, dst: &Path) -> std::io::Result<()> {
    let meta = fs::symlink_metadata(src)?;
    let ft = meta.file_type();
    if ft.is_symlink() {
        let target = fs::read_link(src)?;
        std::os::unix::fs::symlink(target, dst)?;
    } else if ft.is_dir() {
        fs::create_dir_all(dst)?;
        for entry in fs::read_dir(src)? {
            let entry = entry?;
            copy_recursive(&entry.path(), &dst.join(entry.file_name()))?;
        }
        fs::set_permissions(dst, meta.permissions())?;
    } else {
        fs::copy(src, dst)?;
        fs::set_permissions(dst, meta.permissions())?;
    }
    Ok(())
}
