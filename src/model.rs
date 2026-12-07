use crate::fs::DiskStatus;
use crate::json::{format_iso8601, parse_iso8601, Json};
use crate::ledger::Forecast;

/// How much it costs you if balle is wrong about a candidate.
/// Ordered from "nothing can be lost" to "only you can decide".
#[derive(Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Tier {
    /// Nothing is lost at all (e.g. merging identical files into CoW reflinks/clones).
    Lossless,
    /// Rebuilt or re-downloaded on demand (caches, old tool versions, debug build artifacts).
    Regenerable,
    /// Leftovers nothing points to anymore (failed git packs, dead scratch dirs).
    Orphan,
    /// Might be someone's work. balle only ever proposes these.
    Judgment,
}

impl Tier {
    pub fn as_str(&self) -> &'static str {
        match self {
            Tier::Lossless => "lossless",
            Tier::Regenerable => "regenerable",
            Tier::Orphan => "orphan",
            Tier::Judgment => "judgment",
        }
    }

    pub fn from_str(s: &str) -> Option<Self> {
        match s {
            "lossless" => Some(Tier::Lossless),
            "regenerable" => Some(Tier::Regenerable),
            "orphan" => Some(Tier::Orphan),
            "judgment" => Some(Tier::Judgment),
            _ => None,
        }
    }

    pub fn blurb(&self) -> &'static str {
        match self {
            Tier::Lossless => "nothing is lost",
            Tier::Regenerable => "rebuilds on demand",
            Tier::Orphan => "nothing points to it",
            Tier::Judgment => "your call",
        }
    }
}

/// Who most likely produced the exhaust.
#[derive(Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Agent {
    Antigravity,
    Claude,
    Codex,
    Gemini,
    OpenCode,
    Git,
    Browser,
    Packages,
    Xcode,
    Apps,
    You,
    Unknown,
}

impl Agent {
    pub fn as_str(&self) -> &'static str {
        match self {
            Agent::Antigravity => "antigravity",
            Agent::Claude => "claude",
            Agent::Codex => "codex",
            Agent::Gemini => "gemini",
            Agent::OpenCode => "opencode",
            Agent::Git => "git",
            Agent::Browser => "browser",
            Agent::Packages => "packages",
            Agent::Xcode => "xcode",
            Agent::Apps => "apps",
            Agent::You => "you",
            Agent::Unknown => "unknown",
        }
    }

    pub fn from_str(s: &str) -> Self {
        match s {
            "antigravity" => Agent::Antigravity,
            "claude" => Agent::Claude,
            "codex" => Agent::Codex,
            "gemini" => Agent::Gemini,
            "opencode" => Agent::OpenCode,
            "git" => Agent::Git,
            "browser" => Agent::Browser,
            "packages" => Agent::Packages,
            "xcode" => Agent::Xcode,
            "apps" => Agent::Apps,
            "you" => Agent::You,
            _ => Agent::Unknown,
        }
    }

    pub fn label(&self) -> &'static str {
        match self {
            Agent::Antigravity => "agy",
            Agent::Claude => "claude",
            Agent::Codex => "codex",
            Agent::Gemini => "gemini",
            Agent::OpenCode => "opencode",
            Agent::Git => "git",
            Agent::Browser => "browser",
            Agent::Packages => "pkg mgr",
            Agent::Xcode => "xcode",
            Agent::Apps => "app",
            Agent::You => "you",
            Agent::Unknown => "?",
        }
    }

    pub fn display_name(&self) -> &'static str {
        match self {
            Agent::Antigravity => "Antigravity",
            Agent::Claude => "Claude Code",
            Agent::Codex => "Codex",
            Agent::Gemini => "Gemini CLI",
            Agent::OpenCode => "OpenCode",
            _ => self.label(),
        }
    }

    pub fn is_coding_agent(&self) -> bool {
        matches!(
            self,
            Agent::Antigravity | Agent::Claude | Agent::Codex | Agent::Gemini | Agent::OpenCode
        )
    }
}

/// What compacting a candidate actually does.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Action {
    Remove { paths: Vec<String> },
    Empty { dir: String },
    CloneMerge { sets: Vec<Vec<String>> },
    GitPrune { repo: String, expire: String },
    Many(Vec<Action>),
}

impl Action {
    pub fn verb(&self) -> &'static str {
        match self {
            Action::Remove { .. } => "remove",
            Action::Empty { .. } => "empty",
            Action::CloneMerge { .. } => "clone-merge",
            Action::GitPrune { .. } => "git prune",
            Action::Many(_) => "batch",
        }
    }

    pub fn touched(&self) -> Vec<String> {
        match self {
            Action::Remove { paths } => paths.clone(),
            Action::Empty { dir } => vec![dir.clone()],
            Action::CloneMerge { sets } => sets.iter().flatten().cloned().collect(),
            Action::GitPrune { repo, .. } => vec![repo.clone()],
            Action::Many(xs) => xs.iter().flat_map(|a| a.touched()).collect(),
        }
    }

    pub fn to_json(&self) -> Json {
        match self {
            Action::Remove { paths } => {
                Json::obj().with("remove", Json::obj().with("paths", paths.clone()))
            }
            Action::Empty { dir } => {
                Json::obj().with("empty", Json::obj().with("dir", dir.clone()))
            }
            Action::CloneMerge { sets } => {
                let arr: Vec<Json> = sets.iter().map(|s| Json::from(s.clone())).collect();
                Json::obj().with("cloneMerge", Json::obj().with("sets", arr))
            }
            Action::GitPrune { repo, expire } => Json::obj().with(
                "gitPrune",
                Json::obj()
                    .with("repo", repo.clone())
                    .with("expire", expire.clone()),
            ),
            Action::Many(xs) => {
                let arr: Vec<Json> = xs.iter().map(|a| a.to_json()).collect();
                Json::obj().with("many", Json::obj().with("_0", arr))
            }
        }
    }

    pub fn from_json(j: &Json) -> Option<Self> {
        if let Some(r) = j.get("remove") {
            let paths = r
                .get("paths")?
                .as_array()?
                .iter()
                .filter_map(|x| x.as_str().map(String::from))
                .collect();
            return Some(Action::Remove { paths });
        }
        if let Some(e) = j.get("empty") {
            return Some(Action::Empty {
                dir: e.get("dir")?.as_str()?.to_string(),
            });
        }
        if let Some(cm) = j.get("cloneMerge") {
            let sets = cm
                .get("sets")?
                .as_array()?
                .iter()
                .filter_map(|s| {
                    Some(
                        s.as_array()?
                            .iter()
                            .filter_map(|x| x.as_str().map(String::from))
                            .collect::<Vec<String>>(),
                    )
                })
                .collect();
            return Some(Action::CloneMerge { sets });
        }
        if let Some(gp) = j.get("gitPrune") {
            return Some(Action::GitPrune {
                repo: gp.get("repo")?.as_str()?.to_string(),
                expire: gp.get("expire")?.as_str()?.to_string(),
            });
        }
        if let Some(m) = j.get("many") {
            let arr = m.get("_0").or(Some(m))?.as_array()?;
            let xs = arr.iter().filter_map(Action::from_json).collect();
            return Some(Action::Many(xs));
        }
        None
    }
}

/// One proof point: a check balle ran, and whether it passed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Proof {
    pub ok: bool,
    pub check: String,
    pub detail: String,
}

impl Proof {
    pub fn new(ok: bool, check: impl Into<String>, detail: impl Into<String>) -> Self {
        Self {
            ok,
            check: check.into(),
            detail: detail.into(),
        }
    }

    pub fn to_json(&self) -> Json {
        Json::obj()
            .with("ok", self.ok)
            .with("check", self.check.clone())
            .with("detail", self.detail.clone())
    }

    pub fn from_json(j: &Json) -> Option<Self> {
        Some(Self {
            ok: j.get("ok")?.as_bool()?,
            check: j.get("check")?.as_str()?.to_string(),
            detail: j.get("detail")?.as_str()?.to_string(),
        })
    }
}

/// Something balle thinks you can reclaim, plus everything it checked.
#[derive(Clone, Debug)]
pub struct Candidate {
    pub id: String,
    pub rule: String,
    pub title: String,
    pub path: String,
    pub bytes: i64,
    pub tier: Tier,
    pub agent: Agent,
    pub why: String,
    pub action: Action,
    pub proofs: Vec<Proof>,
    pub newest: Option<f64>,
    pub newest_path: Option<String>,
    pub needs_force: bool,
}

impl Candidate {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        rule: impl Into<String>,
        title: impl Into<String>,
        path: impl Into<String>,
        bytes: i64,
        tier: Tier,
        agent: Agent,
        why: impl Into<String>,
        action: Action,
        proofs: Vec<Proof>,
        newest: Option<f64>,
        newest_path: Option<String>,
    ) -> Self {
        let rule = rule.into();
        let path = path.into();
        let id = Self::make_id(&rule, &path);
        Self {
            id,
            rule,
            title: title.into(),
            path,
            bytes,
            tier,
            agent,
            why: why.into(),
            action,
            proofs,
            newest,
            newest_path,
            needs_force: false,
        }
    }

    pub fn cleared(&self) -> bool {
        self.proofs.iter().all(|p| p.ok)
    }

    /// Short, stable 6-char hex id (FNV-1a 64-bit, zero-padded to 6 chars).
    pub fn make_id(rule: &str, path: &str) -> String {
        let mut h: u64 = 1469598103934665603;
        for b in rule.bytes().chain(std::iter::once(b'|')).chain(path.bytes()) {
            h = (h ^ (b as u64)).wrapping_mul(1099511628211);
        }
        let hex = format!("{:06x}", h);
        hex[hex.len() - 6..].to_string()
    }

    pub fn to_json(&self) -> Json {
        let mut j = Json::obj()
            .with("id", self.id.clone())
            .with("rule", self.rule.clone())
            .with("title", self.title.clone())
            .with("path", self.path.clone())
            .with("bytes", self.bytes)
            .with("tier", self.tier.as_str())
            .with("agent", self.agent.as_str())
            .with("why", self.why.clone())
            .with("action", self.action.to_json())
            .with(
                "proofs",
                self.proofs.iter().map(Proof::to_json).collect::<Vec<_>>(),
            )
            .with("needsForce", self.needs_force);
        if let Some(n) = self.newest {
            j.insert("newest", format_iso8601(n));
        }
        if let Some(ref np) = self.newest_path {
            if !np.is_empty() {
                j.insert("newestPath", np.clone());
            }
        }
        j
    }

    pub fn from_json(j: &Json) -> Option<Self> {
        let proofs = j
            .get("proofs")?
            .as_array()?
            .iter()
            .filter_map(Proof::from_json)
            .collect();
        Some(Self {
            id: j.get("id")?.as_str()?.to_string(),
            rule: j.get("rule")?.as_str()?.to_string(),
            title: j.get("title")?.as_str()?.to_string(),
            path: j.get("path")?.as_str()?.to_string(),
            bytes: j.get("bytes")?.as_i64()?,
            tier: Tier::from_str(j.get("tier")?.as_str()?)?,
            agent: Agent::from_str(j.get("agent")?.as_str()?),
            why: j.get("why")?.as_str()?.to_string(),
            action: Action::from_json(j.get("action")?)?,
            proofs,
            newest: j.get("newest").and_then(|v| v.as_str()).and_then(parse_iso8601),
            newest_path: j
                .get("newestPath")
                .and_then(|v| v.as_str())
                .map(String::from),
            needs_force: j
                .get("needsForce")
                .and_then(|v| v.as_bool())
                .unwrap_or(false),
        })
    }
}

/// Not something to delete: a leak at the source worth fixing.
#[derive(Clone, Debug)]
pub struct Advisory {
    pub title: String,
    pub detail: String,
    pub fix: String,
    pub bytes: i64,
    pub agent: Agent,
}

impl Advisory {
    pub fn to_json(&self) -> Json {
        Json::obj()
            .with("title", self.title.clone())
            .with("detail", self.detail.clone())
            .with("fix", self.fix.clone())
            .with("bytes", self.bytes)
            .with("agent", self.agent.as_str())
    }
}

#[derive(Clone, Debug)]
pub struct ScanResult {
    pub at: f64,
    pub disk: DiskStatus,
    pub forecast: Option<Forecast>,
    pub candidates: Vec<Candidate>,
    pub held_back: Vec<Candidate>,
    pub advisories: Vec<Advisory>,
    pub seconds: f64,
    pub review: Option<crate::analyst::Review>,
    pub workspaces: usize,
}

impl ScanResult {
    pub fn ready(&self) -> Vec<&Candidate> {
        self.candidates.iter().filter(|c| c.cleared()).collect()
    }

    pub fn ready_bytes(&self) -> i64 {
        self.candidates
            .iter()
            .filter(|c| c.cleared())
            .map(|c| c.bytes)
            .sum()
    }

    pub fn to_json(&self) -> Json {
        let mut j = Json::obj()
            .with("at", format_iso8601(self.at))
            .with("disk", self.disk.to_json())
            .with(
                "candidates",
                self.candidates
                    .iter()
                    .map(Candidate::to_json)
                    .collect::<Vec<_>>(),
            )
            .with(
                "heldBack",
                self.held_back
                    .iter()
                    .map(Candidate::to_json)
                    .collect::<Vec<_>>(),
            )
            .with(
                "advisories",
                self.advisories
                    .iter()
                    .map(Advisory::to_json)
                    .collect::<Vec<_>>(),
            )
            .with("seconds", self.seconds)
            .with("workspaces", self.workspaces);
        if let Some(ref f) = self.forecast {
            j.insert("forecast", f.to_json());
        }
        if let Some(ref rev) = self.review {
            j.insert("review", rev.to_json());
        }
        j
    }
}
