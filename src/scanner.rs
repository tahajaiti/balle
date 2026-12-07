use std::collections::{BTreeSet, HashMap, HashSet};
use std::fs;
use std::path::Path;
use std::time::Instant;

use crate::analyst::Analyst;
use crate::directive::Directive;
use crate::fs::{mtime, tilde};
use crate::guards::{age_str, Context};
use crate::json::{now_secs, Json};
use crate::ledger::{Forecast, Ledger};
use crate::model::{Action, Advisory, Agent, Candidate, Proof, ScanResult};
use crate::rules::{all_rules, MB};
use crate::verdicts::Verdicts;

pub fn fmt_bytes(b: i64) -> String {
    let d = b as f64;
    if d >= 1e12 {
        format!("{:.1} TB", d / 1e12)
    } else if d >= 1e9 {
        format!("{:.1} GB", d / 1e9)
    } else if d >= 1e6 {
        format!("{:.0} MB", d / 1e6)
    } else if d >= 1e3 {
        format!("{:.0} KB", d / 1e3)
    } else {
        format!("{} B", b)
    }
}

pub struct Scanner;

impl Scanner {
    #[allow(clippy::too_many_arguments)]
    pub fn scan(
        deep: bool,
        only: Option<&str>,
        directive: &Directive,
        review: bool,
        activity: &mut dyn FnMut(&str),
        progress: Box<dyn Fn(&str) + Send + Sync>,
        found: &mut dyn FnMut(&ScanResult),
    ) -> ScanResult {
        let t0 = Instant::now();
        let (mut r, ctx) = Self::rules(deep, only, directive, progress);
        found(&r);
        let fp = ctx.footprint();
        if review && std::env::var("BALLE_ENGINE").is_err() {
            if let Some((agent, _)) = Analyst::pick(directive, &fp.installed) {
                ctx.progress(&format!("{} is investigating", agent.label()));
                if let Some(rev) = Analyst::investigate(&r, &fp, directive, 900.0, activity) {
                    if rev.error.is_none() {
                        Analyst::merge(rev, &mut r, &ctx);
                    } else {
                        r.review = Some(rev);
                    }
                }
            }
        }
        r.seconds = t0.elapsed().as_secs_f64();
        r
    }

    pub fn rules(
        deep: bool,
        only: Option<&str>,
        directive: &Directive,
        progress: Box<dyn Fn(&str) + Send + Sync>,
    ) -> (ScanResult, Context) {
        let t0 = Instant::now();
        let disk = Ledger::sample();
        let ctx = Context::new(directive.clone(), deep, None, progress);
        let mut all: Vec<Candidate> = Vec::new();
        let mut adv: Vec<Advisory> = Vec::new();

        for rule in all_rules() {
            if let Some(filter) = only {
                if !rule.id().starts_with(filter) && !filter.starts_with(rule.id()) {
                    continue;
                }
            }
            if rule.deep() && !deep && only.is_none() {
                continue;
            }
            ctx.progress(rule.summary());
            let rt = Instant::now();
            all.extend(rule.scan(&ctx));
            adv.extend(rule.advise(&ctx));
            if std::env::var("BALLE_DEBUG").is_ok() {
                eprintln!("  {} {:.2}s", rule.id(), rt.elapsed().as_secs_f64());
            }
        }

        // Protected paths never show up unless already held back by a failing proof
        all.retain(|c| {
            c.action
                .touched()
                .iter()
                .all(|p| directive.is_protected(p).is_none())
                || !c.cleared()
        });

        // Deduplicate nested paths covered by a broader removal
        all.sort_by(|a, b| b.bytes.cmp(&a.bytes));
        let mut kept: Vec<Candidate> = Vec::new();
        fn removes(a: &Action) -> Vec<String> {
            match a {
                Action::Remove { paths } => paths.clone(),
                Action::Empty { dir } => vec![dir.clone()],
                Action::Many(xs) => xs.iter().flat_map(removes).collect(),
                _ => Vec::new(),
            }
        }
        for c in all {
            let touched = c.action.touched();
            let covered = kept.iter().any(|k| {
                let rem = removes(&k.action);
                rem.iter().any(|t| {
                    touched
                        .iter()
                        .all(|p| p == t || p.starts_with(&format!("{}/", t)))
                })
            });
            if !covered {
                kept.push(c);
            }
        }

        let (cleared, mut held): (Vec<Candidate>, Vec<Candidate>) =
            kept.into_iter().partition(|c| c.cleared());
        let mut ready = Self::group(cleared);
        Verdicts::apply(&mut ready, &mut held, directive, ctx.now);

        let mut saved = ready.clone();
        saved.extend(held.clone());
        LastScan::save(&saved);

        ready.sort_by(|a, b| (a.tier, -a.bytes).cmp(&(b.tier, -b.bytes)));
        adv.sort_by(|a, b| b.bytes.cmp(&a.bytes));

        let workspaces = ctx.footprint().workspaces.len();
        let res = ScanResult {
            at: now_secs(),
            disk,
            forecast: Forecast::compute(disk),
            candidates: ready,
            held_back: held,
            advisories: adv,
            seconds: t0.elapsed().as_secs_f64(),
            review: None,
            workspaces,
        };
        (res, ctx)
    }

    fn group(cs: Vec<Candidate>) -> Vec<Candidate> {
        let small = 500 * MB;
        let groupable = ["agent.scratch", "git.unreachable", "git.garbage"];
        let mut out = Vec::new();
        let mut buckets: HashMap<String, Vec<Candidate>> = HashMap::new();

        for c in cs {
            if c.bytes < small && groupable.contains(&c.rule.as_str()) {
                buckets.entry(c.rule.clone()).or_default().push(c);
            } else {
                out.push(c);
            }
        }

        for (rule, g) in buckets {
            if g.len() < 3 {
                out.extend(g);
                continue;
            }
            let label = match rule.as_str() {
                "agent.scratch" => "small agent scratch dirs",
                "git.unreachable" => "repos with unreachable git objects",
                "git.garbage" => "repos with dead git temp files",
                _ => "items",
            };
            let first = &g[0];
            let paths: Vec<&str> = g.iter().map(|c| c.path.as_str()).collect();
            let mut common = Path::new(paths[0])
                .parent()
                .map(|p| p.to_string_lossy().into_owned())
                .unwrap_or_else(|| "/".to_string());
            while !paths
                .iter()
                .all(|p| p.starts_with(&format!("{}/", common)))
                && common.len() > 1
            {
                common = Path::new(&common)
                    .parent()
                    .map(|p| p.to_string_lossy().into_owned())
                    .unwrap_or_else(|| "/".to_string());
            }
            if common.len() <= 1 || common == crate::fs::home() {
                let places: BTreeSet<String> = paths
                    .iter()
                    .map(|p| {
                        tilde(
                            &Path::new(p)
                                .parent()
                                .map(|x| x.to_string_lossy().into_owned())
                                .unwrap_or_default(),
                        )
                    })
                    .collect();
                common = if places.len() == 1 {
                    places.into_iter().next().unwrap()
                } else {
                    format!("{} places", places.len())
                };
            }
            let agents_set: HashSet<Agent> = g.iter().map(|c| c.agent).collect();
            let agent = if agents_set.len() == 1 {
                first.agent
            } else {
                Agent::Unknown
            };
            let names: Vec<String> = g
                .iter()
                .take(4)
                .map(|c| {
                    Path::new(&c.path)
                        .file_name()
                        .map(|s| s.to_string_lossy().into_owned())
                        .unwrap_or_else(|| c.path.clone())
                })
                .collect();
            let why = format!(
                "{} · {}{}",
                first.why,
                names.join(", "),
                if g.len() > 4 { ", …" } else { "" }
            );
            let newest = g.iter().filter_map(|c| c.newest).reduce(f64::max);
            let now = now_secs();
            let proofs: Vec<Proof> = first
                .proofs
                .iter()
                .map(|p| {
                    if p.check == "quiet" {
                        if let Some(q) = newest {
                            return Proof::new(
                                true,
                                "quiet",
                                format!("newest file in any of them is {} old", age_str(q, now)),
                            );
                        }
                    }
                    Proof::new(true, p.check.clone(), format!("all {} passed", g.len()))
                })
                .collect();
            let first_tier = first.tier;
            let count = g.len();
            let bytes = g.iter().map(|c| c.bytes).sum();
            let actions = g.into_iter().map(|c| c.action).collect();
            out.push(Candidate::new(
                rule,
                format!("{} {}", count, label),
                common,
                bytes,
                first_tier,
                agent,
                why,
                Action::Many(actions),
                proofs,
                newest,
                None,
            ));
        }
        out
    }
}

pub struct LastScan;

impl LastScan {
    pub fn file() -> String {
        format!("{}/last-scan.json", Directive::dir())
    }

    pub fn save(cs: &[Candidate]) {
        let dir = Directive::dir();
        let _ = fs::create_dir_all(&dir);
        let arr = Json::Array(cs.iter().map(Candidate::to_json).collect());
        let tmp = format!("{}/last-scan.json.tmp.{}", dir, std::process::id());
        if fs::write(&tmp, arr.to_string_pretty()).is_ok() {
            let _ = fs::rename(&tmp, Self::file());
        }
    }

    pub fn load() -> Vec<Candidate> {
        let Ok(raw) = fs::read_to_string(Self::file()) else {
            return Vec::new();
        };
        let Ok(Json::Array(arr)) = Json::parse(&raw) else {
            return Vec::new();
        };
        arr.iter().filter_map(Candidate::from_json).collect()
    }

    pub fn drop_ids(ids: &HashSet<String>) {
        let left: Vec<Candidate> = Self::load()
            .into_iter()
            .filter(|c| !ids.contains(&c.id))
            .collect();
        Self::save(&left);
    }

    pub fn age() -> Option<f64> {
        mtime(&Self::file()).map(|m| (now_secs() - m).max(0.0))
    }
}
