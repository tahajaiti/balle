use std::collections::BTreeMap;
use std::fs;

use crate::fs::{expand, standardize_path};
use crate::json::Json;

/// A folder of versioned tool installs: keep the newest N.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VersionStore {
    pub path: String,
    pub keep: usize,
    pub allow_read_only: bool,
}

impl VersionStore {
    pub fn to_json(&self) -> Json {
        Json::obj()
            .with("path", self.path.clone())
            .with("keep", self.keep)
            .with("allowReadOnly", self.allow_read_only)
    }

    pub fn from_json(j: &Json) -> Option<Self> {
        Some(Self {
            path: j.get("path")?.as_str()?.to_string(),
            keep: j.get("keep")?.as_i64()?.max(1) as usize,
            allow_read_only: j
                .get("allowReadOnly")
                .and_then(|v| v.as_bool())
                .unwrap_or(false),
        })
    }
}

/// A folder of per-run session dirs that go stale.
#[derive(Clone, Debug, PartialEq)]
pub struct SessionStore {
    pub path: String,
    pub older_than_hours: f64,
}

impl SessionStore {
    pub fn to_json(&self) -> Json {
        Json::obj()
            .with("path", self.path.clone())
            .with("olderThanHours", self.older_than_hours)
    }

    pub fn from_json(j: &Json) -> Option<Self> {
        Some(Self {
            path: j.get("path")?.as_str()?.to_string(),
            older_than_hours: j.get("olderThanHours")?.as_f64()?,
        })
    }
}

/// Your standing orders. Lives at ~/.balle/directive.json; edit with `balle directive`.
#[derive(Clone, Debug)]
pub struct Directive {
    pub quiet_hours: f64,
    pub floor_gb: f64,
    pub hold_hours: f64,
    pub roots: Vec<String>,
    /// Who reviews balle's findings: "auto", "claude", "codex", "gemini", "opencode", or "off".
    pub analyst: String,
    pub analyst_model: Option<String>,
    pub onboarded: bool,
    pub theme: String,
    pub context_files: Vec<String>,
    pub protect: Vec<String>,
    pub rules: BTreeMap<String, bool>,
    pub version_stores: Vec<VersionStore>,
    pub session_stores: Vec<SessionStore>,
    pub stale_days: f64,
    pub stale_min_gb: f64,
    pub dupe_min_mb: f64,
}

impl Default for Directive {
    fn default() -> Self {
        Self {
            quiet_hours: 24.0,
            floor_gb: 20.0,
            hold_hours: 72.0,
            roots: Vec::new(),
            analyst: "auto".to_string(),
            analyst_model: None,
            onboarded: false,
            theme: "standard".to_string(),
            context_files: Vec::new(),
            protect: Vec::new(),
            rules: BTreeMap::new(),
            version_stores: Vec::new(),
            session_stores: Vec::new(),
            stale_days: 7.0,
            stale_min_gb: 1.0,
            dupe_min_mb: 32.0,
        }
    }
}

impl Directive {
    /// Places balle refuses to touch on Linux and macOS, no matter what is configured.
    pub const HARD_PROTECT: &'static [&'static str] = &[
        // Credentials, keys, ballets, cloud auth (Linux + macOS)
        "~/.ssh",
        "~/.gnupg",
        "~/.pki",
        "~/.local/share/keyrings",
        "~/.local/share/kballetd",
        "~/.password-store",
        "~/.config/gopass",
        "~/.aws",
        "~/.kube",
        "~/.config/gcloud",
        "~/.balle/directive.json",
        // Linux mail, browser profiles, personal stores
        "~/.thunderbird",
        "~/.mozilla",
        "~/.config/evolution",
        "~/.local/share/evolution",
        // macOS personal & system stores
        "~/Library/Messages",
        "~/Library/Mail",
        "~/Library/Keychains",
        "~/Library/Mobile Documents",
        "~/Library/CloudStorage",
        "~/Library/Photos",
        "~/Pictures/Photos Library.photoslibrary",
        "~/Library/Group Containers/group.com.apple.notes",
        "~/Library/Containers/com.apple.Notes",
        "~/Library/Calendars",
        "~/Library/Application Support/AddressBook",
    ];

    pub fn quiet_secs(&self) -> f64 {
        self.quiet_hours * 3600.0
    }

    /// Returns the matching protect rule if `path` is inside a protected path OR is a parent of one.
    pub fn is_protected(&self, path: &str) -> Option<String> {
        let norm = standardize_path(path);
        for p in Self::HARD_PROTECT
            .iter()
            .copied()
            .chain(self.protect.iter().map(|s| s.as_str()))
        {
            let e = standardize_path(&expand(p));
            if norm == e
                || norm.starts_with(&format!("{}/", e))
                || e.starts_with(&format!("{}/", norm))
            {
                return Some(p.to_string());
            }
        }
        // Also protect the active BALLE_HOME/directive.json dynamically
        let active_dir_file = standardize_path(&Self::file());
        if norm == active_dir_file || active_dir_file.starts_with(&format!("{}/", norm)) {
            return Some(Self::file());
        }
        None
    }

    pub fn enabled(&self, rule: &str, default_on: bool) -> bool {
        if let Some(&v) = self.rules.get(rule) {
            return v;
        }
        if let Some((prefix, _)) = rule.split_once('.') {
            if let Some(&v) = self.rules.get(prefix) {
                return v;
            }
        }
        default_on
    }

    pub fn dir() -> String {
        if let Ok(d) = std::env::var("BALLE_HOME") {
            let trimmed = d.trim_end_matches('/');
            if !trimmed.is_empty() {
                return trimmed.to_string();
            }
        }
        expand("~/.balle")
    }

    pub fn file() -> String {
        format!("{}/directive.json", Self::dir())
    }

    pub fn load() -> Self {
        let raw = match fs::read_to_string(Self::file()) {
            Ok(s) => s,
            Err(_) => return Self::default(),
        };
        let j = match Json::parse(&raw) {
            Ok(j) => j,
            Err(_) => return Self::default(),
        };
        Self::from_json(&j)
    }

    pub fn save(&self) -> Result<(), String> {
        let dir = Self::dir();
        fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        let tmp = format!("{}/directive.json.tmp.{}", dir, std::process::id());
        let body = self.to_json().to_string_pretty();
        fs::write(&tmp, body).map_err(|e| e.to_string())?;
        fs::rename(&tmp, Self::file()).map_err(|e| e.to_string())?;
        Ok(())
    }

    pub fn to_json(&self) -> Json {
        let mut rules_obj = Json::obj();
        for (k, v) in &self.rules {
            rules_obj.insert(k.clone(), *v);
        }
        let mut j = Json::obj()
            .with("analyst", self.analyst.clone())
            .with("contextFiles", self.context_files.clone())
            .with("dupeMinMB", self.dupe_min_mb)
            .with("floorGB", self.floor_gb)
            .with("holdHours", self.hold_hours)
            .with("onboarded", self.onboarded)
            .with("protect", self.protect.clone())
            .with("quietHours", self.quiet_hours)
            .with("roots", self.roots.clone())
            .with("rules", rules_obj)
            .with(
                "sessionStores",
                self.session_stores
                    .iter()
                    .map(SessionStore::to_json)
                    .collect::<Vec<_>>(),
            )
            .with("staleDays", self.stale_days)
            .with("staleMinGB", self.stale_min_gb)
            .with("theme", self.theme.clone())
            .with(
                "versionStores",
                self.version_stores
                    .iter()
                    .map(VersionStore::to_json)
                    .collect::<Vec<_>>(),
            );
        if let Some(ref m) = self.analyst_model {
            j.insert("analystModel", m.clone());
        }
        j
    }

    pub fn from_json(j: &Json) -> Self {
        let mut d = Self::default();
        if let Some(v) = j.get("quietHours").and_then(|x| x.as_f64()) {
            d.quiet_hours = v;
        }
        if let Some(v) = j.get("floorGB").and_then(|x| x.as_f64()) {
            d.floor_gb = v;
        }
        if let Some(v) = j.get("holdHours").and_then(|x| x.as_f64()) {
            d.hold_hours = v;
        }
        if let Some(arr) = j.get("roots").and_then(|x| x.as_array()) {
            d.roots = arr.iter().filter_map(|x| x.as_str().map(String::from)).collect();
        }
        if let Some(arr) = j.get("protect").and_then(|x| x.as_array()) {
            d.protect = arr.iter().filter_map(|x| x.as_str().map(String::from)).collect();
        }
        if let Some(obj) = j.get("rules").and_then(|x| x.as_object()) {
            for (k, v) in obj {
                if let Some(b) = v.as_bool() {
                    d.rules.insert(k.clone(), b);
                }
            }
        }
        if let Some(arr) = j.get("versionStores").and_then(|x| x.as_array()) {
            d.version_stores = arr.iter().filter_map(VersionStore::from_json).collect();
        }
        if let Some(arr) = j.get("sessionStores").and_then(|x| x.as_array()) {
            d.session_stores = arr.iter().filter_map(SessionStore::from_json).collect();
        }
        if let Some(v) = j.get("staleDays").and_then(|x| x.as_f64()) {
            d.stale_days = v;
        }
        if let Some(v) = j.get("staleMinGB").and_then(|x| x.as_f64()) {
            d.stale_min_gb = v;
        }
        if let Some(v) = j.get("dupeMinMB").and_then(|x| x.as_f64()) {
            d.dupe_min_mb = v;
        }
        if let Some(v) = j.get("analyst").and_then(|x| x.as_str()) {
            d.analyst = v.to_string();
        }
        if let Some(v) = j.get("analystModel").and_then(|x| x.as_str()) {
            if !v.is_empty() {
                d.analyst_model = Some(v.to_string());
            }
        }
        if let Some(v) = j.get("onboarded").and_then(|x| x.as_bool()) {
            d.onboarded = v;
        }
        if let Some(v) = j.get("theme").and_then(|x| x.as_str()) {
            d.theme = v.to_string();
        }
        if let Some(arr) = j.get("contextFiles").and_then(|x| x.as_array()) {
            d.context_files = arr.iter().filter_map(|x| x.as_str().map(String::from)).collect();
        }
        d
    }
}
