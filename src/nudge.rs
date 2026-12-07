use std::fs;

use crate::directive::Directive;
use crate::fs::DiskStatus;
use crate::json::{format_iso8601, parse_iso8601, Json};
use crate::ledger::Forecast;
use crate::model::Candidate;
use crate::scanner::fmt_bytes;

pub struct NudgeMessage {
    pub title: String,
    pub body: String,
    pub crisis: bool,
}

pub struct Nudge;

impl Nudge {
    pub const PILE_BYTES: i64 = 10_000_000_000;

    fn file() -> String {
        format!("{}/nudge.json", Directive::dir())
    }

    fn load() -> Option<(f64, i64)> {
        let raw = fs::read_to_string(Self::file()).ok()?;
        let j = Json::parse(&raw).ok()?;
        let at = parse_iso8601(j.get("at")?.as_str()?)?;
        let ready = j.get("ready")?.as_i64()?;
        Some((at, ready))
    }

    pub fn check(
        disk: DiskStatus,
        forecast: Option<Forecast>,
        ready: &[Candidate],
        directive: &Directive,
        now: f64,
    ) -> Option<NudgeMessage> {
        let ready_b: i64 = ready.iter().map(|c| c.bytes).sum();
        let last = Self::load();
        let since = last.map(|(at, _)| now - at).unwrap_or(f64::INFINITY);
        let hours_left = forecast.and_then(|f| f.hours_to_full);
        let crisis = (disk.free as f64) / 1e9 < directive.floor_gb
            || hours_left.unwrap_or(f64::INFINITY) < 12.0;
        let pile = ready_b >= Self::PILE_BYTES
            && (since > 20.0 * 3600.0
                || ready_b > last.map(|(_, r)| r).unwrap_or(0) + 5_000_000_000);
        if !((crisis && since > 2.0 * 3600.0) || pile) {
            return None;
        }

        let mut title = format!("{} free", fmt_bytes(disk.free));
        if let Some(h) = hours_left {
            if h < 48.0 {
                title.push_str(&format!(" · full in ~{}h", h as i64));
            }
        }
        let Some(top) = ready.iter().max_by_key(|c| c.bytes) else {
            return Some(NudgeMessage {
                title,
                body: "Disk is getting full, and nothing your agents left is safe to clean yet."
                    .to_string(),
                crisis,
            });
        };
        if ready_b <= 0 {
            return Some(NudgeMessage {
                title,
                body: "Disk is getting full, and nothing your agents left is safe to clean yet."
                    .to_string(),
                crisis,
            });
        }
        let n = ready.len();
        let body = format!(
            "{} your agents left behind is ready to clean ({} item{}). Biggest: {}, {}. {}",
            fmt_bytes(ready_b),
            n,
            if n == 1 { "" } else { "s" },
            top.title,
            fmt_bytes(top.bytes),
            top.why
        );
        Some(NudgeMessage {
            title,
            body,
            crisis,
        })
    }

    pub fn sent(ready: i64, now: f64) {
        let _ = fs::create_dir_all(Directive::dir());
        let j = Json::obj()
            .with("at", format_iso8601(now))
            .with("ready", ready);
        let _ = fs::write(Self::file(), j.to_string_compact());
    }
}
