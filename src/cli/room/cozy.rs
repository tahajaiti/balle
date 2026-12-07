use std::collections::HashMap;
use std::ffi::CString;
use std::fmt::Write as _;
use std::fs;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use balle_core::agents::{Footprint, Footprints};
use balle_core::directive::Directive;
use balle_core::fs::{expand, is_dir, system_tmp_roots, DiskStatus};
use balle_core::json::now_secs;
use balle_core::model::Agent;
use balle_core::scanner::{fmt_bytes, LastScan, Scanner};
use balle_core::sys::{
    self, format_local_hhmm, is_tty_stdin, local_time, Termios, ECHO, ICANON, STDIN_FILENO,
    TCSANOW, VMIN, VTIME,
};

use crate::cli::review::review;
use crate::cli::room::painter::Painter;
use crate::cli::room::raster::{clamp01, V3};
use crate::cli::room::room::Room;
use crate::cli::term::{set_saved_termios, Screen, T};
use crate::cli::theme::{Theme, ALL_THEMES};
use crate::{fail, Args};

#[derive(Clone)]
struct Hit {
    path: String,
    bytes: i64,
    created: bool,
}

// MARK: - Live File Watcher (Linux inotify, fallback lightweight polling elsewhere)

struct AgentWatcher {
    stop_flag: Arc<AtomicBool>,
    handle: Option<thread::JoinHandle<()>>,
}

impl AgentWatcher {
    fn new() -> Self {
        Self {
            stop_flag: Arc::new(AtomicBool::new(false)),
            handle: None,
        }
    }

    fn watch<F>(&mut self, paths: Vec<String>, on_hit: F)
    where
        F: Fn(Vec<Hit>) + Send + 'static,
    {
        self.stop();
        let roots: Vec<String> = paths.into_iter().filter(|p| is_dir(p)).collect();
        if roots.is_empty() {
            return;
        }
        let flag = Arc::new(AtomicBool::new(false));
        self.stop_flag = Arc::clone(&flag);

        #[cfg(target_os = "linux")]
        {
            self.handle = Some(thread::spawn(move || {
                use balle_core::sys::inotify::*;
                let fd = unsafe { inotify_init1(IN_NONBLOCK | IN_CLOEXEC) };
                if fd < 0 {
                    return;
                }
                let mut wd_to_dir: HashMap<i32, String> = HashMap::new();
                const SKIP_DIRS: &[&str] = &[
                    "node_modules",
                    "target",
                    ".venv",
                    "venv",
                    "__pycache__",
                    ".build",
                ];

                let add_recursive =
                    |root: &str, max_depth: usize, map: &mut HashMap<i32, String>| {
                        let mut stack = vec![(root.to_string(), 0usize)];
                        while let Some((dir, depth)) = stack.pop() {
                            if map.len() >= 4096 {
                                break;
                            }
                            if let Ok(cstr) = CString::new(dir.as_str()) {
                                let wd = unsafe {
                                    inotify_add_watch(
                                        fd,
                                        cstr.as_ptr(),
                                        IN_CREATE | IN_MODIFY | IN_MOVED_TO,
                                    )
                                };
                                if wd >= 0 {
                                    map.insert(wd, dir.clone());
                                }
                            }
                            if depth >= max_depth {
                                continue;
                            }
                            let Ok(rd) = fs::read_dir(&dir) else { continue };
                            for e in rd.flatten() {
                                let name = e.file_name();
                                let ns = name.to_string_lossy();
                                if SKIP_DIRS.contains(&ns.as_ref()) {
                                    continue;
                                }
                                let p = e.path();
                                if fs::symlink_metadata(&p)
                                    .map(|m| m.file_type().is_dir())
                                    .unwrap_or(false)
                                {
                                    stack.push((p.to_string_lossy().into_owned(), depth + 1));
                                }
                            }
                        }
                    };

                for r in &roots {
                    let depth = if r.starts_with("/tmp") { 2 } else { 3 };
                    add_recursive(r, depth, &mut wd_to_dir);
                }

                let mut buf = [0u8; 16384];
                while !flag.load(Ordering::Relaxed) {
                    let n = unsafe { sys::read(fd, buf.as_mut_ptr(), buf.len()) };
                    if n <= 0 {
                        thread::sleep(Duration::from_millis(120));
                        continue;
                    }
                    let n = n as usize;
                    let mut pos = 0usize;
                    let mut hits = Vec::new();
                    while pos + 16 <= n {
                        let wd = i32::from_ne_bytes(buf[pos..pos + 4].try_into().unwrap());
                        let mask = u32::from_ne_bytes(buf[pos + 4..pos + 8].try_into().unwrap());
                        let len =
                            u32::from_ne_bytes(buf[pos + 12..pos + 16].try_into().unwrap()) as usize;
                        let name_start = pos + 16;
                        let name_end = (name_start + len).min(n);
                        pos = name_end;

                        if let Some(dir) = wd_to_dir.get(&wd).cloned() {
                            let name_slice = &buf[name_start..name_end];
                            let nul = name_slice
                                .iter()
                                .position(|&b| b == 0)
                                .unwrap_or(name_slice.len());
                            if nul == 0 {
                                continue;
                            }
                            let fname = String::from_utf8_lossy(&name_slice[..nul]);
                            let full = format!("{}/{}", dir.trim_end_matches('/'), fname);
                            if (mask & IN_ISDIR) != 0 {
                                if (mask & (IN_CREATE | IN_MOVED_TO)) != 0 && wd_to_dir.len() < 4096
                                {
                                    add_recursive(&full, 1, &mut wd_to_dir);
                                }
                            } else {
                                let size = fs::symlink_metadata(&full)
                                    .map(|m| m.len() as i64)
                                    .unwrap_or(0);
                                hits.push(Hit {
                                    path: full,
                                    bytes: size,
                                    created: (mask & (IN_CREATE | IN_MOVED_TO)) != 0,
                                });
                            }
                        }
                    }
                    if !hits.is_empty() {
                        on_hit(hits);
                    }
                }
                unsafe {
                    close(fd);
                }
            }));
        }

        #[cfg(not(target_os = "linux"))]
        {
            self.handle = Some(thread::spawn(move || {
                let mut known: HashMap<String, i64> = HashMap::new();
                let mut first = true;
                while !flag.load(Ordering::Relaxed) {
                    let mut hits = Vec::new();
                    for r in &roots {
                        let mut stack = vec![(r.clone(), 0usize)];
                        while let Some((dir, depth)) = stack.pop() {
                            let Ok(rd) = fs::read_dir(&dir) else { continue };
                            for e in rd.flatten() {
                                let p = e.path();
                                let Ok(m) = fs::symlink_metadata(&p) else {
                                    continue;
                                };
                                let ps = p.to_string_lossy().into_owned();
                                if m.file_type().is_dir() {
                                    if depth < 2 {
                                        stack.push((ps, depth + 1));
                                    }
                                } else {
                                    let sz = m.len() as i64;
                                    let prev = known.insert(ps.clone(), sz);
                                    if !first && prev != Some(sz) {
                                        hits.push(Hit {
                                            path: ps,
                                            bytes: sz,
                                            created: prev.is_none(),
                                        });
                                    }
                                }
                            }
                        }
                    }
                    first = false;
                    if !hits.is_empty() {
                        on_hit(hits);
                    }
                    thread::sleep(Duration::from_millis(800));
                }
            }));
        }
    }

    fn stop(&mut self) {
        self.stop_flag.store(true, Ordering::Relaxed);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

impl Drop for AgentWatcher {
    fn drop(&mut self) {
        self.stop();
    }
}

fn full_term_size() -> (usize, usize) {
    sys::term_size().unwrap_or((100, 30))
}

pub fn cozy_snapshot(a: &Args) {
    let cols = a
        .opts
        .get("--cols")
        .and_then(|s| s.parse::<usize>().ok())
        .unwrap_or(160);
    let rows = a
        .opts
        .get("--rows")
        .and_then(|s| s.parse::<usize>().ok())
        .unwrap_or(48);
    let mut room = Room::new(cols, rows);
    let gb = a
        .opts
        .get("--gb")
        .and_then(|s| s.parse::<f64>().ok())
        .unwrap_or(19.8);
    room.set_ready((gb * 1e9) as i64);
    room.free = 3_800_000_000;
    room.written.insert(Agent::Claude, 1_200_000_000);
    room.written.insert(Agent::Codex, 310_000_000);
    room.written.insert(Agent::Gemini, 180_000_000);
    room.night = !a.opts.contains_key("--day") && !a.has(&["--day"]);
    room.theme = a
        .opts
        .get("--theme")
        .cloned()
        .unwrap_or_else(Theme::name);
    room.agents_quiet = a.opts.get("--act").map(|s| s.as_str()) == Some("nap");

    let secs = a
        .opts
        .get("--at")
        .and_then(|s| s.parse::<f32>().ok())
        .unwrap_or(6.0);
    let mut t = 0.0f32;
    let mut k = 0usize;
    let sizes = [2_000i64, 400_000, 2_000, 8_000_000, 900, 30_000, 200_000_000, 5_000];
    let agents = [Agent::Claude, Agent::Codex, Agent::Gemini];
    while t < secs {
        if k % 4 == 0 {
            room.spawn(agents[(k / 4) % agents.len()], sizes[(k / 4) % 8]);
        }
        if t > 0.5 {
            if let Some(act) = a.opts.get("--act") {
                if k % 30 == 0 {
                    room.force(act);
                }
            }
        }
        room.step(1.0 / 30.0);
        t += 1.0 / 30.0;
        k += 1;
    }
    room.render();

    if a.has(&["--bench"]) {
        let mut p = Painter::new();
        p.reset(cols, rows);
        let t0 = Instant::now();
        for frame in 0..200 {
            if frame % 3 == 0 {
                room.spawn(Agent::Codex, 50_000);
            }
            room.step(1.0 / 20.0);
            room.render();
            p.paint(&room.glyphs, &room.fg, &room.bg);
        }
        eprintln!(
            "{:.1} ms/frame",
            t0.elapsed().as_secs_f64() * 1000.0 / 200.0
        );
        return;
    }

    let hex = |v: V3| -> String {
        format!(
            "#{:02x}{:02x}{:02x}",
            (clamp01(v.x) * 255.0) as u8,
            (clamp01(v.y) * 255.0) as u8,
            (clamp01(v.z) * 255.0) as u8
        )
    };
    let use_256 = a.has(&["--256"]);
    let mut html = String::with_capacity(cols * rows * 64);
    html.push_str(
        "<html><head><meta charset='utf-8'><title>balle · cozy</title></head><body style='margin:0;background:#000'><pre style='font:13px/15px JetBrains Mono,Menlo,monospace;margin:0'>",
    );
    for r in 0..rows {
        for c in 0..cols {
            let i = r * cols + c;
            let ch = char::from_u32(room.glyphs[i]).unwrap_or(' ');
            let fg_col = if use_256 {
                Painter::as256(room.fg[i])
            } else {
                room.fg[i]
            };
            let bg_col = if use_256 {
                Painter::as256(room.bg[i])
            } else {
                room.bg[i]
            };
            let _ = write!(
                html,
                "<span style='color:{};background:{}'>",
                hex(fg_col),
                hex(bg_col)
            );
            match ch {
                '<' => html.push_str("&lt;"),
                '>' => html.push_str("&gt;"),
                '&' => html.push_str("&amp;"),
                other => html.push(other),
            }
            html.push_str("</span>");
        }
        html.push('\n');
    }
    html.push_str("</pre></body></html>");
    if let Some(out_path) = a.opts.get("--snapshot") {
        let _ = fs::write(out_path, html);
    }
}

struct CozyShared {
    footprint: Option<Footprint>,
    pending: Vec<(Agent, i64)>,
    ticker: Vec<String>,
    written: HashMap<Agent, i64>,
    seen: HashMap<String, i64>,
    ready: i64,
    scanning: bool,
    last_hit: Instant,
}

fn infer_agent(fp: Option<&Footprint>, p: &str, primary_tmp: &str) -> Agent {
    if let Some(f) = fp {
        if let Some(a) = f.agent_for(p) {
            if a.is_coding_agent() {
                return a;
            }
        }
    }
    if p.contains("/.gemini/antigravity/") {
        Agent::Antigravity
    } else if p.contains("/.gemini/") {
        Agent::Gemini
    } else if p.contains("/opencode/") {
        Agent::OpenCode
    } else if p.contains("/.codex/") || p.contains("/codex") {
        Agent::Codex
    } else if p.contains("/.claude/") || p.contains("/claude-") || p.contains("/.local/share/claude")
    {
        Agent::Claude
    } else if p.starts_with(&format!("{}/tmp.", primary_tmp)) || p.contains("/.git/") {
        Agent::Codex
    } else {
        Agent::Unknown
    }
}

pub fn cmd_cozy(a: &Args) {
    if a.opts.contains_key("--snapshot") {
        cozy_snapshot(a);
        return;
    }
    if !T::tty() || !is_tty_stdin() {
        fail("balle cozy needs a terminal");
    }

    let tmp_roots = system_tmp_roots();
    let primary_tmp = tmp_roots
        .first()
        .cloned()
        .unwrap_or_else(|| "/tmp".to_string());

    let initial_ready: i64 = LastScan::load()
        .into_iter()
        .filter(|c| c.cleared())
        .map(|c| c.bytes)
        .sum();

    let shared = Arc::new(Mutex::new(CozyShared {
        footprint: None,
        pending: Vec::new(),
        ticker: Vec::new(),
        written: HashMap::new(),
        seen: HashMap::new(),
        ready: initial_ready,
        scanning: false,
        last_hit: Instant::now(),
    }));

    let make_hit_handler = |shared: Arc<Mutex<CozyShared>>, ptmp: String| {
        move |hits: Vec<Hit>| {
            let dir_home = Directive::dir();
            let mut st = shared.lock().unwrap();
            let mut biggest: Option<(String, i64)> = None;
            for h in hits.into_iter().take(400) {
                if h.path.starts_with(&dir_home) {
                    continue;
                }
                let ag = infer_agent(st.footprint.as_ref(), &h.path, &ptmp);
                let before = st.seen.get(&h.path).copied();
                let added = match before {
                    Some(prev) => (h.bytes - prev).max(0),
                    None => {
                        if h.created {
                            h.bytes
                        } else {
                            0
                        }
                    }
                };
                st.seen.insert(h.path.clone(), h.bytes);
                if st.seen.len() > 50_000 {
                    st.seen.clear();
                }
                st.pending.push((ag, added));
                *st.written.entry(ag).or_insert(0) += added;
                if added > biggest.as_ref().map(|x| x.1).unwrap_or(0) {
                    biggest = Some((h.path, added));
                }
            }
            st.last_hit = Instant::now();
            if st.pending.len() > 200 {
                let drop_n = st.pending.len() - 200;
                st.pending.drain(0..drop_n);
            }
            if let Some((bpath, badded)) = biggest {
                if badded > 50_000_000 {
                    let ag = infer_agent(st.footprint.as_ref(), &bpath, &ptmp);
                    let fname = Path::new(&bpath)
                        .file_name()
                        .map(|s| s.to_string_lossy().into_owned())
                        .unwrap_or(bpath);
                    st.ticker.push(format!(
                        "{}  {} wrote {} to {}",
                        format_local_hhmm(now_secs()),
                        if ag == Agent::Unknown {
                            "agent"
                        } else {
                            ag.label()
                        },
                        fmt_bytes(badded),
                        fname
                    ));
                    if st.ticker.len() > 2 {
                        st.ticker.remove(0);
                    }
                }
            }
        }
    };

    let mut base_roots: Vec<String> = Footprint::HOMES
        .iter()
        .map(|(h, _)| expand(h))
        .collect();
    base_roots.extend(tmp_roots);
    base_roots.sort();
    base_roots.dedup();

    let mut watcher = AgentWatcher::new();
    watcher.watch(
        base_roots.clone(),
        make_hit_handler(Arc::clone(&shared), primary_tmp.clone()),
    );

    // Discover deep workspaces in background
    let (ws_tx, ws_rx) = std::sync::mpsc::channel::<Vec<String>>();
    {
        let shared_bg = Arc::clone(&shared);
        thread::spawn(move || {
            let fp = Footprints::discover(60.0, 10.0, &Directive::load());
            let ws_paths: Vec<String> = fp.deep_workspaces().iter().map(|w| w.path.clone()).collect();
            shared_bg.lock().unwrap().footprint = Some(fp);
            let _ = ws_tx.send(ws_paths);
        });
    }

    let mut size = full_term_size();
    let mut room = Room::new(size.0, size.1);
    let mut painter = Painter::new();
    room.set_ready(initial_ready);
    room.theme = Theme::name();

    Screen::enter();
    T::hide_cursor();
    let mut old = Termios::default();
    unsafe {
        sys::tcgetattr(STDIN_FILENO, &mut old);
    }
    set_saved_termios(Some(old));
    let mut raw = old;
    raw.c_lflag &= !(ICANON | ECHO);
    raw.c_cc[VMIN] = 0;
    raw.c_cc[VTIME] = 0;
    unsafe {
        sys::tcsetattr(STDIN_FILENO, TCSANOW, &raw);
    }
    painter.reset(room.cols, room.rows);

    let mut last_free = (Instant::now(), DiskStatus::current().free);
    let mut rate = 0.0f64;
    let mut last_frame = Instant::now();
    let mut last_scan_check: Option<Instant> = None;

    loop {
        if let Ok(extra_ws) = ws_rx.try_recv() {
            let mut all_roots = base_roots.clone();
            all_roots.extend(extra_ws);
            watcher.watch(
                all_roots,
                make_hit_handler(Arc::clone(&shared), primary_tmp.clone()),
            );
        }

        let mut b = 0u8;
        if unsafe { sys::read(STDIN_FILENO, &mut b as *mut u8, 1) } == 1 {
            match b {
                b'q' | b'Q' | 27 => break,
                b'r' | b'R' => {
                    watcher.stop();
                    unsafe {
                        sys::tcsetattr(STDIN_FILENO, TCSANOW, &old);
                    }
                    T::show_cursor();
                    Screen::leave();
                    review(LastScan::load());
                    println!("{}", T::dim("  back to cozy in a sec…"));
                    thread::sleep(Duration::from_secs(1));
                    Screen::enter();
                    T::hide_cursor();
                    unsafe {
                        sys::tcsetattr(STDIN_FILENO, TCSANOW, &raw);
                    }
                    let mut all_roots = base_roots.clone();
                    if let Some(ref fp) = shared.lock().unwrap().footprint {
                        all_roots.extend(fp.deep_workspaces().iter().map(|w| w.path.clone()));
                    }
                    watcher.watch(
                        all_roots,
                        make_hit_handler(Arc::clone(&shared), primary_tmp.clone()),
                    );
                    let refreshed: i64 = LastScan::load()
                        .into_iter()
                        .filter(|c| c.cleared())
                        .map(|c| c.bytes)
                        .sum();
                    shared.lock().unwrap().ready = refreshed;
                    painter.reset(room.cols, room.rows);
                }
                b't' | b'T' => {
                    let names: Vec<&str> = ALL_THEMES.iter().map(|t| t.name).collect();
                    let cur = Theme::name();
                    let next = names
                        [(names.iter().position(|&n| n == cur).unwrap_or(0) + 1) % names.len()];
                    Theme::set_saved(next);
                    let mut d = Directive::load();
                    d.theme = next.to_string();
                    let _ = d.save();
                    room.theme = next.to_string();
                    room.say(&format!("ooh, {}.", next), 3.0);
                }
                b's' | b'S' => {
                    room.scan_now();
                    last_scan_check = None;
                }
                _ => {}
            }
        }

        let now_size = full_term_size();
        if now_size != size {
            size = now_size;
            let cur_theme = room.theme.clone();
            room = Room::new(size.0, size.1);
            room.theme = cur_theme;
            painter.reset(room.cols, room.rows);
        }

        let dt = last_frame.elapsed().as_secs_f32().min(0.1);
        last_frame = Instant::now();

        let need_scan_check = last_scan_check
            .map(|t| t.elapsed() > Duration::from_secs(900))
            .unwrap_or(true);
        if need_scan_check && !shared.lock().unwrap().scanning {
            last_scan_check = Some(Instant::now());
            if LastScan::age().unwrap_or(9999.0) > 900.0 {
                shared.lock().unwrap().scanning = true;
                let shared_bg = Arc::clone(&shared);
                thread::spawn(move || {
                    let (r, _) =
                        Scanner::rules(false, None, &Directive::load(), Box::new(|_| {}));
                    let b: i64 = r.candidates.iter().map(|c| c.bytes).sum();
                    let mut st = shared_bg.lock().unwrap();
                    st.ready = b;
                    st.scanning = false;
                });
            } else {
                let b: i64 = LastScan::load()
                    .into_iter()
                    .filter(|c| c.cleared())
                    .map(|c| c.bytes)
                    .sum();
                shared.lock().unwrap().ready = b;
            }
        }

        if last_free.0.elapsed() >= Duration::from_secs(2) {
            let f = DiskStatus::current().free;
            let elapsed = last_free.0.elapsed().as_secs_f64().max(0.1);
            rate = 0.7 * rate + 0.3 * ((last_free.1 - f) as f64 / elapsed);
            last_free = (Instant::now(), f);
        }

        let ready_now;
        {
            let mut st = shared.lock().unwrap();
            let take_n = 2.min(st.pending.len());
            let drops: Vec<(Agent, i64)> = st.pending.drain(0..take_n).collect();
            room.written = st.written.clone();
            room.ticker = st.ticker.clone();
            room.scanning = st.scanning;
            room.agents_quiet = st.last_hit.elapsed() > Duration::from_secs(600);
            ready_now = st.ready;
            drop(st);
            for (ag, bytes) in drops {
                room.spawn(ag, bytes);
            }
        }

        if room.ready() != ready_now {
            room.set_ready(ready_now);
        }
        room.free = last_free.1;
        room.rate = rate;
        let (_, _, _, hour, _) = local_time(now_secs() as i64);
        room.night = !(7..19).contains(&hour);

        let frame_start = Instant::now();
        room.step(dt);
        room.render();
        painter.paint(&room.glyphs, &room.fg, &room.bg);
        let spent = frame_start.elapsed().as_secs_f64();
        let sleep_secs = (1.0 / 20.0 - spent).max(0.01);
        thread::sleep(Duration::from_secs_f64(sleep_secs));
    }

    watcher.stop();
    unsafe {
        sys::tcsetattr(STDIN_FILENO, TCSANOW, &old);
    }
    set_saved_termios(None);
    T::show_cursor();
    Screen::leave();
}
