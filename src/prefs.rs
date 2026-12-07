use std::collections::{BTreeSet, HashMap};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::os::unix::fs::MetadataExt;

use crate::directive::Directive;
use crate::fs::{exists, expand, standardize_path, tilde};
use crate::json::{format_iso8601, now_secs, parse_iso8601, Json};
use crate::ledger::{EventKind, Ledger};

pub struct Prefs;

impl Prefs {
    pub fn context_file() -> String {
        format!("{}/context.md", Directive::dir())
    }

    fn old_notes_file() -> String {
        format!("{}/notes.md", Directive::dir())
    }

    fn migrate() {
        let cf = Self::context_file();
        let old = Self::old_notes_file();
        if !exists(&cf) && exists(&old) {
            let _ = fs::rename(&old, &cf);
        }
    }

    pub fn notes() -> Vec<String> {
        Self::migrate();
        let raw = fs::read_to_string(Self::context_file()).unwrap_or_default();
        raw.lines()
            .map(|l| l.trim_start_matches(['-', ' ', '\t']).trim())
            .filter(|l| !l.is_empty() && !l.starts_with('#'))
            .map(String::from)
            .collect()
    }

    pub fn add_note(s: &str) {
        Self::migrate();
        let _ = fs::create_dir_all(Directive::dir());
        let clean = s.replace('\n', " ");
        let line = format!("- {}\n", clean.trim());
        let cf = Self::context_file();
        if exists(&cf) {
            if let Ok(mut f) = OpenOptions::new().append(true).open(&cf) {
                let _ = f.write_all(line.as_bytes());
            }
        } else {
            let _ = fs::write(&cf, format!("# What balle should know\n\n{}", line));
        }
    }

    /// Extract explicit paths in a note expressing keep/never/protect intent.
    pub fn keep_paths(note: &str) -> Vec<String> {
        let l = note.to_lowercase();
        let words: BTreeSet<String> = l
            .split(|c: char| !c.is_alphabetic() && c != '\'')
            .filter(|w| !w.is_empty())
            .map(String::from)
            .collect();
        let keep_words = [
            "never", "don't", "dont", "keep", "leave", "protect", "important", "need", "needed",
            "careful",
        ];
        let has_intent = keep_words.iter().any(|k| words.contains(*k))
            || l.contains("do not")
            || l.contains("not touch");
        if !has_intent {
            return Vec::new();
        }
        let trim_chars = ['"', '\'', '`', ',', '.', ';', ':', '(', ')', '[', ']'];
        let mut out = Vec::new();
        for token in note.split_whitespace() {
            let t = token.trim_matches(&trim_chars[..]);
            if t.starts_with("~/") || (t.starts_with('/') && t.len() > 1) {
                let norm = tilde(&standardize_path(&expand(t)));
                if exists(&expand(&norm)) && !out.contains(&norm) {
                    out.push(norm);
                }
            }
        }
        out
    }

    pub fn context(workspaces: &[String], directive: &Directive, limit: usize) -> String {
        Self::migrate();
        let mut parts = Vec::new();
        if let Ok(t) = fs::read_to_string(Self::context_file()) {
            if !t.trim().is_empty() {
                parts.push(t);
            }
        }
        for f in &directive.context_files {
            if let Ok(t) = fs::read_to_string(expand(f)) {
                parts.push(format!("## from {}\n{}", f, t));
            }
        }
        for w in workspaces {
            let balle_md = format!("{}/BALLE.md", w.trim_end_matches('/'));
            if exists(&balle_md) {
                if let Ok(t) = fs::read_to_string(&balle_md) {
                    let tw = tilde(w);
                    parts.push(format!("## {}/BALLE.md (applies inside {})\n{}", tw, tw, t));
                }
            }
        }
        let all = parts.join("\n\n");
        if all.chars().count() > limit {
            let truncated: String = all.chars().take(limit).collect();
            format!("{}\n…(truncated)", truncated)
        } else {
            all
        }
    }

    pub fn context_stamp(directive: &Directive) -> String {
        Self::migrate();
        let mut files = vec![Self::context_file()];
        for f in &directive.context_files {
            files.push(expand(f));
        }
        files
            .into_iter()
            .map(|p| match fs::symlink_metadata(&p) {
                Ok(m) => format!("{}:{}", m.len(), m.mtime()),
                Err(_) => "-".to_string(),
            })
            .collect::<Vec<_>>()
            .join("|")
    }

    pub fn declined(days: f64) -> HashMap<String, f64> {
        Self::declined_sizes(days)
            .into_iter()
            .map(|(k, (at, _))| (k, at))
            .collect()
    }

    pub fn declined_sizes(days: f64) -> HashMap<String, (f64, i64)> {
        let since = now_secs() - days * 86400.0;
        let mut out: HashMap<String, (f64, i64)> = HashMap::new();
        let all = Ledger::all();
        for e in &all {
            if e.kind == EventKind::Declined && e.at > since {
                if let Some(ref p) = e.path {
                    let prev_at = out.get(p).map(|x| x.0).unwrap_or(0.0);
                    if e.at > prev_at {
                        out.insert(p.clone(), (e.at, e.bytes.unwrap_or(0)));
                    }
                }
            }
        }
        for e in &all {
            if e.kind == EventKind::Approved {
                if let Some(ref p) = e.path {
                    if let Some(&(decl_at, _)) = out.get(p) {
                        if e.at > decl_at {
                            out.remove(p);
                        }
                    }
                }
            }
        }
        out
    }

    pub fn summary() -> Vec<String> {
        let mut yes: HashMap<String, usize> = HashMap::new();
        let mut no: HashMap<String, usize> = HashMap::new();
        for e in Ledger::all() {
            let Some(r) = e.rule else { continue };
            match e.kind {
                EventKind::Approved => *yes.entry(r).or_insert(0) += 1,
                EventKind::Declined => *no.entry(r).or_insert(0) += 1,
                _ => {}
            }
        }
        let mut rules: Vec<String> = yes.keys().chain(no.keys()).cloned().collect();
        rules.sort();
        rules.dedup();
        let mut out = Vec::new();
        for r in rules {
            out.push(format!(
                "{}: approved {}×, declined {}×",
                r,
                yes.get(&r).copied().unwrap_or(0),
                no.get(&r).copied().unwrap_or(0)
            ));
        }
        let mut decl: Vec<(String, f64)> = Self::declined(60.0).into_iter().collect();
        decl.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
        for (p, at) in decl.into_iter().take(25) {
            out.push(format!("declined {} on {}", p, format_iso8601(at)));
        }
        out
    }
}

pub struct PatrolState;

impl PatrolState {
    fn file() -> String {
        format!("{}/patrol.json", Directive::dir())
    }

    pub fn mark(by: &str) {
        let _ = fs::create_dir_all(Directive::dir());
        let j = Json::obj()
            .with("at", format_iso8601(now_secs()))
            .with("by", by);
        let _ = fs::write(Self::file(), j.to_string_compact());
    }

    pub fn last() -> Option<(f64, String)> {
        let raw = fs::read_to_string(Self::file()).ok()?;
        let j = Json::parse(&raw).ok()?;
        let at = parse_iso8601(j.get("at")?.as_str()?)?;
        let by = j.get("by")?.as_str()?.to_string();
        Some((at, by))
    }
}
