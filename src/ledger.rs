use std::collections::HashMap;
use std::fs::{self, OpenOptions};
use std::io::Write;

use crate::directive::Directive;
use crate::fs::DiskStatus;
use crate::json::{format_iso8601, now_secs, parse_iso8601, Json};
use crate::model::Agent;

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum EventKind {
    Sample,
    Approved,
    Declined,
    Compacted,
    Held,
    Rescued,
    Purged,
}

impl EventKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            EventKind::Sample => "sample",
            EventKind::Approved => "approved",
            EventKind::Declined => "declined",
            EventKind::Compacted => "compacted",
            EventKind::Held => "held",
            EventKind::Rescued => "rescued",
            EventKind::Purged => "purged",
        }
    }

    pub fn from_str(s: &str) -> Option<Self> {
        match s {
            "sample" => Some(EventKind::Sample),
            "approved" => Some(EventKind::Approved),
            "declined" => Some(EventKind::Declined),
            "compacted" => Some(EventKind::Compacted),
            "held" => Some(EventKind::Held),
            "rescued" => Some(EventKind::Rescued),
            "purged" => Some(EventKind::Purged),
            _ => None,
        }
    }
}

#[derive(Clone, Debug)]
pub struct Event {
    pub at: f64,
    pub kind: EventKind,
    pub rule: Option<String>,
    pub path: Option<String>,
    pub bytes: Option<i64>,
    pub free: Option<i64>,
    pub agent: Option<Agent>,
}

impl Event {
    pub fn new(kind: EventKind) -> Self {
        Self {
            at: now_secs(),
            kind,
            rule: None,
            path: None,
            bytes: None,
            free: None,
            agent: None,
        }
    }

    pub fn with_rule(mut self, r: impl Into<String>) -> Self {
        self.rule = Some(r.into());
        self
    }

    pub fn with_path(mut self, p: impl Into<String>) -> Self {
        self.path = Some(p.into());
        self
    }

    pub fn with_bytes(mut self, b: i64) -> Self {
        self.bytes = Some(b);
        self
    }

    pub fn with_free(mut self, f: i64) -> Self {
        self.free = Some(f);
        self
    }

    pub fn with_agent(mut self, a: Agent) -> Self {
        self.agent = Some(a);
        self
    }

    pub fn to_json(&self) -> Json {
        let mut j = Json::obj()
            .with("at", format_iso8601(self.at))
            .with("kind", self.kind.as_str());
        if let Some(ref r) = self.rule {
            j.insert("rule", r.clone());
        }
        if let Some(ref p) = self.path {
            j.insert("path", p.clone());
        }
        if let Some(b) = self.bytes {
            j.insert("bytes", b);
        }
        if let Some(f) = self.free {
            j.insert("free", f);
        }
        if let Some(a) = self.agent {
            j.insert("agent", a.as_str());
        }
        j
    }

    pub fn from_json(j: &Json) -> Option<Self> {
        Some(Self {
            at: parse_iso8601(j.get("at")?.as_str()?)?,
            kind: EventKind::from_str(j.get("kind")?.as_str()?)?,
            rule: j.get("rule").and_then(|x| x.as_str()).map(String::from),
            path: j.get("path").and_then(|x| x.as_str()).map(String::from),
            bytes: j.get("bytes").and_then(|x| x.as_i64()),
            free: j.get("free").and_then(|x| x.as_i64()),
            agent: j.get("agent").and_then(|x| x.as_str()).map(Agent::from_str),
        })
    }
}

pub struct Ledger;

impl Ledger {
    pub fn file() -> String {
        format!("{}/ledger.jsonl", Directive::dir())
    }

    pub fn append(e: Event) {
        let _ = fs::create_dir_all(Directive::dir());
        let mut line = e.to_json().to_string_compact();
        line.push('\n');
        if let Ok(mut f) = OpenOptions::new()
            .create(true)
            .append(true)
            .open(Self::file())
        {
            let _ = f.write_all(line.as_bytes());
        }
    }

    pub fn all() -> Vec<Event> {
        let content = match fs::read_to_string(Self::file()) {
            Ok(s) => s,
            Err(_) => return Vec::new(),
        };
        content
            .lines()
            .filter(|l| !l.trim().is_empty())
            .filter_map(|l| Json::parse(l).ok().and_then(|j| Event::from_json(&j)))
            .collect()
    }

    pub fn sample() -> DiskStatus {
        Self::sample_disk(DiskStatus::current())
    }

    pub fn sample_disk(disk: DiskStatus) -> DiskStatus {
        let events = Self::all();
        if let Some(last) = events.iter().rev().find(|e| e.kind == EventKind::Sample) {
            if now_secs() - last.at < 300.0 {
                return disk;
            }
        }
        Self::append(Event::new(EventKind::Sample).with_free(disk.free));
        disk
    }

    pub fn approvals() -> HashMap<String, (usize, usize, usize)> {
        let mut m: HashMap<String, (usize, usize, usize)> = HashMap::new();
        for e in Self::all() {
            let Some(r) = e.rule else { continue };
            let entry = m.entry(r).or_insert((0, 0, 0));
            match e.kind {
                EventKind::Approved => entry.0 += 1,
                EventKind::Declined => entry.1 += 1,
                EventKind::Rescued => entry.2 += 1,
                _ => {}
            }
        }
        m
    }
}

#[derive(Copy, Clone, Debug)]
pub struct Forecast {
    pub bytes_per_hour: f64,
    pub hours_to_full: Option<f64>,
    pub window: f64,
    pub samples: usize,
}

impl Forecast {
    pub fn per_day(&self) -> f64 {
        self.bytes_per_hour * 24.0
    }

    pub fn compute(now: DiskStatus) -> Option<Self> {
        Self::compute_from(&Ledger::all(), 12.0, now)
    }

    pub fn compute_from(events: &[Event], hours: f64, disk: DiskStatus) -> Option<Self> {
        let now = now_secs();
        let since = now - hours * 3600.0;
        let samples: Vec<&Event> = events
            .iter()
            .filter(|e| e.kind == EventKind::Sample && e.at >= since && e.free.is_some())
            .collect();
        if samples.len() < 2 {
            return None;
        }
        let first = samples[0];
        let span = (now - first.at) / 3600.0;
        if span < 0.5 {
            return None;
        }
        let freed: i64 = events
            .iter()
            .filter(|e| {
                matches!(e.kind, EventKind::Compacted | EventKind::Purged) && e.at >= first.at
            })
            .map(|e| e.bytes.unwrap_or(0).max(0))
            .sum();
        let consumed = (first.free.unwrap_or(disk.free) - disk.free + freed) as f64;
        let rate = (consumed / span).max(0.0);
        let ttf = if rate > 1.0 {
            Some(disk.free as f64 / rate)
        } else {
            None
        };
        Some(Self {
            bytes_per_hour: rate,
            hours_to_full: ttf,
            window: span,
            samples: samples.len(),
        })
    }

    pub fn to_json(&self) -> Json {
        let mut j = Json::obj()
            .with("bytesPerHour", self.bytes_per_hour)
            .with("window", self.window)
            .with("samples", self.samples);
        if let Some(h) = self.hours_to_full {
            j.insert("hoursToFull", h);
        }
        j
    }
}
