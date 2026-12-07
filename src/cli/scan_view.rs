use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use balle_core::fs::home;
use balle_core::mascot::{Face, Pose};
use balle_core::model::ScanResult;
use balle_core::scanner::fmt_bytes;

use crate::cli::art::Art;
use crate::cli::term::{pad, short, T};

#[derive(Copy, Clone, PartialEq, Eq)]
enum Phase {
    Rules,
    Engine,
    Done,
}

struct ScanViewInner {
    tick: usize,
    drawn: usize,
    t0: Instant,
    who: Option<String>,
    phase: Phase,
    rule: String,
    rules_line: String,
    steps: usize,
    say: String,
    actions: Vec<String>,
}

#[derive(Clone)]
pub struct ScanView {
    inner: Arc<Mutex<ScanViewInner>>,
    running: Arc<AtomicBool>,
    handle: Arc<Mutex<Option<thread::JoinHandle<()>>>>,
}

impl ScanView {
    pub fn new(engine: Option<String>) -> Self {
        Self {
            inner: Arc::new(Mutex::new(ScanViewInner {
                tick: 0,
                drawn: 0,
                t0: Instant::now(),
                who: engine,
                phase: Phase::Rules,
                rule: "finding agent workspaces".to_string(),
                rules_line: String::new(),
                steps: 0,
                say: String::new(),
                actions: Vec::new(),
            })),
            running: Arc::new(AtomicBool::new(false)),
            handle: Arc::new(Mutex::new(None)),
        }
    }

    pub fn start(&self) {
        if !T::tty() {
            return;
        }
        self.running.store(true, Ordering::SeqCst);
        T::hide_cursor();
        let inner = Arc::clone(&self.inner);
        let running = Arc::clone(&self.running);
        let h = thread::spawn(move || {
            while running.load(Ordering::SeqCst) {
                {
                    let mut st = inner.lock().unwrap();
                    st.tick = st.tick.wrapping_add(1);
                    Self::draw_locked(&mut st);
                }
                thread::sleep(Duration::from_millis(100));
            }
        });
        *self.handle.lock().unwrap() = Some(h);
    }

    pub fn progress(&self, s: &str) {
        let mut st = self.inner.lock().unwrap();
        if st.phase == Phase::Rules {
            st.rule = s.to_string();
        }
    }

    pub fn rules_done(&self, r: &ScanResult) {
        let ready: i64 = r.candidates.iter().map(|c| c.bytes).sum();
        let n = r.candidates.len() + r.held_back.len();
        let mut st = self.inner.lock().unwrap();
        st.rules_line = format!(
            "{} agent workspaces · {} leads · {} looks ready",
            r.workspaces,
            n,
            fmt_bytes(ready)
        );
        st.phase = if st.who.is_none() {
            Phase::Done
        } else {
            Phase::Engine
        };
    }

    pub fn activity(&self, s: &str) {
        let mut st = self.inner.lock().unwrap();
        if let Some(rest) = s.strip_prefix("say:") {
            st.say = rest.to_string();
            return;
        }
        st.steps += 1;
        st.actions.push(humanize(s));
        if st.actions.len() > 2 {
            st.actions.remove(0);
        }
    }

    pub fn stop(&self) {
        if !T::tty() {
            return;
        }
        self.running.store(false, Ordering::SeqCst);
        if let Some(h) = self.handle.lock().unwrap().take() {
            let _ = h.join();
        }
        let mut st = self.inner.lock().unwrap();
        let mut out = String::from("\r");
        if st.drawn > 1 {
            out.push_str(&format!("\x1b[{}A", st.drawn - 1));
        }
        out.push_str("\x1b[J");
        T::write(&out);
        st.drawn = 0;
        drop(st);
        T::show_cursor();
    }

    fn draw_locked(st: &mut ScanViewInner) {
        const SPINS: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];
        let spin = SPINS[st.tick % 10];
        let secs = st.t0.elapsed().as_secs();
        let w = T::width().saturating_sub(20);
        let fit = |s: &str| short(s, w.saturating_sub(4).max(10));

        let mut text = vec![format!(
            "{}{}",
            T::bold("scanning"),
            T::dim(&format!("  {}:{:02}", secs / 60, secs % 60))
        )];
        if st.phase == Phase::Rules {
            text.push(format!("{} {}", T::rust(spin), fit(&st.rule)));
        } else {
            text.push(format!("{}{}", T::green("✓ "), T::dim(&fit(&st.rules_line))));
        }
        if let Some(ref who) = st.who {
            match st.phase {
                Phase::Rules => text.push(T::dim(&format!("· {} investigates next", who))),
                Phase::Engine => {
                    text.push(format!(
                        "{} {} is investigating{}",
                        T::rust(spin),
                        who,
                        T::dim(&format!(" · step {}", st.steps))
                    ));
                    if !st.say.is_empty() {
                        text.push(format!("{}{}", T::sand("  ❝ "), T::sand(&fit(&st.say))));
                    }
                    for a in &st.actions {
                        text.push(T::dim(&format!("  ↳ {}", fit(a))));
                    }
                }
                Phase::Done => {}
            }
        }
        let art = Art::big(Face::Happy, Pose::Normal);
        let n = art.len().max(text.len()).max(st.drawn);
        let mut lines = Vec::with_capacity(n);
        for i in 0..n {
            let a = art.get(i).map(|s| s.as_str()).unwrap_or("");
            let t = text.get(i).map(|s| s.as_str()).unwrap_or("");
            lines.push(format!("{} {}", pad(a, 14, false), t));
        }
        let mut out = String::from("\r");
        if st.drawn > 1 {
            out.push_str(&format!("\x1b[{}A", st.drawn - 1));
        }
        out.push_str(
            &lines
                .iter()
                .map(|l| format!("\x1b[2K{}", l))
                .collect::<Vec<_>>()
                .join("\n"),
        );
        st.drawn = lines.len();
        T::write(&out);
    }
}

pub fn humanize(raw: &str) -> String {
    let mut s = raw.replace('\n', " ");
    if let Ok(tmp) = std::env::var("TMPDIR") {
        let trimmed = tmp.trim_matches('/');
        if !trimmed.is_empty() {
            s = s
                .replace(&format!("/private/{}", trimmed), "$TMPDIR")
                .replace(&format!("/{}", trimmed), "$TMPDIR");
        }
    }
    s = s
        .replace(&home(), "~")
        .replace("/private/tmp", "/tmp");

    let mut place = String::new();
    if let Some(rest) = s.strip_prefix("cd ") {
        if let Some(idx) = rest.find(" && ") {
            place = rest[..idx].trim_matches(['\'', '"']).to_string();
            s = rest[idx + 4..].to_string();
        }
    }
    let words: Vec<&str> = s.split_whitespace().collect();
    let Some(&verb) = words.first() else {
        return s;
    };
    let path = words
        .iter()
        .skip(1)
        .find(|w| w.starts_with('/') || w.starts_with('~') || w.starts_with("$TMPDIR"))
        .map(|w| w.trim_matches(['\'', '"']).to_string())
        .unwrap_or_else(|| place.clone());
    let at = if path.is_empty() {
        String::new()
    } else {
        format!(" {}", path)
    };
    match verb {
        "find" | "ls" | "du" | "stat" | "Glob" => format!("looking around{}", at),
        "cat" | "head" | "tail" | "wc" | "file" | "Read" => format!("reading{}", at),
        "grep" | "rg" | "Grep" => format!("searching{}", at),
        "lsof" => format!("checking nothing is open{}", at),
        "ps" | "pgrep" => "checking running processes".to_string(),
        "git" => {
            let sub = words
                .iter()
                .skip(1)
                .find(|w| !w.starts_with('-') && !w.starts_with('/') && !w.starts_with('~'))
                .copied()
                .unwrap_or("");
            let repo = words
                .iter()
                .position(|&w| w == "-C")
                .and_then(|i| words.get(i + 1).copied())
                .map(String::from)
                .unwrap_or(place);
            if repo.is_empty() {
                format!("git {}", sub)
            } else {
                format!("git {} in {}", sub, repo)
            }
        }
        "balle" => format!(
            "asking balle {}",
            words.iter().skip(1).take(2).copied().collect::<Vec<_>>().join(" ")
        ),
        _ => {
            if raw.starts_with('/') || raw.starts_with('~') {
                format!("reading {}", s)
            } else {
                words.into_iter().take(5).collect::<Vec<_>>().join(" ")
            }
        }
    }
}
