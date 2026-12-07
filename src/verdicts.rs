use std::collections::HashMap;
use std::fs;

use crate::analyst::Review;
use crate::directive::Directive;
use crate::json::{format_iso8601, now_secs, parse_iso8601, Json};
use crate::model::{Candidate, Proof};
use crate::prefs::Prefs;
use crate::sys::format_local_mmm_d;

#[derive(Clone, Debug)]
struct VerdictItem {
    keep: bool,
    why: String,
    by: String,
    bytes: i64,
    at: f64,
}

#[derive(Clone, Debug)]
struct VerdictFile {
    stamp: String,
    items: HashMap<String, VerdictItem>,
}

pub struct Verdicts;

impl Verdicts {
    fn file() -> String {
        format!("{}/verdicts.json", Directive::dir())
    }

    fn load() -> Option<VerdictFile> {
        let raw = fs::read_to_string(Self::file()).ok()?;
        let j = Json::parse(&raw).ok()?;
        let stamp = j.get("stamp")?.as_str()?.to_string();
        let mut items = HashMap::new();
        if let Some(obj) = j.get("items").and_then(|x| x.as_object()) {
            for (k, v) in obj {
                if let (Some(keep), Some(why), Some(by), Some(bytes), Some(at)) = (
                    v.get("keep").and_then(|x| x.as_bool()),
                    v.get("why").and_then(|x| x.as_str()),
                    v.get("by").and_then(|x| x.as_str()),
                    v.get("bytes").and_then(|x| x.as_i64()),
                    v.get("at").and_then(|x| x.as_str()).and_then(parse_iso8601),
                ) {
                    items.insert(
                        k.clone(),
                        VerdictItem {
                            keep,
                            why: why.to_string(),
                            by: by.to_string(),
                            bytes,
                            at,
                        },
                    );
                }
            }
        }
        Some(VerdictFile { stamp, items })
    }

    pub fn reviewed_stamp() -> Option<String> {
        Self::load().map(|f| f.stamp)
    }

    pub fn context_changed(directive: &Directive) -> bool {
        let now = Prefs::context_stamp(directive);
        match Self::reviewed_stamp() {
            Some(last) => last != now,
            None => !Prefs::notes().is_empty() || !directive.context_files.is_empty(),
        }
    }

    pub fn record(rev: &Review, leads: &HashMap<String, Candidate>, directive: &Directive) {
        let mut items_obj = Json::obj();
        let now = format_iso8601(now_secs());
        for rj in &rev.rejected {
            if let Some(c) = leads.get(&rj.lead) {
                items_obj.insert(
                    c.path.clone(),
                    Json::obj()
                        .with("keep", true)
                        .with("why", rj.rationale.clone())
                        .with("by", rev.analyst.clone())
                        .with("bytes", c.bytes)
                        .with("at", now.clone()),
                );
            }
        }
        for f in &rev.findings {
            if !f.lead.is_empty() {
                if let Some(c) = leads.get(&f.lead) {
                    items_obj.insert(
                        c.path.clone(),
                        Json::obj()
                            .with("keep", false)
                            .with("why", f.rationale.clone())
                            .with("by", rev.analyst.clone())
                            .with("bytes", c.bytes)
                            .with("at", now.clone()),
                    );
                }
            }
        }
        let doc = Json::obj()
            .with("stamp", Prefs::context_stamp(directive))
            .with("at", now)
            .with("items", items_obj);
        let _ = fs::create_dir_all(Directive::dir());
        let _ = fs::write(Self::file(), doc.to_string_pretty());
    }

    pub fn apply(
        ready: &mut Vec<Candidate>,
        held: &mut Vec<Candidate>,
        directive: &Directive,
        now: f64,
    ) {
        let skipped = Prefs::declined_sizes(30.0);
        let vf = Self::load();
        let fresh = vf
            .as_ref()
            .map(|f| f.stamp == Prefs::context_stamp(directive))
            .unwrap_or(false);

        let mut keep = Vec::with_capacity(ready.len());
        for mut c in ready.drain(..) {
            if let Some(&(at, decl_bytes)) = skipped.get(&c.path) {
                if c.bytes < decl_bytes.max(1) * 3 / 2 {
                    c.proofs.push(Proof::new(
                        false,
                        "you",
                        format!(
                            "you skipped this on {}; balle asks again if it grows by half",
                            format_local_mmm_d(at)
                        ),
                    ));
                    held.push(c);
                    continue;
                }
            }
            if fresh {
                if let Some(v) = vf.as_ref().and_then(|f| f.items.get(&c.path)) {
                    if now - v.at < 7.0 * 86400.0 && c.bytes < v.bytes.max(1) * 5 / 4 {
                        if v.keep {
                            c.proofs.push(Proof::new(false, v.by.clone(), v.why.clone()));
                            held.push(c);
                            continue;
                        }
                        if !c.proofs.iter().any(|p| p.check == v.by) {
                            c.proofs.push(Proof::new(true, v.by.clone(), v.why.clone()));
                        }
                    }
                }
            }
            keep.push(c);
        }
        *ready = keep;
    }
}
