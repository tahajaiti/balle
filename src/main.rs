mod cli;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::path::Path;
use std::process::Command;

use balle_core::agents::Footprints;
use balle_core::compactor::{Compactor, Holding, Outcome};
use balle_core::directive::{Directive, SessionStore, VersionStore};
use balle_core::fs::{
    exists, expand, home, measure, run_status, standardize_path, supports_cow_clone, tilde, which,
    DiskStatus, OpenFiles,
};
use balle_core::guards::{age_str, hours_str, Context, Guard};
use balle_core::json::{now_secs, Json};
use balle_core::ledger::{Event, EventKind, Forecast, Ledger};
use balle_core::mascot::{Face, Mascot, Pose};
use balle_core::model::{Candidate, ScanResult, Tier};
use balle_core::nudge::Nudge;
use balle_core::prefs::{PatrolState, Prefs};
use balle_core::rules::all_rules;
use balle_core::scanner::{fmt_bytes, LastScan, Scanner};
use balle_core::sys::is_tty_stdin;
use balle_core::top::Top;

use crate::cli::art::{Art, Mood};
use crate::cli::live::cmd_live;
use crate::cli::review::{review, show_leaks};
use crate::cli::room::cozy::cmd_cozy;
use crate::cli::scan_view::ScanView;
use crate::cli::setup::{cmd_install, cmd_setup, notify, require_setup};
use crate::cli::term::{choose, install_sigint_handler, pad, para, short, vis, Spinner, T};
use crate::cli::theme::{cmd_theme, ALL_THEMES};

pub const VERSION: &str = "0.2.0";

#[derive(Clone, Debug)]
pub struct Args {
    pub cmd: String,
    pub pos: Vec<String>,
    pub flags: HashSet<String>,
    pub opts: HashMap<String, String>,
}

impl Args {
    pub fn parse(argv: &[String]) -> Self {
        let mut rest = argv.to_vec();
        let mut cmd = rest
            .first()
            .map(|s| {
                if s.starts_with('-') {
                    "status".to_string()
                } else {
                    s.clone()
                }
            })
            .unwrap_or_else(|| "status".to_string());
        if let Some(first) = rest.first() {
            if !first.starts_with('-') {
                rest.remove(0);
            }
        }
        let valued = [
            "--hours",
            "--rule",
            "--keep",
            "--older",
            "--limit",
            "--model",
            "--analyst",
            "--protect",
            "--file",
            "--unlink",
            "--snapshot",
            "--cols",
            "--rows",
            "--at",
            "--act",
            "--gb",
            "--theme",
            "--day",
            "--every",
        ];
        let mut pos = Vec::new();
        let mut flags = HashSet::new();
        let mut opts = HashMap::new();
        let mut i = 0;
        while i < rest.len() {
            let a = &rest[i];
            if valued.contains(&a.as_str()) && i + 1 < rest.len() {
                opts.insert(a.clone(), rest[i + 1].clone());
                i += 2;
                continue;
            }
            if a.starts_with("--") {
                if let Some((k, v)) = a.split_once('=') {
                    opts.insert(k.to_string(), v.to_string());
                    i += 1;
                    continue;
                }
            }
            if a.starts_with('-') {
                flags.insert(a.clone());
            } else {
                pos.push(a.clone());
            }
            i += 1;
        }
        if flags.contains("-h") || flags.contains("--help") {
            pos.insert(0, cmd);
            cmd = "help".to_string();
        } else if flags.contains("--version") || flags.contains("-V") || flags.contains("-v") {
            cmd = "version".to_string();
        }
        Self {
            cmd,
            pos,
            flags,
            opts,
        }
    }

    pub fn json(&self) -> bool {
        self.flags.contains("--json")
    }

    pub fn has(&self, names: &[&str]) -> bool {
        names.iter().any(|n| self.flags.contains(*n))
    }
}

pub fn emit(j: &Json) {
    println!("{}", j.to_string_pretty());
}

pub fn fail(s: &str) -> ! {
    eprintln!("balle: {}", s);
    std::process::exit(1);
}

pub fn parse_hours(s: &str) -> Option<f64> {
    let v = s.trim().to_lowercase();
    if let Some(n) = v.strip_suffix('d') {
        n.parse::<f64>().ok().map(|x| x * 24.0)
    } else if let Some(n) = v.strip_suffix('h') {
        n.parse::<f64>().ok()
    } else if let Some(n) = v.strip_suffix('m') {
        n.parse::<f64>().ok().map(|x| x / 60.0)
    } else {
        v.parse::<f64>().ok()
    }
}

pub fn parse_gb(s: &str) -> Option<f64> {
    let v = s
        .trim()
        .to_lowercase()
        .replace("gb", "")
        .replace('g', "");
    v.trim().parse::<f64>().ok()
}

fn ttf(f: Option<Forecast>) -> String {
    let Some(f) = f else {
        return T::dim("burn rate: learning (needs ~1h of samples)");
    };
    let Some(h) = f.hours_to_full.filter(|_| f.bytes_per_hour > 50e6) else {
        return format!(
            "{}{}",
            T::green("not filling up"),
            T::dim(&format!(" over the last {}h", f.window as i64))
        );
    };
    let when = if h < 48.0 {
        format!("~{}h", h as i64)
    } else {
        format!("~{}d", (h / 24.0) as i64)
    };
    let s = format!(
        "agents writing {}/day · full in {}",
        fmt_bytes(f.per_day() as i64),
        when
    );
    if h < 12.0 {
        T::red(&s)
    } else if h < 48.0 {
        T::yellow(&s)
    } else {
        T::dim(&s)
    }
}

fn patrol_line() -> String {
    let Some((at, by)) = PatrolState::last() else {
        return format!(
            "{}balle install{}",
            T::dim("patrol off · only runs when you ask · "),
            T::dim(" to turn it on")
        );
    };
    let ago = ((now_secs() - at) / 60.0).max(0.0) as i64;
    if ago > 30 {
        format!(
            "{}{}",
            T::yellow("patrol stopped"),
            T::dim(&format!(" · last ran {}h ago ({})", ago / 60, by))
        )
    } else {
        format!(
            "{}{}",
            T::green("● "),
            T::dim(&format!(
                "patrolling every 10 min ({}) · last check {}m ago",
                by, ago
            ))
        )
    }
}

fn header(d: DiskStatus, directive: &Directive, extra: &[String]) {
    let mood = Mood::of(d, directive.floor_gb);
    let face = Mascot::face(d.free, d.total, directive.floor_gb);
    let mut text = vec![
        format!("{}{}{}", T::bold("balle"), T::dim(" · "), mood.line()),
        format!(
            "{}  {}{}",
            Art::gauge(d, 30),
            T::bold(&fmt_bytes(d.free)),
            T::dim(&format!(" free of {}", fmt_bytes(d.total)))
        ),
        ttf(Forecast::compute(d)),
    ];
    text.extend_from_slice(extra);
    text.push(patrol_line());
    println!();
    println!("{}", Art::beside(&Art::big(face, Pose::Normal), &text, 14, 0));
    println!();
}

// MARK: - status

fn cmd_status(a: &Args) {
    let d = Ledger::sample();
    let dir = Directive::load();
    if a.json() {
        let held_b: i64 = Holding::list().iter().map(|(_, h)| h.bytes).sum();
        let mut j = Json::obj()
            .with("disk", d.to_json())
            .with("held", held_b);
        if let Some(f) = Forecast::compute(d) {
            j.insert("forecast", f.to_json());
        }
        emit(&j);
        return;
    }
    let mut extra = Vec::new();
    let last: Vec<Candidate> = LastScan::load().into_iter().filter(|c| c.cleared()).collect();
    if let (Some(age), false) = (LastScan::age(), last.is_empty()) {
        let b: i64 = last.iter().map(|c| c.bytes).sum();
        extra.push(format!(
            "{}{}{}balle review",
            T::dim(&format!("last scan {}m ago: ", (age / 60.0) as i64)),
            T::bold(&fmt_bytes(b)),
            T::dim(" ready → ")
        ));
    } else {
        extra.push(format!("{}balle scan{}", T::dim("run "), T::dim(" to find exhaust")));
    }
    let held = Holding::list();
    if !held.is_empty() {
        let hb: i64 = held.iter().map(|(_, h)| h.bytes).sum();
        extra.push(T::dim(&format!(
            "holding bay: {} item{}, {}",
            held.len(),
            if held.len() == 1 { "" } else { "s" },
            fmt_bytes(hb)
        )));
    }
    header(d, &dir, &extra);
}

// MARK: - scan

pub fn run_scan(a: &Args, quiet: bool) -> ScanResult {
    let d = Directive::load();
    let do_review = !a.has(&["--fast", "--no-agent"]) && d.analyst != "off";
    let who = if !do_review {
        None
    } else {
        Some(match d.analyst.as_str() {
            "codex" => "Your Codex".to_string(),
            "claude" => "Your Claude".to_string(),
            "gemini" => "Your Gemini".to_string(),
            "opencode" => "Your OpenCode".to_string(),
            _ => "Your agent".to_string(),
        })
    };
    let v = ScanView::new(who);
    if !a.json() && !quiet {
        v.start();
    }
    let v_prog = v.clone();
    let mut v_act = v.clone();
    let mut v_done = v.clone();
    let r = Scanner::scan(
        a.has(&["--deep"]),
        a.opts.get("--rule").map(|s| s.as_str()),
        &d,
        do_review,
        &mut move |s| v_act.activity(s),
        Box::new(move |s| v_prog.progress(s)),
        &mut move |res| v_done.rules_done(res),
    );
    v.stop();
    r
}

fn proof_lines(c: &Candidate, full: bool) -> Vec<String> {
    if full {
        return c
            .proofs
            .iter()
            .map(|p| {
                format!(
                    "{}{}{}",
                    if p.ok { T::green("✓ ") } else { T::red("✗ ") },
                    T::dim(&pad(&p.check, 12, false)),
                    p.detail
                )
            })
            .collect();
    }
    let analysts = ["claude", "codex", "gemini", "opencode"];
    let failing: Vec<&balle_core::model::Proof> = c.proofs.iter().filter(|p| !p.ok).collect();
    if !failing.is_empty() {
        return failing
            .into_iter()
            .map(|p| {
                format!(
                    "{}{}{}",
                    T::red("✗ "),
                    T::dim(&format!("{}  ", p.check)),
                    short(&p.detail, T::width().saturating_sub(34))
                )
            })
            .collect();
    }
    let mech: Vec<&balle_core::model::Proof> = c
        .proofs
        .iter()
        .filter(|p| !analysts.contains(&p.check.as_str()))
        .collect();
    let badges = mech
        .iter()
        .map(|p| format!("{}{}", T::green("✓"), T::dim(&p.check)))
        .collect::<Vec<_>>()
        .join(&T::dim("  "));
    let q = mech
        .iter()
        .find(|p| p.check == "quiet")
        .map(|p| format!("{}{}", T::dim(" · "), T::dim(&short(&p.detail, 44))))
        .unwrap_or_default();
    let mut lines = vec![format!("{}{}", badges, q)];
    if let Some(ag) = mech.iter().find(|p| p.check == "agent") {
        lines.insert(
            0,
            format!(
                "{}{}",
                T::blue("◆ "),
                T::dim(&short(&ag.detail, T::width().saturating_sub(24)))
            ),
        );
    }
    for p in &c.proofs {
        if analysts.contains(&p.check.as_str()) {
            lines.push(format!(
                "{}{}{}{}",
                T::rust("❝ "),
                T::sand(&p.check),
                T::dim(": "),
                short(&p.detail, T::width().saturating_sub(32))
            ));
        }
    }
    lines
}

fn print_candidate(c: &Candidate, full: bool) {
    let size = pad(&T::bold(&fmt_bytes(c.bytes)), 8, true);
    println!(
        "  {}  {}  {} {} {}",
        T::dim(&c.id),
        size,
        Art::tier(c.tier),
        T::blue(&pad(c.agent.label(), 8, false)),
        short(&c.title, T::width().saturating_sub(41))
    );
    let indent = " ".repeat(20);
    println!(
        "{}{}",
        indent,
        T::sand(&short(&tilde(&c.path), T::width().saturating_sub(22)))
    );
    println!(
        "{}{}",
        indent,
        T::dim(&short(&c.why, T::width().saturating_sub(22)))
    );
    for l in proof_lines(c, full) {
        println!("{}{}", indent, l);
    }
}

fn section(title: &str, sub: &str, bytes: Option<i64>) {
    let right = bytes.map(|b| T::bold(&fmt_bytes(b))).unwrap_or_default();
    let left = format!("  {}{}{}", T::rust("▣ "), T::bold(title), T::dim(&format!("  {}", sub)));
    let pad_w = T::width().saturating_sub(vis(&right) + 2);
    println!("{}{}", pad(&left, pad_w, false), right);
    println!("  {}", T::dim(&"─".repeat(T::width().saturating_sub(4))));
}

pub fn cmd_scan(a: &Args) {
    let r = run_scan(a, false);
    if a.json() {
        emit(&r.to_json());
        return;
    }
    if T::tty()
        && is_tty_stdin()
        && !a.has(&["--full", "--all", "-a", "--proof", "-p"])
    {
        scan_flow(&r);
        return;
    }
    print_full(&r, a);
}

fn scan_flow(r: &ScanResult) {
    let safe: Vec<&Candidate> = r
        .candidates
        .iter()
        .filter(|c| c.tier != Tier::Judgment)
        .collect();
    let yours: Vec<&Candidate> = r
        .candidates
        .iter()
        .filter(|c| c.tier == Tier::Judgment)
        .collect();
    let safe_b: i64 = safe.iter().map(|c| c.bytes).sum();
    let yours_b: i64 = yours.iter().map(|c| c.bytes).sum();
    let held_b: i64 = r.held_back.iter().map(|c| c.bytes).sum();

    println!();
    if let Some(ref rev) = r.review {
        if rev.error.is_none() && !rev.summary.is_empty() {
            let first = rev
                .summary
                .split_once('.')
                .map(|(a, _)| format!("{}.", a))
                .unwrap_or_else(|| rev.summary.clone());
            para(&format!("  {}", T::rust("❝ ")), &first, |s| s.to_string());
            println!();
        } else if let Some(ref e) = rev.error {
            para(
                &format!("  {}", T::yellow("! ")),
                &format!("engine failed ({}), used built-in rules", e),
                T::dim,
            );
        }
    }

    let print_row = |mark: String, amt: &str, what: &str| {
        println!("  {} {}  {}", mark, pad(&T::bold(amt), 10, true), T::dim(what));
    };
    if safe.is_empty() {
        print_row(T::dim("·"), "0 B", "nothing safe to delete right now");
    } else {
        print_row(
            T::green("✓"),
            &fmt_bytes(safe_b),
            &format!(
                "safe to delete · {} item{}",
                safe.len(),
                if safe.len() == 1 { "" } else { "s" }
            ),
        );
    }
    if !yours.is_empty() {
        print_row(
            T::yellow("?"),
            &fmt_bytes(yours_b),
            "needs your ok · might be work",
        );
    }
    if !r.held_back.is_empty() {
        print_row(
            T::dim("·"),
            &fmt_bytes(held_b),
            "not yet · in use or too new",
        );
    }
    if !r.advisories.is_empty() {
        println!(
            "  {}{}  {}",
            T::yellow("⚠"),
            pad(&T::bold(&r.advisories.len().to_string()), 11, true),
            T::dim(&format!(
                "reason{} it keeps filling up",
                if r.advisories.len() == 1 { "" } else { "s" }
            ))
        );
    }

    loop {
        let mut opts_owned: Vec<(String, String)> = Vec::new();
        if !r.candidates.is_empty() {
            opts_owned.push(("Review".to_string(), "one at a time, c / n".to_string()));
        }
        if !safe.is_empty() {
            opts_owned.push((
                "Clean all safe".to_string(),
                format!("{}, rechecked first", fmt_bytes(safe_b)),
            ));
        }
        if !r.advisories.is_empty() {
            opts_owned.push(("Why it fills up".to_string(), String::new()));
        }
        opts_owned.push(("Watch".to_string(), "live".to_string()));
        opts_owned.push(("Done".to_string(), String::new()));

        let opts_ref: Vec<(&str, &str)> = opts_owned
            .iter()
            .map(|(a, b)| (a.as_str(), b.as_str()))
            .collect();
        let pick = opts_owned[choose("What now?", &opts_ref, 0)].0.clone();
        match pick.as_str() {
            "Review" => {
                review(r.candidates.clone());
                println!();
                break;
            }
            "Clean all safe" => {
                cmd_compact(&Args::parse(&[
                    "compact".to_string(),
                    "--ready".to_string(),
                    "--yes".to_string(),
                ]));
                break;
            }
            "Why it fills up" => {
                show_leaks(&r.advisories);
                continue;
            }
            "Watch" => {
                cmd_live(&Args::parse(&["live".to_string()]), false);
                return;
            }
            _ => return,
        }
    }

    if choose("Keep watching?", &[("Yes", "live, q to stop"), ("No", "")], 0) == 0 {
        cmd_live(&Args::parse(&["live".to_string()]), false);
    }
}

fn analyst_label(d: &Directive, r: &ScanResult) -> String {
    if let Some(ref rev) = r.review {
        let model = rev
            .model
            .as_ref()
            .map(|m| format!(" ({})", m))
            .unwrap_or_default();
        format!("{}{}", rev.analyst, model)
    } else if d.analyst == "off" {
        "built-in rules".to_string()
    } else {
        "rules only (--fast)".to_string()
    }
}

fn print_full(r: &ScanResult, a: &Args) {
    let dir = Directive::load();
    let mut extra = vec![format!(
        "{}{}",
        T::dim(&format!("{} agent workspaces · engine ", r.workspaces)),
        T::sand(&analyst_label(&dir, r))
    )];
    if let Some(ref rev) = r.review {
        if let Some(ref e) = rev.error {
            extra.push(format!("{}{}", T::yellow("engine: "), T::dim(e)));
        }
    }
    header(r.disk, &dir, &extra);

    if let Some(ref rev) = r.review {
        if rev.error.is_none() && !rev.summary.is_empty() {
            section(
                "INVESTIGATION",
                &format!(
                    "{} · {} steps · {}s",
                    rev.analyst, rev.steps, rev.seconds as i64
                ),
                None,
            );
            para(&format!("  {}", T::rust("❝ ")), &rev.summary, |s| s.to_string());
            println!();
        }
    }

    let full = a.has(&["--proof", "-p"]);
    if r.candidates.is_empty() {
        let deep_hint = if a.has(&["--deep"]) {
            String::new()
        } else {
            format!(
                "try {}{}",
                T::bold("balle scan --deep"),
                T::dim(" for duplicates and stale work.")
            )
        };
        println!(
            "  {}{}",
            T::dim("no exhaust that passes every check. "),
            deep_hint
        );
    } else {
        let safe: Vec<&Candidate> = r
            .candidates
            .iter()
            .filter(|c| c.tier != Tier::Judgment)
            .collect();
        let yours: Vec<&Candidate> = r
            .candidates
            .iter()
            .filter(|c| c.tier == Tier::Judgment)
            .collect();
        if !safe.is_empty() {
            section(
                "READY",
                "every check passed, nothing anyone needs",
                Some(safe.iter().map(|c| c.bytes).sum()),
            );
            for c in safe {
                print_candidate(c, full);
                println!();
            }
        }
        if !yours.is_empty() {
            section(
                "YOUR CALL",
                "checks passed, but it might be work",
                Some(yours.iter().map(|c| c.bytes).sum()),
            );
            for c in yours {
                print_candidate(c, full);
                println!();
            }
        }
    }

    if !r.held_back.is_empty() && (a.has(&["--all", "-a"]) || r.held_back.len() <= 6) {
        section("HELD BACK", "failed a check, balle won't touch these", None);
        let lim = if a.has(&["--all", "-a"]) { 999 } else { 6 };
        for c in r.held_back.iter().take(lim) {
            print_candidate(c, full);
            println!();
        }
    } else if !r.held_back.is_empty() {
        let hb: i64 = r.held_back.iter().map(|c| c.bytes).sum();
        println!(
            "{}",
            T::dim(&format!(
                "  {} more held back ({}) · balle scan --all\n",
                r.held_back.len(),
                fmt_bytes(hb)
            ))
        );
    }

    if !r.advisories.is_empty() {
        section("LEAKS", "fix these at the source", None);
        for adv in &r.advisories {
            para(&format!("  {}", T::yellow("⚠ ")), &adv.title, T::bold);
            if !adv.detail.is_empty() {
                para("    ", &adv.detail, T::dim);
            }
            para(&format!("    {}", T::plant("→ ")), &adv.fix, |s| s.to_string());
            println!();
        }
    }

    let ready_b: i64 = r
        .candidates
        .iter()
        .filter(|c| c.tier != Tier::Judgment)
        .map(|c| c.bytes)
        .sum();
    let mut tail = vec![format!("scanned in {:.1}s", r.seconds)];
    if ready_b > 0 {
        tail.push(format!("balle clean frees up to {}", fmt_bytes(ready_b)));
    }
    tail.push("balle review to go one by one".to_string());
    if !a.has(&["--deep"]) {
        tail.push("--deep adds twins + stale work".to_string());
    }
    para("  ", &tail.join(" · "), T::dim);
    println!();
}

// MARK: - compact / clean

fn cmd_compact(a: &Args) {
    let dir = Directive::load();
    let pool: Vec<Candidate> = match LastScan::age() {
        Some(age) if age < 3600.0 && !a.has(&["--rescan"]) => LastScan::load(),
        _ => {
            if !a.json() {
                println!("{}", T::dim("  scanning first (last scan is stale)…"));
            }
            let r = run_scan(a, a.json());
            let mut all = r.candidates;
            all.extend(r.held_back);
            all
        }
    };

    let force = a.has(&["--force"]);
    let yes = a.has(&["--yes", "-y"]);
    let hold = a.has(&["--hold"]);
    let mut picked: Vec<Candidate> = Vec::new();

    if !a.pos.is_empty() {
        for id in &a.pos {
            let Some(c) = pool.iter().find(|c| &c.id == id) else {
                fail(&format!(
                    "no candidate {} in the last scan (run balle scan)",
                    id
                ));
            };
            let only_writable_failed = c
                .proofs
                .iter()
                .filter(|p| !p.ok)
                .all(|p| p.check == "writable");
            if !c.cleared() && !(force && only_writable_failed) {
                let reasons = c
                    .proofs
                    .iter()
                    .filter(|p| !p.ok)
                    .map(|p| p.detail.clone())
                    .collect::<Vec<_>>()
                    .join("; ");
                fail(&format!("{} failed a check: {}", id, reasons));
            }
            picked.push(c.clone());
        }
    } else if a.has(&["--ready", "--safe"]) {
        picked = pool
            .into_iter()
            .filter(|c| c.cleared() && c.tier != Tier::Judgment && !c.needs_force)
            .collect();
        if let Some(rf) = a.opts.get("--rule") {
            picked.retain(|c| c.rule.starts_with(rf));
        }
    } else if T::tty() && !a.json() {
        review(pool);
        return;
    } else {
        fail("say which: balle clean <id>…, or balle clean --ready");
    }

    if picked.is_empty() {
        if a.json() {
            emit(&Json::Array(Vec::new()));
        } else {
            println!("{}", T::dim("  nothing to do."));
        }
        return;
    }

    let total: i64 = picked.iter().map(|c| c.bytes).sum();
    if !yes && a.pos.is_empty() && a.has(&["--ready", "--safe"]) && T::tty() {
        println!();
        for c in &picked {
            print_candidate(c, false);
        }
        println!();
        let ans = T::ask(&format!(
            "  clean these {} (up to {})? {}",
            picked.len(),
            fmt_bytes(total),
            T::dim("[y/N] ")
        ));
        if ans != "y" && ans != "yes" {
            println!("{}", T::dim("  ok, nothing touched."));
            return;
        }
    }

    if a.has(&["--dry-run", "-n"]) {
        if a.json() {
            emit(&Json::Array(picked.iter().map(Candidate::to_json).collect()));
            return;
        }
        println!("{}", T::dim("  dry run, would clean:"));
        for c in &picked {
            print_candidate(c, true);
        }
        return;
    }

    for c in &picked {
        Ledger::append(
            Event::new(EventKind::Approved)
                .with_rule(c.rule.clone())
                .with_path(c.path.clone())
                .with_bytes(c.bytes)
                .with_agent(c.agent),
        );
    }

    let before = DiskStatus::current().free;
    let open = OpenFiles::load();
    let mut outs: Vec<Outcome> = Vec::new();
    if !a.json() {
        println!();
    }
    for c in &picked {
        let o = if a.json() {
            Compactor::run(c, hold, force, &dir, Some(&open))
        } else {
            Art::chug(&c.title, || Compactor::run(c, hold, force, &dir, Some(&open)))
        };
        if !a.json() {
            let mark = if o.ok {
                if o.held {
                    T::sand("⇣")
                } else {
                    T::green("▣")
                }
            } else {
                T::red("✗")
            };
            let amt = if o.ok {
                if o.held {
                    format!("{}{}", T::dim("held "), fmt_bytes(c.bytes))
                } else {
                    T::bold(&fmt_bytes(o.freed))
                }
            } else {
                T::red("skipped")
            };
            println!(
                "  {} {}  {}",
                mark,
                pad(&amt, 14, true),
                short(&c.title, T::width().saturating_sub(24))
            );
            if !o.note.is_empty() {
                println!("                    {}", T::dim(&o.note));
            }
        }
        outs.push(o);
    }
    let after = DiskStatus::current();
    if a.json() {
        emit(&Json::Array(outs.iter().map(Outcome::to_json).collect()));
        return;
    }
    let sum_freed: i64 = outs.iter().filter(|o| o.ok && !o.held).map(|o| o.freed).sum();
    let freed = (after.free - before).max(sum_freed).max(0);
    println!();
    println!(
        "  {}{}{}",
        T::rust("▣▣▣ "),
        T::bold(&format!("cleaned {}", fmt_bytes(freed))),
        T::dim(&format!(" · now {} free", fmt_bytes(after.free)))
    );
    if outs.iter().any(|o| o.held) {
        println!(
            "{}",
            T::dim(&format!(
                "      held items free up after {}h or when space gets tight · balle rescue",
                dir.hold_hours as i64
            ))
        );
    }
    println!();
}

// MARK: - top

fn cmd_top(a: &Args) {
    let hours = a
        .opts
        .get("--hours")
        .and_then(|s| parse_hours(s))
        .unwrap_or(24.0);
    let limit = a
        .opts
        .get("--limit")
        .and_then(|s| s.parse::<usize>().ok())
        .unwrap_or(14);
    let mut sp = Spinner::new();
    if !a.json() {
        sp.start(&format!("sniffing what changed in the last {}h", hours as i64));
    }
    sp.update("reading agent session records");
    let fp = Footprints::discover(60.0, 10.0, &Directive::load());
    let rows = Top::eaters(hours, limit, &Top::agent_roots(&fp), &mut |msg| {
        sp.update(msg);
    });
    sp.stop();

    if a.json() {
        emit(&Json::Array(rows.iter().map(|r| r.to_json()).collect()));
        return;
    }
    let total: i64 = rows.iter().map(|r| r.bytes).sum();
    println!();
    section(
        "WHAT AGENTS WROTE",
        &format!("last {}h, in agent workspaces, homes and scratch", hours as i64),
        Some(total),
    );
    if rows.is_empty() {
        println!("{}", T::dim("  nothing significant written recently."));
    }
    let max_b = rows.first().map(|r| r.bytes).unwrap_or(1);
    let h = home();
    for r in &rows {
        let p = if r.path.starts_with(&h) {
            tilde(&r.path)
        } else {
            r.path.clone()
        };
        println!(
            "  {}  {}  {}{}",
            pad(&T::bold(&fmt_bytes(r.bytes)), 8, true),
            pad(&Art::bar(r.bytes, max_b, 18), 18, false),
            short(&p, T::width().saturating_sub(34)),
            T::dim(&format!("  {}", r.files))
        );
    }
    println!();
    println!(
        "{}",
        T::dim("  counts whole files: a big database touched once shows at full size.")
    );
    println!();
}

// MARK: - why

fn cmd_why(a: &Args) {
    let Some(raw) = a.pos.first() else {
        fail("balle why <path>");
    };
    let expanded = standardize_path(&expand(raw));
    let path = if expanded.starts_with('/') {
        expanded
    } else {
        let cwd = std::env::current_dir()
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_default();
        standardize_path(&format!("{}/{}", cwd, expanded))
    };
    if !exists(&path) {
        fail(&format!("no such path: {}", raw));
    }
    let dir = Directive::load();
    let mut sp = Spinner::new();
    if !a.json() {
        sp.start(&format!("measuring {}", tilde(&path)));
    }
    let ctx = Context::new(dir, false, None, Box::new(|_| {}));
    let info = measure(&path);
    let mut proofs = Vec::new();
    if let Some(ag) = Guard::agent(&path, &ctx) {
        proofs.push(ag);
    } else {
        proofs.push(balle_core::model::Proof::new(
            false,
            "agent",
            "outside known agent workspaces, homes, and recent transcripts",
        ));
    }
    proofs.extend(Guard::standard(&path, &info, &ctx, true, None, true));
    if let Some(w) = Guard::writable(&info, false) {
        proofs.push(w);
    }
    let claim = LastScan::load().into_iter().find(|c| {
        c.action
            .touched()
            .iter()
            .any(|t| path == *t || path.starts_with(&format!("{}/", t)))
    });
    sp.stop();

    if a.json() {
        let mut j = Json::obj()
            .with("path", path)
            .with("bytes", info.bytes)
            .with("files", info.files)
            .with("newest", balle_core::json::format_iso8601(info.newest))
            .with("newestPath", info.newest_path)
            .with(
                "proofs",
                proofs.iter().map(|p| p.to_json()).collect::<Vec<_>>(),
            );
        if let Some(ref c) = claim {
            j.insert("claimedBy", c.to_json());
        }
        emit(&j);
        return;
    }

    let now = now_secs();
    println!();
    println!("  {}", T::bold(&tilde(&path)));
    println!(
        "  {}",
        T::dim(&format!(
            "{} in {} files · newest {} old",
            fmt_bytes(info.bytes),
            info.files,
            age_str(info.newest, now)
        ))
    );
    println!();
    for pr in &proofs {
        println!(
            "  {}{}{}",
            if pr.ok { T::green("✓ ") } else { T::red("✗ ") },
            T::dim(&pad(&pr.check, 12, false)),
            pr.detail
        );
    }
    println!();
    if let Some(c) = claim {
        println!(
            "  {}last scan: {} {}{}",
            T::rust("▣ "),
            T::bold(&c.id),
            c.title,
            T::dim(&format!(" ({}, {}: {})", c.rule, c.tier.as_str(), c.tier.blurb()))
        );
    } else if proofs.iter().all(|p| p.ok) {
        println!(
            "  {}",
            T::dim("passes every check, but no rule claims it. It's yours to decide.")
        );
    } else {
        println!("  {}", T::dim("balle would leave this alone."));
    }
    println!();
}

// MARK: - directive

fn cmd_directive(a: &Args) {
    let mut d = Directive::load();
    let sub = a.pos.first().map(|s| s.as_str()).unwrap_or("show");
    let arg = a.pos.get(1).map(|s| s.as_str());
    let save = |d: &Directive| {
        if let Err(e) = d.save() {
            fail(&format!("couldn't save directive: {}", e));
        }
    };

    match sub {
        "show" => {
            if a.json() {
                emit(&d.to_json());
                return;
            }
            println!();
            section("DIRECTIVE", &tilde(&Directive::file()), None);
            let eng_val = format!(
                "{}{}",
                if d.analyst == "off" {
                    "rules"
                } else {
                    &d.analyst
                },
                d.analyst_model
                    .as_ref()
                    .map(|m| format!(" · {}", m))
                    .unwrap_or_default()
            );
            let rows = [
                (
                    "engine",
                    eng_val,
                    "who runs the investigation: claude, codex, gemini, opencode, or rules",
                ),
                (
                    "quiet",
                    format!("{}h", d.quiet_hours as i64),
                    "never touch anything written this recently",
                ),
                (
                    "floor",
                    format!("{} GB", d.floor_gb as i64),
                    "below this, balle calls it a crisis",
                ),
                (
                    "stale",
                    format!("{}d ≥ {} GB", d.stale_days as i64, d.stale_min_gb),
                    "what counts as stale work",
                ),
                (
                    "twins",
                    format!("≥ {} MB", d.dupe_min_mb as i64),
                    "identical files this big get CoW clone-merged",
                ),
            ];
            for (k, v, why) in rows {
                println!(
                    "  {}{}{}",
                    pad(&T::sand(k), 8, false),
                    pad(&T::bold(&v), 18, false),
                    T::dim(why)
                );
            }
            println!();

            let fp = Footprints::discover(60.0, 0.0, &d);
            println!(
                "  {}{}",
                T::sand("agents"),
                T::dim("   learned from Claude, Codex, Gemini, Antigravity & OpenCode records (60d)")
            );
            let tops: Vec<&balle_core::agents::Workspace> = fp
                .workspaces
                .iter()
                .filter(|w| {
                    !fp.workspaces.iter().any(|o| {
                        o.path != w.path
                            && !o.broad
                            && w.path.starts_with(&format!("{}/", o.path))
                    })
                })
                .collect();
            let now = now_secs();
            for w in tops.iter().take(14) {
                let nested: Vec<&balle_core::agents::Workspace> = fp
                    .workspaces
                    .iter()
                    .filter(|o| o.path.starts_with(&format!("{}/", w.path)))
                    .collect();
                let sessions = w.sessions + nested.iter().map(|o| o.sessions).sum::<usize>();
                let mut who_set = w.agents.clone();
                for n in &nested {
                    who_set.extend(n.agents.iter().copied());
                }
                let who = who_set
                    .iter()
                    .map(|ag| ag.label())
                    .collect::<Vec<_>>()
                    .join("+");
                let extra = if nested.is_empty() {
                    String::new()
                } else {
                    format!(" · +{} nested", nested.len())
                };
                let broad = if w.broad { " · broad" } else { "" };
                println!(
                    "           {}{}",
                    pad(&short(&tilde(&w.path), 44), 46, false),
                    T::dim(&format!(
                        "{} · {} sessions · {} ago{}{}",
                        who,
                        sessions,
                        age_str(w.last_seen, now),
                        extra,
                        broad
                    ))
                );
            }
            if tops.len() > 14 {
                println!("{}", T::dim(&format!("           … {} more", tops.len() - 14)));
            }
            if !d.roots.is_empty() {
                println!("  {}{}", T::sand("extra"), T::dim("    workspaces you added"));
                for r in &d.roots {
                    println!("           {}", r);
                }
            }
            println!(
                "  {}{}",
                T::sand("protect"),
                T::dim("  never touched (plus ~/.ssh, ~/.gnupg, keyrings, browser/mail stores)")
            );
            if d.protect.is_empty() {
                println!(
                    "{}",
                    T::dim("           (none yet) balle directive protect <path>")
                );
            }
            for p in &d.protect {
                println!("           {}", p);
            }
            if !d.version_stores.is_empty() || !d.session_stores.is_empty() {
                println!("  {}", T::sand("stores"));
                for vs in &d.version_stores {
                    println!(
                        "           versions  {} keep {}{}",
                        vs.path,
                        vs.keep,
                        if vs.allow_read_only {
                            " (unlock ok)"
                        } else {
                            ""
                        }
                    );
                }
                for ss in &d.session_stores {
                    println!(
                        "           sessions  {} older than {}h",
                        ss.path, ss.older_than_hours as i64
                    );
                }
            }
            println!();
            println!(
                "{}",
                T::dim("  balle directive rules · balle directive quiet 48h · balle directive protect ~/keep-out")
            );
            println!();
        }
        "analyst" | "engine" => {
            let Some(raw_v) = arg else {
                fail("engine claude|codex|gemini|opencode|auto|rules [--model NAME]");
            };
            if !["auto", "claude", "codex", "gemini", "opencode", "off", "rules"].contains(&raw_v) {
                fail("engine claude|codex|gemini|opencode|auto|rules [--model NAME]");
            }
            let v = if raw_v == "rules" { "off" } else { raw_v };
            d.analyst = v.to_string();
            if let Some(m) = a.opts.get("--model") {
                d.analyst_model = if m.is_empty() { None } else { Some(m.clone()) };
            }
            save(&d);
            let m_txt = d
                .analyst_model
                .as_ref()
                .map(|m| T::dim(&format!(" · model {}", m)))
                .unwrap_or_default();
            println!(
                "  engine {}{}",
                T::sand(if v == "off" { "built-in rules" } else { v }),
                m_txt
            );
        }
        "quiet" => {
            let Some(h) = arg.and_then(parse_hours) else {
                fail("quiet <hours>, e.g. 24h or 2d");
            };
            d.quiet_hours = h;
            save(&d);
            println!("  quiet window {}", T::bold(&format!("{}h", h as i64)));
        }
        "floor" => {
            let Some(g) = arg.and_then(parse_gb) else {
                fail("floor <GB>");
            };
            d.floor_gb = g;
            save(&d);
            println!("  floor {}", T::bold(&format!("{} GB", g as i64)));
        }
        "hold" => {
            let Some(h) = arg.and_then(parse_hours) else {
                fail("hold <hours>");
            };
            d.hold_hours = h;
            save(&d);
            println!(
                "  holding bay keeps things {}",
                T::bold(&format!("{}h", h as i64))
            );
        }
        "stale" => {
            let Some(h) = arg.and_then(parse_hours) else {
                fail("stale <days>d");
            };
            d.stale_days = h / 24.0;
            save(&d);
            println!("  stale after {}", T::bold(&format!("{}d", (h / 24.0) as i64)));
        }
        "protect" | "unprotect" => {
            let Some(p) = arg else {
                fail(&format!("{} <path>", sub));
            };
            let t = tilde(&standardize_path(&expand(p)));
            if sub == "protect" {
                if !d.protect.contains(&t) {
                    d.protect.push(t.clone());
                }
            } else {
                d.protect.retain(|x| x != &t);
            }
            save(&d);
            println!(
                "  {}{}",
                if sub == "protect" {
                    "protected "
                } else {
                    "unprotected "
                },
                T::bold(&t)
            );
        }
        "root" => {
            let (Some(op), Some(p)) = (arg, a.pos.get(2).map(|s| s.as_str())) else {
                fail("root add|rm <path>");
            };
            let t = tilde(&standardize_path(&expand(p)));
            if op == "add" {
                if !d.roots.contains(&t) {
                    d.roots.push(t);
                }
            } else {
                d.roots.retain(|x| x != &t);
            }
            save(&d);
            println!("  roots: {}", d.roots.join(", "));
        }
        "rule" => {
            let (Some(id), Some(v)) = (arg, a.pos.get(2).map(|s| s.as_str())) else {
                fail("rule <id> on|off");
            };
            if v != "on" && v != "off" {
                fail("rule <id> on|off");
            }
            d.rules.insert(id.to_string(), v == "on");
            save(&d);
            println!(
                "  rule {} {}",
                T::bold(id),
                if v == "on" {
                    T::green("on")
                } else {
                    T::red("off")
                }
            );
        }
        "store" => {
            let (Some(kind), Some(p)) = (arg, a.pos.get(2).map(|s| s.as_str())) else {
                fail("store versions|sessions <path> [--keep N | --older 24h]");
            };
            let t = tilde(&standardize_path(&expand(p)));
            if kind == "versions" {
                let keep = a
                    .opts
                    .get("--keep")
                    .and_then(|s| s.parse::<usize>().ok())
                    .unwrap_or(5);
                d.version_stores.retain(|x| x.path != t);
                d.version_stores.push(VersionStore {
                    path: t.clone(),
                    keep,
                    allow_read_only: a.has(&["--allow-readonly"]),
                });
            } else if kind == "sessions" {
                let older = a
                    .opts
                    .get("--older")
                    .and_then(|s| parse_hours(s))
                    .unwrap_or(24.0);
                d.session_stores.retain(|x| x.path != t);
                d.session_stores.push(SessionStore {
                    path: t.clone(),
                    older_than_hours: older,
                });
            } else {
                fail("store versions|sessions");
            }
            save(&d);
            println!("  watching {} in {}", kind, T::bold(&t));
        }
        "rules" => {
            let votes = Ledger::approvals();
            let rules = all_rules();
            if a.json() {
                let arr: Vec<Json> = rules
                    .iter()
                    .map(|r| {
                        let approved: usize = votes
                            .iter()
                            .filter(|(k, _)| k.starts_with(r.id()))
                            .map(|(_, v)| v.0)
                            .sum();
                        Json::obj()
                            .with("id", r.id())
                            .with("summary", r.summary())
                            .with("on", d.enabled(r.id(), r.default_on()))
                            .with("deep", r.deep())
                            .with("approved", approved)
                    })
                    .collect();
                emit(&Json::Array(arr));
                return;
            }
            println!();
            section("RULES", "what balle knows how to reclaim", None);
            for r in &rules {
                let on = d.enabled(r.id(), r.default_on());
                let (yes_n, no_n) = votes
                    .iter()
                    .filter(|(k, _)| k.starts_with(r.id()))
                    .fold((0usize, 0usize), |acc, (_, v)| (acc.0 + v.0, acc.1 + v.1));
                let mut tag = if on { T::green("on ") } else { T::red("off") };
                if r.deep() {
                    tag.push_str(&T::dim(" deep"));
                } else {
                    tag.push_str("     ");
                }
                let votes_s = if yes_n + no_n > 0 {
                    T::dim(&format!("  you: {}✓ {}✗", yes_n, no_n))
                } else {
                    String::new()
                };
                println!(
                    "  {}  {}{}{}",
                    tag,
                    pad(&T::bold(r.id()), 21, false),
                    T::dim(r.summary()),
                    votes_s
                );
            }
            println!();
        }
        _ => fail("directive show|engine|quiet|floor|hold|stale|protect|unprotect|root|rule|store|rules"),
    }
}

// MARK: - rescue

fn cmd_rescue(a: &Args) {
    let dir = Directive::load();
    if a.has(&["--purge"]) {
        let f = Holding::purge(&dir, true);
        println!(
            "  {}holding bay emptied, freed {}",
            T::rust("▣ "),
            T::bold(&fmt_bytes(f))
        );
        return;
    }
    if let Some(id) = a.pos.first() {
        match Holding::rescue(id) {
            Ok(h) => {
                println!("  {}put back {}", T::green("↺ "), T::bold(&h.title));
                for it in h.items.iter().take(5) {
                    println!("    {}", T::dim(&tilde(&it.original)));
                }
            }
            Err(e) => fail(&e.to_string()),
        }
        return;
    }
    let list = Holding::list();
    if a.json() {
        emit(&Json::Array(list.iter().map(|(_, h)| h.to_json()).collect()));
        return;
    }
    println!();
    section(
        "HOLDING BAY",
        "items held temporarily before final purge",
        Some(list.iter().map(|(_, h)| h.bytes).sum()),
    );
    if list.is_empty() {
        println!("{}", T::dim("  empty."));
    }
    let now = now_secs();
    for (_, h) in &list {
        let left = dir.hold_hours * 3600.0 - (now - h.at);
        let when = if left > 0.0 {
            hours_str(left)
        } else {
            "now".to_string()
        };
        println!(
            "  {}  {}  {}{}",
            T::dim(&h.id),
            pad(&T::bold(&fmt_bytes(h.bytes)), 8, true),
            short(&h.title, T::width().saturating_sub(40)),
            T::dim(&format!("  purges in {}", when))
        );
    }
    if !list.is_empty() {
        println!();
        println!(
            "{}",
            T::dim("  balle rescue <id> to put back · balle rescue --purge to free it all now")
        );
    }
    println!();
}

// MARK: - report

fn cmd_report(a: &Args) {
    let ev = Ledger::all();
    let done: Vec<&Event> = ev
        .iter()
        .filter(|e| matches!(e.kind, EventKind::Compacted | EventKind::Purged))
        .collect();
    let total: i64 = done.iter().map(|e| e.bytes.unwrap_or(0)).sum();
    let mut by_agent: BTreeMap<String, i64> = BTreeMap::new();
    let mut by_rule: BTreeMap<String, i64> = BTreeMap::new();
    for e in &done {
        let ag = e
            .agent
            .map(|a| a.label().to_string())
            .unwrap_or_else(|| "held".to_string());
        *by_agent.entry(ag).or_insert(0) += e.bytes.unwrap_or(0);
        let rl = e.rule.clone().unwrap_or_else(|| "?".to_string());
        *by_rule.entry(rl).or_insert(0) += e.bytes.unwrap_or(0);
    }
    let dollars = (total as f64 / 1e9) * 200.0 / 256.0;
    let since = now_secs() - 7.0 * 86400.0;
    let samples: Vec<&Event> = ev
        .iter()
        .filter(|e| e.kind == EventKind::Sample && e.at > since)
        .collect();

    if a.json() {
        let mut ag_obj = Json::obj();
        for (k, v) in &by_agent {
            ag_obj.insert(k.clone(), *v);
        }
        let mut rl_obj = Json::obj();
        for (k, v) in &by_rule {
            rl_obj.insert(k.clone(), *v);
        }
        let rescues = ev.iter().filter(|e| e.kind == EventKind::Rescued).count();
        let j = Json::obj()
            .with("reclaimed", total)
            .with("dollars", dollars)
            .with("byAgent", ag_obj)
            .with("byRule", rl_obj)
            .with("actions", done.len())
            .with("rescues", rescues);
        emit(&j);
        return;
    }

    println!();
    section("REPORT", "everything balle has cleaned", Some(total));
    if total == 0 {
        println!("{}", T::dim("  nothing yet. balle scan → balle review"));
        println!();
        return;
    }

    let cubes = ((total as f64 / 1e9) as usize).min(40);
    if cubes > 0 {
        let mut rows = Vec::new();
        let mut idx = 0;
        while idx < cubes {
            rows.push(10.min(cubes - idx));
            idx += 10;
        }
        rows.reverse();
        for (i, n) in rows.into_iter().enumerate() {
            let lead = " ".repeat(4 + (i % 2));
            println!("{}{}", lead, T::sand(&"▣ ".repeat(n)));
        }
        println!("  {}", T::dim("(one cube = 1 GB)"));
        println!();
    }

    println!(
        "  {}{}",
        T::bold(&fmt_bytes(total)),
        T::dim(&format!(" reclaimed across {} cleanups", done.len()))
    );
    println!();

    let mut ag_vec: Vec<(String, i64)> = by_agent.into_iter().collect();
    ag_vec.sort_by(|a, b| b.1.cmp(&a.1));
    for (k, v) in ag_vec {
        println!(
            "  {}{}{}",
            pad(&T::blue(&k), 10, false),
            pad(&Art::bar(v, total, 24), 26, false),
            T::bold(&fmt_bytes(v))
        );
    }
    println!();

    let mut rl_vec: Vec<(String, i64)> = by_rule.into_iter().collect();
    rl_vec.sort_by(|a, b| b.1.cmp(&a.1));
    for (k, v) in rl_vec.into_iter().take(8) {
        println!("  {}{}", pad(&T::dim(&k), 22, false), fmt_bytes(v));
    }

    if samples.len() > 8 {
        let frees: Vec<f64> = samples
            .iter()
            .filter_map(|s| s.free)
            .map(|f| f as f64 / 1e9)
            .collect();
        let step = (frees.len() / 48).max(1);
        let pts: Vec<f64> = frees.iter().step_by(step).copied().collect();
        if let (Some(first), Some(last)) = (pts.first(), pts.last()) {
            println!();
            println!(
                "  {}{}{}",
                T::dim("free space, last 7 days  "),
                T::sand(&Art::sparkline(&pts)),
                T::dim(&format!("  {:.0} → {:.0} GB", first, last))
            );
        }
    }
    println!();
}

// MARK: - watch (systemd / launchd tick)

fn cmd_watch(a: &Args) {
    let dir = Directive::load();
    let disk = Ledger::sample();
    PatrolState::mark("background");
    let purged = Holding::purge(&dir, false);
    let state_file = format!("{}/watch-state.json", Directive::dir());
    let mut last_deep = fs::read_to_string(&state_file)
        .ok()
        .and_then(|s| Json::parse(&s).ok())
        .and_then(|j| j.get("deep").and_then(|x| x.as_f64()))
        .unwrap_or(0.0);
    let now = now_secs();
    let deep = now - last_deep > 86400.0;
    let r = Scanner::scan(
        deep,
        None,
        &dir,
        false,
        &mut |_| {},
        Box::new(|_| {}),
        &mut |_| {},
    );
    if deep {
        last_deep = now;
    }
    let ready: Vec<Candidate> = r
        .candidates
        .into_iter()
        .filter(|c| c.cleared() && c.tier != Tier::Judgment && !c.needs_force)
        .collect();
    let now_disk = DiskStatus::current();
    if !a.has(&["--silent"]) {
        if let Some(m) = Nudge::check(now_disk, Forecast::compute(now_disk), &ready, &dir, now) {
            if notify(&format!("balle · {}", m.title), &m.body, m.crisis) {
                let rb: i64 = ready.iter().map(|c| c.bytes).sum();
                Nudge::sent(rb, now);
            }
        }
    }
    let _ = fs::write(
        &state_file,
        Json::obj().with("deep", last_deep).to_string_compact(),
    );
    if T::tty() && !a.json() {
        let rb: i64 = ready.iter().map(|c| c.bytes).sum();
        println!(
            "  sampled {} free · {} ready{}{}",
            fmt_bytes(disk.free),
            fmt_bytes(rb),
            if deep { " · deep scan" } else { "" },
            if purged > 0 {
                " · freed old holding bay"
            } else {
                ""
            }
        );
    }
}

// MARK: - note / context

fn cmd_note(a: &Args) {
    let mut d = Directive::load();
    if a.has(&["--edit", "-e"]) {
        if !exists(&Prefs::context_file()) {
            Prefs::add_note(
                "(write anything balle should know: what to keep, what your projects are)",
            );
        }
        let editor = std::env::var("VISUAL")
            .ok()
            .filter(|s| !s.is_empty())
            .or_else(|| std::env::var("EDITOR").ok().filter(|s| !s.is_empty()));
        if T::tty() {
            if let Some(ed) = editor {
                let _ = Command::new("/bin/sh")
                    .args(["-c", &format!("{} \"$0\"", ed), &Prefs::context_file()])
                    .status();
            } else if let Some(fallback) = ["nano", "vim", "vi"].into_iter().find_map(which) {
                let _ = Command::new(fallback).arg(Prefs::context_file()).status();
            }
        } else if cfg!(target_os = "macos") {
            let _ = run_status("open", &["-t", &Prefs::context_file()], None);
        } else if which("xdg-open").is_some() {
            let _ = run_status("xdg-open", &[&Prefs::context_file()], None);
        }
        println!(
            "  {}",
            T::dim("your agent re-checks everything against it on the next review.")
        );
        return;
    }

    if let Some(f) = a.opts.get("--file") {
        let path = tilde(&standardize_path(&expand(f)));
        if !exists(&expand(&path)) {
            fail(&format!("no file at {}", f));
        }
        if !d.context_files.contains(&path) {
            d.context_files.push(path.clone());
        }
        let _ = d.save();
        println!(
            "  {}linked {}{}",
            T::green("✓ "),
            T::bold(&path),
            T::dim(" · read fresh on every review, so keep editing it")
        );
        return;
    }

    if let Some(f) = a.opts.get("--unlink") {
        let path = tilde(&standardize_path(&expand(f)));
        d.context_files.retain(|x| x != &path);
        let _ = d.save();
        println!("  {}", T::dim(&format!("unlinked {}", path)));
        return;
    }

    let text = a.pos.join(" ").trim().to_string();
    if text.is_empty() {
        let n = Prefs::notes();
        if a.json() {
            let j = Json::obj()
                .with("file", Prefs::context_file())
                .with("notes", n)
                .with("linked", d.context_files);
            emit(&j);
            return;
        }
        println!();
        println!(
            "  {}{}",
            T::bold("what balle knows about your work"),
            T::dim(&format!("  · {}", tilde(&Prefs::context_file())))
        );
        if n.is_empty() && d.context_files.is_empty() {
            println!("{}", T::dim("  nothing yet."));
        }
        for line in &n {
            println!("  · {}", short(line, T::width().saturating_sub(6)));
        }
        for lf in &d.context_files {
            println!("  {}{}{}", T::sand("↳ "), lf, T::dim("  (linked file)"));
        }
        println!();
        println!(
            "{}",
            T::dim("  balle note \"keep everything in ~/Documents/renders\"   add a line")
        );
        println!(
            "{}",
            T::dim("  balle note --edit                                    write more")
        );
        println!(
            "{}",
            T::dim("  balle note --file ~/notes/projects.md                link your own notes")
        );
        println!(
            "{}",
            T::dim("  BALLE.md in a project folder                         notes for that project only")
        );
        println!();
        return;
    }

    Prefs::add_note(&text);
    let mut added = Vec::new();
    for p in Prefs::keep_paths(&text) {
        if d.is_protected(&expand(&p)).is_none() {
            d.protect.push(p.clone());
            added.push(p);
        }
    }
    if !added.is_empty() {
        let _ = d.save();
    }
    println!("  {}noted.", T::green("✓ "));
    for p in added {
        println!(
            "  {}protected {}{}",
            T::green("✓ "),
            T::bold(&p),
            T::dim(" · balle won't propose anything in there")
        );
    }
    println!(
        "  {}",
        T::dim("your agent re-checks everything against your notes on the next review (or now: balle scan).")
    );
}

// MARK: - statusline

fn cmd_statusline(a: &Args) {
    let d = DiskStatus::current();
    let dir = Directive::load();
    let mood = Mood::of(d, dir.floor_gb);
    let f = Forecast::compute(d);
    let mut s = format!("▣ {} free", fmt_bytes(d.free));
    if let Some(fc) = f {
        if let Some(h) = fc.hours_to_full {
            if fc.bytes_per_hour > 50e6 && h < 72.0 {
                s.push_str(&format!(" · full ~{}h", h as i64));
            }
        }
    }
    if a.has(&["--plain"]) {
        println!("{}", s);
    } else if T::color() || a.has(&["--color"]) {
        let colored = match mood {
            Mood::Panic => T::red(&s),
            Mood::Worried => T::yellow(&s),
            _ => T::dim(&s),
        };
        println!("{}", colored);
    } else {
        println!("{}", s);
    }
}

// MARK: - doctor (diagnostic check for Linux & macOS setup)

fn cmd_doctor(a: &Args) {
    let d = Directive::load();
    let disk = DiskStatus::current();
    let fp = Footprints::discover(60.0, 0.0, &d);
    let home_dir = home();
    let cow_home = supports_cow_clone(&Directive::dir());
    let git_bin = which("git");
    let notify_bin = if cfg!(target_os = "macos") {
        which("osascript")
    } else {
        which("notify-send").or_else(|| which("gdbus"))
    };
    let systemd_bin = which("systemctl");
    let patrol = PatrolState::last();

    if a.json() {
        let mut agents_obj = Json::obj();
        for (ag, bin) in &fp.installed {
            agents_obj.insert(ag.as_str(), bin.clone());
        }
        let j = Json::obj()
            .with("os", std::env::consts::OS)
            .with("arch", std::env::consts::ARCH)
            .with("version", VERSION)
            .with("balleHome", Directive::dir())
            .with("onboarded", d.onboarded)
            .with("disk", disk.to_json())
            .with("cowReflinkSupported", cow_home)
            .with("git", git_bin.clone())
            .with("notifier", notify_bin.clone())
            .with("systemd", systemd_bin.clone())
            .with("workspaces", fp.workspaces.len())
            .with("installedAgents", agents_obj);
        emit(&j);
        return;
    }

    println!();
    section(
        "DOCTOR",
        &format!("balle {} on {}/{}", VERSION, std::env::consts::OS, std::env::consts::ARCH),
        None,
    );
    let row = |ok: bool, label: &str, detail: &str| {
        let mark = if ok { T::green("✓ ") } else { T::yellow("· ") };
        println!("  {}{}{}", mark, pad(&T::bold(label), 18, false), T::dim(detail));
    };
    row(
        disk.total > 0,
        "disk",
        &format!(
            "{} free of {} ({})",
            fmt_bytes(disk.free),
            fmt_bytes(disk.total),
            tilde(&home_dir)
        ),
    );
    row(
        cfg!(target_os = "linux") && Path::new("/proc/self/fd").exists(),
        "open-file guard",
        if cfg!(target_os = "linux") {
            "native /proc/<pid>/fd scanner (fast, no lsof needed)"
        } else {
            "lsof open-file scanner"
        },
    );
    row(
        cow_home,
        "CoW reflinks",
        if cow_home {
            "supported (lossless duplicate clone-merging enabled)"
        } else {
            "filesystem doesn't support FICLONE (e.g. ext4); dupes.clone safely skipped"
        },
    );
    row(
        git_bin.is_some(),
        "git",
        git_bin.as_deref().unwrap_or("not found in PATH"),
    );
    row(
        notify_bin.is_some(),
        "notifications",
        notify_bin
            .as_deref()
            .unwrap_or("optional: install libnotify (notify-send) for desktop alerts"),
    );
    row(
        patrol.is_some(),
        "patrol",
        &match patrol {
            Some((at, by)) => format!(
                "active ({}, last check {} ago)",
                by,
                age_str(at, now_secs())
            ),
            None => "not enabled yet (run `balle install` for 10-min background patrol)".to_string(),
        },
    );
    let agent_names: Vec<String> = fp
        .installed
        .keys()
        .map(|ag| ag.display_name().to_string())
        .collect();
    row(
        !agent_names.is_empty(),
        "agents found",
        &if agent_names.is_empty() {
            "none in PATH yet".to_string()
        } else {
            format!("{} ({} workspaces)", agent_names.join(", "), fp.workspaces.len())
        },
    );
    println!();
}

// MARK: - help

fn cmd_help(a: &Args) {
    let d = DiskStatus::current();
    println!();
    println!(
        "{}",
        Art::beside(
            &Art::big(Face::Happy, Pose::Normal),
            &[
                format!("{}{}", T::bold("balle"), T::dim(&format!(" {}", VERSION))),
                T::dim("I clean up after your coding agents (Linux & macOS)."),
                String::new(),
                format!("{}{}{}", T::dim("disk: "), fmt_bytes(d.free), T::dim(" free")),
            ],
            14,
            1
        )
    );
    println!();
    let theme_list = ALL_THEMES
        .iter()
        .map(|t| t.name)
        .collect::<Vec<_>>()
        .join(", ");
    let cmds: [(&str, String); 9] = [
        ("balle", "how's the disk".to_string()),
        (
            "balle scan",
            "your agent (or rules) looks for exhaust, then you decide".to_string(),
        ),
        (
            "balle review",
            "go through what's ready, one at a time".to_string(),
        ),
        (
            "balle clean",
            "clean everything that's safe, after one confirm".to_string(),
        ),
        (
            "balle cozy",
            "3D moonlit room: watch your agents write live".to_string(),
        ),
        (
            "balle note",
            "tell balle what to keep, or link your project notes".to_string(),
        ),
        ("balle theme", format!("colors: {}", theme_list)),
        ("balle doctor", "check OS, CoW reflink, patrol, and agent integration".to_string()),
        ("balle setup", "redo first-run setup".to_string()),
    ];
    for (c, h) in cmds {
        println!("  {}{}", pad(&T::sand(c), 16, false), T::dim(&h));
    }
    if a.has(&["--all", "-a"]) {
        println!();
        println!("  {}", T::dim("for agents and power users (all take --json)"));
        let more = [
            ("balle clean <id>…", "clean specific items from the last scan"),
            ("balle scan --fast", "built-in rules only, no headless agent"),
            ("balle scan --deep", "+ CoW clone-merge twins & stale work"),
            ("balle why <path>", "would balle touch this, and why"),
            ("balle top", "what agents wrote in the last 24h"),
            ("balle note \"…\"", "a rule in your words; the engine follows it"),
            ("balle directive", "protected folders, engine, rules, stores"),
            ("balle rescue", "inspect or restore items from the holding bay"),
            ("balle report", "what's been cleaned so far"),
            ("balle live", "plain live view with keys"),
            ("balle install", "enable 10-min systemd --user / launchd patrol"),
            ("balle statusline", "one line for your prompt or status bar"),
        ];
        for (c, h) in more {
            println!("  {}{}", pad(&T::sand(c), 22, false), T::dim(h));
        }
    } else {
        println!();
        println!("  {}balle help --all", T::dim("more: "));
    }
    println!();
}

fn main() {
    install_sigint_handler();
    let raw_argv: Vec<String> = std::env::args().skip(1).collect();
    let args = Args::parse(&raw_argv);

    require_setup(&args);

    match args.cmd.as_str() {
        "setup" | "init" => cmd_setup(&args),
        "status" => cmd_status(&args),
        "scan" => cmd_scan(&args),
        "compact" => cmd_compact(&args),
        "clean" => {
            if args.pos.is_empty() && !args.has(&["--ready", "--safe"]) {
                let mut patched = vec!["compact".to_string(), "--ready".to_string()];
                patched.extend(raw_argv.into_iter().skip(1));
                cmd_compact(&Args::parse(&patched));
            } else {
                cmd_compact(&args);
            }
        }
        "theme" | "themes" => cmd_theme(&args),
        "cozy" => cmd_cozy(&args),
        "review" => review(LastScan::load()),
        "note" | "context" | "notes" => cmd_note(&args),
        "top" | "eaters" => cmd_top(&args),
        "why" => cmd_why(&args),
        "directive" | "config" => cmd_directive(&args),
        "rescue" => cmd_rescue(&args),
        "report" => cmd_report(&args),
        "watch" => cmd_watch(&args),
        "live" => cmd_live(&args, true),
        "statusline" => cmd_statusline(&args),
        "install" | "uninstall" => cmd_install(&args),
        "doctor" => cmd_doctor(&args),
        "version" | "--version" => println!("balle {}", VERSION),
        "help" => cmd_help(&args),
        other => fail(&format!("unknown command {}. try balle help", other)),
    }
}
