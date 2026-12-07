use std::collections::{BTreeSet, HashMap, HashSet};
use std::fs;
use std::path::Path;
use std::time::Instant;

use crate::agents::Footprint;
use crate::directive::Directive;
use crate::fs::{
    canonical, exists, expand, is_dir, measure, run_streaming, standardize_path, system_tmp_roots,
};
use crate::guards::{Context, Guard};
use crate::json::{format_iso8601, Json};
use crate::model::{Action, Advisory, Agent, Candidate, Proof, ScanResult, Tier};
use crate::prefs::Prefs;
use crate::scanner::{fmt_bytes, LastScan};
use crate::verdicts::Verdicts;

#[derive(Clone, Debug)]
pub struct EngineFinding {
    pub lead: String,
    pub paths: Vec<String>,
    pub action: String,
    pub title: String,
    pub tier: String,
    pub rationale: String,
    pub evidence: Vec<String>,
}

impl EngineFinding {
    pub fn to_json(&self) -> Json {
        Json::obj()
            .with("lead", self.lead.clone())
            .with("paths", self.paths.clone())
            .with("action", self.action.clone())
            .with("title", self.title.clone())
            .with("tier", self.tier.clone())
            .with("rationale", self.rationale.clone())
            .with("evidence", self.evidence.clone())
    }

    pub fn from_json(j: &Json) -> Option<Self> {
        Some(Self {
            lead: j.get("lead")?.as_str()?.to_string(),
            paths: j
                .get("paths")?
                .as_array()?
                .iter()
                .filter_map(|x| x.as_str().map(String::from))
                .collect(),
            action: j.get("action")?.as_str()?.to_string(),
            title: j.get("title")?.as_str()?.to_string(),
            tier: j.get("tier")?.as_str()?.to_string(),
            rationale: j.get("rationale")?.as_str()?.to_string(),
            evidence: j
                .get("evidence")?
                .as_array()?
                .iter()
                .filter_map(|x| x.as_str().map(String::from))
                .collect(),
        })
    }
}

#[derive(Clone, Debug)]
pub struct EngineReject {
    pub lead: String,
    pub rationale: String,
}

impl EngineReject {
    pub fn to_json(&self) -> Json {
        Json::obj()
            .with("lead", self.lead.clone())
            .with("rationale", self.rationale.clone())
    }

    pub fn from_json(j: &Json) -> Option<Self> {
        Some(Self {
            lead: j.get("lead")?.as_str()?.to_string(),
            rationale: j.get("rationale")?.as_str()?.to_string(),
        })
    }
}

#[derive(Clone, Debug)]
pub struct EngineLeak {
    pub title: String,
    pub fix: String,
}

impl EngineLeak {
    pub fn to_json(&self) -> Json {
        Json::obj()
            .with("title", self.title.clone())
            .with("fix", self.fix.clone())
    }

    pub fn from_json(j: &Json) -> Option<Self> {
        Some(Self {
            title: j.get("title")?.as_str()?.to_string(),
            fix: j.get("fix")?.as_str()?.to_string(),
        })
    }
}

#[derive(Clone, Debug)]
pub struct Review {
    pub analyst: String,
    pub model: Option<String>,
    pub summary: String,
    pub findings: Vec<EngineFinding>,
    pub rejected: Vec<EngineReject>,
    pub leaks: Vec<EngineLeak>,
    pub seconds: f64,
    pub steps: usize,
    pub error: Option<String>,
}

impl Review {
    pub fn to_json(&self) -> Json {
        let mut j = Json::obj()
            .with("analyst", self.analyst.clone())
            .with("summary", self.summary.clone())
            .with(
                "findings",
                self.findings
                    .iter()
                    .map(EngineFinding::to_json)
                    .collect::<Vec<_>>(),
            )
            .with(
                "rejected",
                self.rejected
                    .iter()
                    .map(EngineReject::to_json)
                    .collect::<Vec<_>>(),
            )
            .with(
                "leaks",
                self.leaks
                    .iter()
                    .map(EngineLeak::to_json)
                    .collect::<Vec<_>>(),
            )
            .with("seconds", self.seconds)
            .with("steps", self.steps);
        if let Some(ref m) = self.model {
            j.insert("model", m.clone());
        }
        if let Some(ref e) = self.error {
            j.insert("error", e.clone());
        }
        j
    }
}

pub struct Analyst;

impl Analyst {
    pub const SCHEMA: &'static str = r#"{"type":"object","additionalProperties":false,"required":["summary","findings","rejected","leaks"],"properties":{"summary":{"type":"string"},"findings":{"type":"array","items":{"type":"object","additionalProperties":false,"required":["lead","paths","action","title","tier","rationale","evidence"],"properties":{"lead":{"type":"string"},"paths":{"type":"array","items":{"type":"string"}},"action":{"type":"string","enum":["remove","git-prune","empty"]},"title":{"type":"string"},"tier":{"type":"string","enum":["orphan","regenerable","judgment"]},"rationale":{"type":"string"},"evidence":{"type":"array","items":{"type":"string"}}}}},"rejected":{"type":"array","items":{"type":"object","additionalProperties":false,"required":["lead","rationale"],"properties":{"lead":{"type":"string"},"rationale":{"type":"string"}}}},"leaks":{"type":"array","items":{"type":"object","additionalProperties":false,"required":["title","fix"],"properties":{"title":{"type":"string"},"fix":{"type":"string"}}}}}}"#;

    pub fn pick(d: &Directive, installed: &HashMap<Agent, String>) -> Option<(Agent, String)> {
        match d.analyst.as_str() {
            "off" | "rules" => None,
            "claude" => installed.get(&Agent::Claude).map(|p| (Agent::Claude, p.clone())),
            "codex" => installed.get(&Agent::Codex).map(|p| (Agent::Codex, p.clone())),
            "gemini" => installed.get(&Agent::Gemini).map(|p| (Agent::Gemini, p.clone())),
            "opencode" => installed
                .get(&Agent::OpenCode)
                .map(|p| (Agent::OpenCode, p.clone())),
            _ => {
                for ag in [Agent::Claude, Agent::Codex, Agent::Gemini, Agent::OpenCode] {
                    if let Some(p) = installed.get(&ag) {
                        return Some((ag, p.clone()));
                    }
                }
                None
            }
        }
    }

    fn prompt(context: &str, quiet_hours: f64) -> String {
        let os_name = if cfg!(target_os = "macos") {
            "macOS machine"
        } else {
            "Linux machine"
        };
        format!(
            "You are the engine of balle, a disk janitor for people who run coding agents (Claude Code, Codex, Gemini CLI, Antigravity, OpenCode) hard.\n\
Investigate this {os_name} and find disk space wasted by coding-agent exhaust: things coding agents created that nobody needs anymore. Work like a careful senior engineer doing this by hand.\n\n\
SCOPE: only agent output. That means the agent workspaces listed below, the agents' own folders (~/.claude, ~/.codex, ~/.gemini, ~/.gemini/antigravity, ~/.local/share/opencode), and /tmp or $TMPDIR scratch that agents used.\n\
Ignore everything else on the disk, even if it's big.\n\n\
HOW TO WORK\n\
- Start with `du -sh` on the biggest workspaces and agent folders, then drill down where the bytes are. Look at what grew recently (find -mtime -1 -size +50M).\n\
- Typical agent exhaust: Codex checkpoint repos (.git with refs/codex/*) and OpenCode shadow snapshots (~/.local/share/opencode/snapshot/*); dead tmp_pack_* or unreachable git objects; Antigravity scratch/ and browser_sandbox/; Gemini CLI temp logs; superseded attempt/stage/run folders; duplicated large files; venvs/node_modules/target/debug from finished scratch runs; scratch clones in /tmp; finished worktrees.\n\
- Check the facts before proposing anything: the newest file *inside* (not the folder date), whether anything references it, and git status for checkouts. Nothing modified in the last {qh}h is eligible.\n\
- Read-only. Never delete, move, chmod or write anything. No git gc/prune/repack.\n\
- Be efficient: aim for under 40 tool calls.\n\n\
THE USER'S CONTEXT: context.userContext is what the user wrote about their work: notes, project descriptions, what matters to them. It outranks every rule. If it says or implies something should be kept, reject that lead and quote the line from their context in the rationale. A BALLE.md section applies only inside its folder.\n\
context.history is their past yes/no choices. Don't re-propose a path they declined unless it grew a lot since.\n\n\
LEADS: balle's built-in rules already found the candidates below (ids in \"leads\"). For each lead, either confirm it (a finding with \"lead\" set to its id, same paths) or reject it with a reason.\n\n\
OUTPUT (JSON only, matching this exact schema: {schema}):\n\
- findings: absolute paths, action (\"remove\" | \"git-prune\" | \"empty\"), short plain title, tier (\"orphan\" | \"regenerable\" | \"judgment\"), rationale (1-2 plain sentences), and evidence lines. Each new finding should be >= 100 MB unless confirming a lead.\n\
- rejected: leads you checked and believe should be kept.\n\
- leaks: root causes worth fixing at the source (one line each, with fix).\n\
- summary: two sentences for the user: what's eating the disk, and what's safe to reclaim.\n\n\
CONTEXT (JSON):\n\
{context}",
            os_name = os_name,
            qh = quiet_hours as i64,
            schema = Self::SCHEMA,
            context = context
        )
    }

    pub fn context(r: &ScanResult, fp: &Footprint, d: &Directive) -> String {
        let lead_json = |x: &Candidate| -> Json {
            let gb = ((x.bytes as f64 / 1e9) * 100.0).round() / 100.0;
            let proofs: Vec<String> = x
                .proofs
                .iter()
                .map(|p| format!("{}{}: {}", if p.ok { "✓ " } else { "✗ " }, p.check, p.detail))
                .collect();
            Json::obj()
                .with("id", x.id.clone())
                .with("rule", x.rule.clone())
                .with("title", x.title.clone())
                .with("path", x.path.clone())
                .with("tier", x.tier.as_str())
                .with("why", x.why.clone())
                .with("gb", gb)
                .with("proofs", proofs)
        };

        let mut tops: Vec<&crate::agents::Workspace> = fp
            .workspaces
            .iter()
            .filter(|w| {
                !fp.workspaces.iter().any(|other| {
                    other.path != w.path
                        && !other.broad
                        && w.path.starts_with(&format!("{}/", other.path))
                })
            })
            .collect();
        tops.sort_by(|a, b| b.sessions.cmp(&a.sessions));

        let leads: Vec<Json> = r
            .candidates
            .iter()
            .chain(r.held_back.iter().take(10))
            .map(lead_json)
            .collect();

        let workspaces_json: Vec<Json> = tops
            .iter()
            .take(40)
            .map(|w| {
                let agents: Vec<String> = w.agents.iter().map(|a| a.label().to_string()).collect();
                Json::obj()
                    .with("path", w.path.clone())
                    .with("agents", agents)
                    .with("lastSeen", format_iso8601(w.last_seen))
                    .with("sessions", w.sessions)
                    .with("broad", w.broad)
            })
            .collect();

        let mut agent_folders: Vec<String> = Footprint::HOMES
            .iter()
            .map(|(h, _)| expand(h))
            .filter(|p| is_dir(p))
            .collect();
        agent_folders.sort();
        agent_folders.dedup();

        let mut scratch: Vec<String> = fp.scratch_refs.keys().cloned().collect();
        scratch.sort();
        scratch.truncate(80);

        let mut protected: Vec<String> = Directive::HARD_PROTECT
            .iter()
            .map(|p| expand(p))
            .chain(d.protect.iter().map(|p| expand(p)))
            .collect();
        protected.sort();
        protected.dedup();

        let top_paths: Vec<String> = tops.iter().map(|w| w.path.clone()).collect();
        let doc = Json::obj()
            .with(
                "disk",
                format!("{} free of {}", fmt_bytes(r.disk.free), fmt_bytes(r.disk.total)),
            )
            .with("quietHours", d.quiet_hours)
            .with("leads", leads)
            .with("workspaces", workspaces_json)
            .with("agentFolders", agent_folders)
            .with("agentScratch", scratch)
            .with("protected", protected)
            .with("userContext", Prefs::context(&top_paths, d, 24_000))
            .with("history", Prefs::summary());

        doc.to_string_pretty()
    }

    pub fn investigate(
        r: &ScanResult,
        fp: &Footprint,
        d: &Directive,
        timeout: f64,
        activity: &mut dyn FnMut(&str),
    ) -> Option<Review> {
        let (agent, exe) = Self::pick(d, &fp.installed)?;
        let t0 = Instant::now();
        let text = Self::prompt(&Self::context(r, fp, d), d.quiet_hours);
        let work = format!("{}/engine", Directive::dir());
        let _ = fs::create_dir_all(&work);

        let mut add_dirs_set: BTreeSet<String> = BTreeSet::new();
        let mut deep_ws = fp.deep_workspaces();
        deep_ws.sort_by(|a, b| b.sessions.cmp(&a.sessions));
        for w in deep_ws.into_iter().take(25) {
            add_dirs_set.insert(w.path.clone());
        }
        for (h, _) in Footprint::HOMES {
            let eh = expand(h);
            if is_dir(&eh) {
                add_dirs_set.insert(eh);
            }
        }
        for tr in system_tmp_roots() {
            add_dirs_set.insert(tr);
        }
        let add_dirs: Vec<String> = add_dirs_set.into_iter().collect();

        let mut raw = String::new();
        let mut err: Option<String> = None;
        let mut steps = 0usize;

        match agent {
            Agent::Claude => {
                let mut args: Vec<String> = [
                    "-p",
                    &text,
                    "--output-format",
                    "stream-json",
                    "--verbose",
                    "--json-schema",
                    Self::SCHEMA,
                    "--no-session-persistence",
                    "--strict-mcp-config",
                    "--tools",
                    "Bash,Read,Glob,Grep",
                    "--allowedTools",
                    "Bash(ls:*)",
                    "Bash(du:*)",
                    "Bash(find:*)",
                    "Bash(stat:*)",
                    "Bash(file:*)",
                    "Bash(head:*)",
                    "Bash(tail:*)",
                    "Bash(wc:*)",
                    "Bash(sort:*)",
                    "Bash(sha256sum:*)",
                    "Bash(shasum:*)",
                    "Bash(cat:*)",
                    "Bash(git status:*)",
                    "Bash(git log:*)",
                    "Bash(git for-each-ref:*)",
                    "Bash(git count-objects:*)",
                    "Bash(git worktree list:*)",
                    "Bash(git -C:*)",
                    "Bash(git rev-parse:*)",
                    "Bash(git prune -n:*)",
                    "Bash(balle why:*)",
                    "Bash(balle top:*)",
                    "Bash(lsof:*)",
                    "Read",
                    "Glob",
                    "Grep",
                    "--disallowedTools",
                    "Edit",
                    "Write",
                    "NotebookEdit",
                    "Bash(rm:*)",
                    "Bash(mv:*)",
                    "Bash(git gc:*)",
                    "Bash(git repack:*)",
                    "Bash(balle compact:*)",
                    "Bash(balle clean:*)",
                    "Bash(balle scan:*)",
                ]
                .iter()
                .map(|s| s.to_string())
                .collect();
                if !add_dirs.is_empty() {
                    args.push("--add-dir".to_string());
                    args.extend(add_dirs);
                }
                if let Some(ref m) = d.analyst_model {
                    args.push("--model".to_string());
                    args.push(m.clone());
                }
                let mut final_obj: Option<Json> = None;
                run_streaming(&exe, &args, Some(&work), timeout, &[], |line| {
                    let Ok(obj) = Json::parse(line) else { return };
                    if obj.get("type").and_then(|x| x.as_str()) == Some("result") {
                        final_obj = Some(obj);
                        return;
                    }
                    if obj.get("type").and_then(|x| x.as_str()) != Some("assistant") {
                        return;
                    }
                    let Some(content) = obj
                        .get("message")
                        .and_then(|m| m.get("content"))
                        .and_then(|c| c.as_array())
                    else {
                        return;
                    };
                    for c in content {
                        match c.get("type").and_then(|x| x.as_str()) {
                            Some("text") => {
                                if let Some(t) = c.get("text").and_then(|x| x.as_str()) {
                                    if let Some(first) =
                                        t.lines().map(str::trim).find(|l| !l.is_empty())
                                    {
                                        activity(&format!("say:{}", first));
                                    }
                                }
                            }
                            Some("tool_use") => {
                                steps += 1;
                                let input = c.get("input");
                                let s = input
                                    .and_then(|i| i.get("command").and_then(|x| x.as_str()))
                                    .or_else(|| {
                                        input.and_then(|i| {
                                            i.get("file_path").and_then(|x| x.as_str())
                                        })
                                    })
                                    .or_else(|| {
                                        input
                                            .and_then(|i| i.get("pattern").and_then(|x| x.as_str()))
                                    })
                                    .or_else(|| c.get("name").and_then(|x| x.as_str()))
                                    .unwrap_or("");
                                activity(s);
                            }
                            _ => {}
                        }
                    }
                });
                if let Some(obj) = final_obj {
                    if let Some(so) = obj.get("structured_output") {
                        if !matches!(so, Json::Null) {
                            raw = so.to_string_compact();
                        }
                    }
                    if raw.is_empty() {
                        if let Some(res) = obj.get("result").and_then(|x| x.as_str()) {
                            raw = res.to_string();
                        }
                    }
                    if obj.get("is_error").and_then(|x| x.as_bool()) == Some(true) {
                        err = Some(
                            obj.get("result")
                                .and_then(|x| x.as_str())
                                .unwrap_or("claude reported an error")
                                .to_string(),
                        );
                    }
                }
            }
            Agent::Codex => {
                let schema_file = format!("{}/schema.json", work);
                let out_file = format!("{}/last.json", work);
                let _ = fs::write(&schema_file, Self::SCHEMA);
                let _ = fs::remove_file(&out_file);
                let mut args: Vec<String> = vec![
                    "exec",
                    "--json",
                    "--ephemeral",
                    "-s",
                    "read-only",
                    "--skip-git-repo-check",
                    "--color",
                    "never",
                    "--output-schema",
                    &schema_file,
                    "-o",
                    &out_file,
                    "-C",
                    &work,
                ]
                .into_iter()
                .map(String::from)
                .collect();
                for dir in &add_dirs {
                    args.push("--add-dir".to_string());
                    args.push(dir.clone());
                }
                if let Some(ref m) = d.analyst_model {
                    args.push("-m".to_string());
                    args.push(m.clone());
                }
                args.push(text);
                run_streaming(&exe, &args, Some(&work), timeout, &[], |line| {
                    if line.contains("\"agent_message\"") {
                        if let Ok(o) = Json::parse(line) {
                            if let Some(t) = o
                                .get("item")
                                .and_then(|i| i.get("text"))
                                .and_then(|x| x.as_str())
                            {
                                if let Some(first) = t.lines().next() {
                                    activity(&format!("say:{}", first.trim()));
                                    return;
                                }
                            }
                        }
                    }
                    for cmd in crate::json::extract_json_string_values(line, "command") {
                        steps += 1;
                        activity(&cmd);
                    }
                });
                raw = fs::read_to_string(&out_file).unwrap_or_default();
            }
            Agent::Gemini => {
                let mut args = vec![
                    "-p".to_string(),
                    text,
                    "--output-format".to_string(),
                    "stream-json".to_string(),
                ];
                for dir in &add_dirs {
                    args.push("--include-directories".to_string());
                    args.push(dir.clone());
                }
                if let Some(ref m) = d.analyst_model {
                    args.push("-m".to_string());
                    args.push(m.clone());
                }
                let mut collected = String::new();
                run_streaming(&exe, &args, Some(&work), timeout, &[], |line| {
                    if let Ok(obj) = Json::parse(line) {
                        if let Some(resp) = obj.get("response").and_then(|x| x.as_str()) {
                            collected = resp.to_string();
                            return;
                        }
                        if let Some(txt) = obj.get("content").and_then(|x| x.as_str()) {
                            collected.push_str(txt);
                            if let Some(first) = txt.lines().map(str::trim).find(|l| !l.is_empty())
                            {
                                activity(&format!("say:{}", first));
                            }
                        }
                        if let Some(tool) = obj.get("tool_name").and_then(|x| x.as_str()) {
                            steps += 1;
                            activity(tool);
                        }
                    } else {
                        collected.push_str(line);
                        collected.push('\n');
                    }
                });
                raw = collected;
            }
            Agent::OpenCode => {
                let mut args = vec![
                    "run".to_string(),
                    "--format".to_string(),
                    "json".to_string(),
                ];
                if let Some(ref m) = d.analyst_model {
                    args.push("--model".to_string());
                    args.push(m.clone());
                }
                args.push(text);
                let mut collected = String::new();
                run_streaming(&exe, &args, Some(&work), timeout, &[], |line| {
                    if let Ok(obj) = Json::parse(line) {
                        if let Some(part) = obj.get("part") {
                            if let Some(t) = part.get("text").and_then(|x| x.as_str()) {
                                collected.push_str(t);
                            }
                            if let Some(tool) = part.get("tool").and_then(|x| x.as_str()) {
                                steps += 1;
                                activity(tool);
                            }
                        }
                    } else {
                        collected.push_str(line);
                        collected.push('\n');
                    }
                });
                raw = collected;
            }
            _ => return None,
        }

        let secs = t0.elapsed().as_secs_f64();
        let parsed = Self::extract_json(&raw).and_then(|s| Json::parse(&s).ok());
        if let Some(j) = parsed {
            if let (Some(summary), Some(f_arr), Some(r_arr), Some(l_arr)) = (
                j.get("summary").and_then(|x| x.as_str()),
                j.get("findings").and_then(|x| x.as_array()),
                j.get("rejected").and_then(|x| x.as_array()),
                j.get("leaks").and_then(|x| x.as_array()),
            ) {
                return Some(Review {
                    analyst: agent.label().to_string(),
                    model: d.analyst_model.clone(),
                    summary: summary.to_string(),
                    findings: f_arr.iter().filter_map(EngineFinding::from_json).collect(),
                    rejected: r_arr.iter().filter_map(EngineReject::from_json).collect(),
                    leaks: l_arr.iter().filter_map(EngineLeak::from_json).collect(),
                    seconds: secs,
                    steps,
                    error: None,
                });
            }
        }

        let err_msg = err.unwrap_or_else(|| {
            if raw.trim().is_empty() {
                format!(
                    "{} gave no answer (timed out or not signed in?)",
                    agent.label()
                )
            } else {
                format!("couldn't read {}'s answer", agent.label())
            }
        });
        Some(Review {
            analyst: agent.label().to_string(),
            model: d.analyst_model.clone(),
            summary: String::new(),
            findings: Vec::new(),
            rejected: Vec::new(),
            leaks: Vec::new(),
            seconds: secs,
            steps,
            error: Some(err_msg),
        })
    }

    pub fn extract_json(s: &str) -> Option<String> {
        let t = s.trim();
        if t.starts_with('{') && t.ends_with('}') {
            return Some(t.to_string());
        }
        let a = t.find('{')?;
        let b = t.rfind('}')?;
        (b >= a).then(|| t[a..=b].to_string())
    }

    pub fn merge(rev: Review, r: &mut ScanResult, ctx: &Context) {
        if rev.error.is_some() {
            r.review = Some(rev);
            return;
        }
        let who = rev.analyst.clone();
        let mut leads: HashMap<String, Candidate> = HashMap::new();
        for c in r.candidates.iter().chain(r.held_back.iter()) {
            leads.entry(c.id.clone()).or_insert_with(|| c.clone());
        }
        let mut ready: Vec<Candidate> = Vec::new();
        let mut held: Vec<Candidate> = r.held_back.clone();
        let mut used: HashSet<String> = HashSet::new();

        Verdicts::record(&rev, &leads, &ctx.directive);

        for rj in &rev.rejected {
            let Some(mut c) = leads.get(&rj.lead).cloned() else {
                continue;
            };
            if !used.insert(c.id.clone()) {
                continue;
            }
            c.proofs
                .push(Proof::new(false, who.clone(), rj.rationale.clone()));
            held.retain(|x| x.id != c.id);
            held.push(c);
        }

        let fp = ctx.footprint();
        for f in &rev.findings {
            if !f.lead.is_empty() {
                if let Some(mut c) = leads.get(&f.lead).cloned() {
                    if !used.insert(c.id.clone()) {
                        continue;
                    }
                    c.proofs
                        .push(Proof::new(true, who.clone(), f.rationale.clone()));
                    if f.tier == "judgment" {
                        c.tier = Tier::Judgment;
                    }
                    if c.cleared() {
                        ready.push(c);
                    } else {
                        held.retain(|x| x.id != c.id);
                        held.push(c);
                    }
                    continue;
                }
            }

            // New engine finding: re-measure and guard from scratch
            let paths: Vec<String> = f
                .paths
                .iter()
                .map(|p| canonical(&standardize_path(&expand(p))))
                .filter(|p| p.starts_with('/') && exists(p))
                .collect();
            if paths.is_empty() {
                continue;
            }
            let anchor = paths[0].clone();
            let action = match f.action.as_str() {
                "git-prune" => {
                    let work = if anchor.ends_with("/.git") {
                        Path::new(&anchor)
                            .parent()
                            .map(|p| p.to_string_lossy().into_owned())
                            .unwrap_or_default()
                    } else {
                        anchor.clone()
                    };
                    if !is_dir(&format!("{}/.git", work)) {
                        continue;
                    }
                    Action::GitPrune {
                        repo: work,
                        expire: format!("{}.hours.ago", ctx.directive.quiet_hours as i64),
                    }
                }
                "empty" => Action::Empty {
                    dir: anchor.clone(),
                },
                _ => Action::Remove {
                    paths: paths.clone(),
                },
            };

            let Some(attributed) = Guard::agent(&anchor, ctx) else {
                continue; // Out of scope: drop silently
            };

            let mut bytes = 0i64;
            let mut newest = 0.0f64;
            let mut newest_path = String::new();
            if !matches!(action, Action::GitPrune { .. }) {
                for p in &paths {
                    let i = measure(p);
                    bytes += i.bytes;
                    if i.newest > newest {
                        newest = i.newest;
                        newest_path = i.newest_path;
                    }
                }
            }
            let tier = match f.tier.as_str() {
                "regenerable" => Tier::Regenerable,
                "orphan" => Tier::Orphan,
                _ => Tier::Judgment,
            };
            let cand_path = if paths.len() == 1 {
                anchor.clone()
            } else {
                Path::new(&anchor)
                    .parent()
                    .map(|p| p.to_string_lossy().into_owned())
                    .unwrap_or_else(|| anchor.clone())
            };
            let mut why = f
                .evidence
                .iter()
                .take(2)
                .cloned()
                .collect::<Vec<_>>()
                .join(" · ");
            if matches!(action, Action::GitPrune { .. }) && bytes == 0 {
                why = format!("engine-measured: {}", why);
            }

            let mut proofs = vec![
                attributed,
                Proof::new(true, who.clone(), f.rationale.clone()),
            ];
            let mut needs_force = false;
            for p in &paths {
                if matches!(action, Action::GitPrune { .. }) {
                    proofs.push(Guard::no_writer(&ctx.procs));
                    proofs.push(Guard::unprotected(p, ctx));
                    break;
                }
                let i = measure(p);
                proofs.extend(Guard::standard(p, &i, ctx, true, None, is_dir(p)));
                if let Some(w) = Guard::writable(&i, false) {
                    proofs.push(w);
                    needs_force = true;
                }
            }
            let mut seen_checks = HashSet::new();
            let collapsed_proofs: Vec<Proof> = proofs
                .into_iter()
                .filter(|p| !p.ok || seen_checks.insert(p.check.clone()))
                .collect();

            let mut c = Candidate::new(
                "engine",
                f.title.clone(),
                cand_path,
                bytes,
                tier,
                fp.agent_for(&anchor).unwrap_or(Agent::Unknown),
                why,
                action,
                collapsed_proofs,
                (newest > 0.0).then_some(newest),
                (!newest_path.is_empty()).then_some(newest_path),
            );
            c.needs_force = needs_force;
            if c.cleared() {
                ready.push(c);
            } else {
                held.push(c);
            }
        }

        for c in &r.candidates {
            if !used.contains(&c.id) {
                ready.push(c.clone());
            }
        }

        ready.sort_by(|a, b| b.bytes.cmp(&a.bytes));
        let mut seen_paths = HashSet::new();
        ready.retain(|c| {
            let mut touched = c.action.touched();
            touched.sort();
            seen_paths.insert(touched.join("|"))
        });
        ready.sort_by(|a, b| (a.tier, -a.bytes).cmp(&(b.tier, -b.bytes)));

        r.candidates = ready;
        r.held_back = held;
        for leak in &rev.leaks {
            r.advisories.push(Advisory {
                title: leak.title.clone(),
                detail: String::new(),
                fix: leak.fix.clone(),
                bytes: 0,
                agent: Agent::Unknown,
            });
        }
        r.review = Some(rev);
        let mut all_saved = r.candidates.clone();
        all_saved.extend(r.held_back.clone());
        LastScan::save(&all_saved);
    }
}
