use std::io::{self, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use balle_core::sys::{
    self, is_tty_stdin, is_tty_stdout, Termios, ECHO, ICANON, STDIN_FILENO, TCSANOW, VMIN, VTIME,
};

use crate::cli::theme::Theme;

static SAVED_TERMIOS: Mutex<Option<Termios>> = Mutex::new(None);

pub fn install_sigint_handler() {
    extern "C" fn on_sigint(_: i32) {
        if let Ok(guard) = SAVED_TERMIOS.try_lock() {
            if let Some(ref t) = *guard {
                unsafe {
                    sys::tcsetattr(STDIN_FILENO, TCSANOW, t);
                }
                let _ = io::stdout().write_all(b"\x1b[0m\x1b[?7h\x1b[?1049l");
            }
        }
        let _ = io::stdout().write_all(b"\r\x1b[J\x1b[?25h\n");
        let _ = io::stdout().flush();
        std::process::exit(130);
    }
    unsafe {
        sys::signal(sys::SIGINT, on_sigint);
    }
}

pub fn set_saved_termios(t: Option<Termios>) {
    if let Ok(mut g) = SAVED_TERMIOS.lock() {
        *g = t;
    }
}

pub struct T;

impl T {
    pub fn tty() -> bool {
        is_tty_stdout()
    }

    pub fn color() -> bool {
        Self::tty() && std::env::var_os("NO_COLOR").is_none()
    }

    pub fn c(code: &str, s: &str) -> String {
        if Self::color() {
            format!("\x1b[{}m{}\x1b[0m", code, s)
        } else {
            s.to_string()
        }
    }

    pub fn bold(s: &str) -> String {
        Self::c("1", s)
    }
    pub fn dim(s: &str) -> String {
        Self::c("2", s)
    }
    pub fn rust(s: &str) -> String {
        Self::c(&format!("38;5;{}", Theme::code(0)), s)
    }
    pub fn sand(s: &str) -> String {
        Self::c(&format!("38;5;{}", Theme::code(1)), s)
    }
    pub fn green(s: &str) -> String {
        Self::c(&format!("38;5;{}", Theme::code(2)), s)
    }
    pub fn yellow(s: &str) -> String {
        Self::c(&format!("38;5;{}", Theme::code(3)), s)
    }
    pub fn red(s: &str) -> String {
        Self::c(&format!("38;5;{}", Theme::code(4)), s)
    }
    pub fn blue(s: &str) -> String {
        Self::c(&format!("38;5;{}", Theme::code(5)), s)
    }
    pub fn plant(s: &str) -> String {
        Self::c(&format!("38;5;{}", Theme::code(6)), s)
    }

    pub fn width() -> usize {
        if let Some((cols, _)) = sys::term_size() {
            if cols > 20 {
                return (cols - 1).min(110);
            }
        }
        80
    }

    pub fn write(s: &str) {
        let mut out = io::stdout();
        let _ = out.write_all(s.as_bytes());
        let _ = out.flush();
    }

    pub fn clear_line() {
        if Self::tty() {
            Self::write("\r\x1b[2K");
        }
    }

    pub fn hide_cursor() {
        if Self::tty() {
            Self::write("\x1b[?25l");
        }
    }

    pub fn show_cursor() {
        if Self::tty() {
            Self::write("\x1b[?25h");
        }
    }

    pub fn ask(prompt: &str) -> String {
        Self::write(prompt);
        let mut line = String::new();
        let _ = io::stdin().read_line(&mut line);
        line.trim().to_lowercase()
    }
}

pub fn vis(s: &str) -> usize {
    let mut n = 0usize;
    let mut esc = false;
    for ch in s.chars() {
        if esc {
            if ch == 'm' {
                esc = false;
            }
            continue;
        }
        if ch == '\x1b' {
            esc = true;
            continue;
        }
        n += 1;
    }
    n
}

pub fn plain(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut esc = false;
    for ch in s.chars() {
        if esc {
            if ch == 'm' {
                esc = false;
            }
            continue;
        }
        if ch == '\x1b' {
            esc = true;
            continue;
        }
        out.push(ch);
    }
    out
}

pub fn pad(s: &str, w: usize, right: bool) -> String {
    let v = vis(s);
    let spaces = " ".repeat(w.saturating_sub(v));
    if right {
        format!("{}{}", spaces, s)
    } else {
        format!("{}{}", s, spaces)
    }
}

pub fn short(s: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    let chars: Vec<char> = s.chars().collect();
    if chars.len() <= max_chars {
        s.to_string()
    } else {
        let prefix: String = chars[..max_chars - 1].iter().collect();
        format!("{}…", prefix)
    }
}

pub fn wrap(s: &str, w: usize) -> Vec<String> {
    let mut lines = Vec::new();
    let mut cur = String::new();
    for word in s.split_whitespace() {
        let cur_len = cur.chars().count();
        let word_len = word.chars().count();
        if !cur.is_empty() && cur_len + word_len + 1 > w {
            lines.push(cur);
            cur = String::new();
        }
        if !cur.is_empty() {
            cur.push(' ');
        }
        cur.push_str(word);
    }
    if !cur.is_empty() {
        lines.push(cur);
    }
    lines
}

pub fn para<F: Fn(&str) -> String>(prefix: &str, text: &str, style: F) {
    let ind = " ".repeat(vis(prefix));
    let w = T::width().saturating_sub(vis(prefix)).max(20);
    for (i, line) in wrap(text, w).into_iter().enumerate() {
        println!("{}{}", if i == 0 { prefix } else { &ind }, style(&line));
    }
}

// MARK: - Spinner

struct SpinnerInner {
    msg: String,
    log: Vec<String>,
    drawn: usize,
    frame_idx: usize,
}

pub struct Spinner {
    inner: Arc<Mutex<SpinnerInner>>,
    running: Arc<AtomicBool>,
    handle: Option<thread::JoinHandle<()>>,
}

impl Default for Spinner {
    fn default() -> Self {
        Self::new()
    }
}

impl Spinner {
    const FRAMES: [&'static str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];

    pub fn new() -> Self {
        Self {
            inner: Arc::new(Mutex::new(SpinnerInner {
                msg: String::new(),
                log: Vec::new(),
                drawn: 0,
                frame_idx: 0,
            })),
            running: Arc::new(AtomicBool::new(false)),
            handle: None,
        }
    }

    pub fn start(&mut self, m: &str) {
        if !T::tty() {
            return;
        }
        {
            let mut st = self.inner.lock().unwrap();
            st.msg = m.to_string();
        }
        self.running.store(true, Ordering::SeqCst);
        T::hide_cursor();
        let inner = Arc::clone(&self.inner);
        let running = Arc::clone(&self.running);
        self.handle = Some(thread::spawn(move || {
            while running.load(Ordering::SeqCst) {
                {
                    let mut st = inner.lock().unwrap();
                    st.frame_idx = st.frame_idx.wrapping_add(1);
                    Self::draw_locked(&mut st);
                }
                thread::sleep(Duration::from_millis(100));
            }
        }));
    }

    fn draw_locked(st: &mut SpinnerInner) {
        let mut out = String::from("\r");
        if st.drawn > 1 {
            out.push_str(&format!("\x1b[{}A", st.drawn - 1));
        }
        let w = T::width().saturating_sub(6);
        let mut lines: Vec<String> = st
            .log
            .iter()
            .map(|l| format!("    {}", T::dim(&short(l, w.saturating_sub(2)))))
            .collect();
        let frame = Self::FRAMES[st.frame_idx % Self::FRAMES.len()];
        let msg_part = if vis(&st.msg) <= w {
            st.msg.clone()
        } else {
            short(&plain(&st.msg), w)
        };
        lines.push(format!("  {} {}", T::rust(frame), msg_part));
        while lines.len() < st.drawn {
            lines.insert(0, String::new());
        }
        let body = lines
            .iter()
            .map(|l| format!("\x1b[2K{}", l))
            .collect::<Vec<_>>()
            .join("\n");
        out.push_str(&body);
        st.drawn = lines.len();
        T::write(&out);
    }

    pub fn update(&self, m: &str) {
        if let Ok(mut st) = self.inner.lock() {
            st.msg = m.to_string();
        }
    }

    pub fn event(&self, m: &str) {
        if !T::tty() {
            println!("{}", m);
            return;
        }
        let mut st = self.inner.lock().unwrap();
        let mut out = String::from("\r");
        if st.drawn > 1 {
            out.push_str(&format!("\x1b[{}A", st.drawn - 1));
        }
        out.push_str(&format!("\x1b[J{}\n", m));
        T::write(&out);
        st.drawn = 0;
        Self::draw_locked(&mut st);
    }

    pub fn stop(&mut self) {
        if !T::tty() {
            return;
        }
        self.running.store(false, Ordering::SeqCst);
        if let Some(h) = self.handle.take() {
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
}

// MARK: - Arrow-key picker

pub fn choose(title: &str, options: &[(&str, &str)], start: usize) -> usize {
    if !T::tty() || !is_tty_stdin() || options.is_empty() {
        return start.min(options.len().saturating_sub(1));
    }
    let mut old = Termios::default();
    unsafe {
        sys::tcgetattr(STDIN_FILENO, &mut old);
    }
    set_saved_termios(Some(old));
    let mut raw = old;
    raw.c_lflag &= !(ICANON | ECHO);
    raw.c_cc[VMIN] = 1;
    raw.c_cc[VTIME] = 0;
    unsafe {
        sys::tcsetattr(STDIN_FILENO, TCSANOW, &raw);
    }
    T::hide_cursor();

    let mut i = start.min(options.len() - 1);
    let draw = |sel: usize, first: bool| {
        if !first {
            T::write(&format!("\x1b[{}A", options.len()));
        }
        for (k, (label, hint)) in options.iter().enumerate() {
            T::clear_line();
            let on = k == sel;
            let mark = if on { T::rust("❯ ") } else { "  ".to_string() };
            let text = if on { T::bold(label) } else { T::dim(label) };
            let hint_s = if hint.is_empty() {
                String::new()
            } else {
                T::dim(hint)
            };
            T::write(&format!("    {}{}{}\n", mark, pad(&text, 18, false), hint_s));
        }
    };

    T::write(&format!("\n  {}\n", T::bold(title)));
    draw(i, true);

    loop {
        let mut b = 0u8;
        let n = unsafe { sys::read(STDIN_FILENO, &mut b as *mut u8, 1) };
        if n != 1 {
            break;
        }
        match b {
            13 | 10 => {
                T::write(&format!("\x1b[{}A", options.len() + 1));
                for _ in 0..=options.len() {
                    T::clear_line();
                    T::write("\n");
                }
                T::write(&format!("\x1b[{}A", options.len() + 1));
                T::clear_line();
                T::write(&format!(
                    "  {}  {}\n",
                    T::bold(title),
                    T::rust(options[i].0)
                ));
                break;
            }
            3 => {
                unsafe {
                    sys::tcsetattr(STDIN_FILENO, TCSANOW, &old);
                }
                set_saved_termios(None);
                T::show_cursor();
                println!();
                std::process::exit(130);
            }
            27 => {
                let mut seq = [0u8; 2];
                if unsafe { sys::read(STDIN_FILENO, seq.as_mut_ptr(), 2) } == 2 && seq[0] == 91 {
                    match seq[1] {
                        66 => i = (i + 1).min(options.len() - 1),
                        65 => i = i.saturating_sub(1),
                        _ => continue,
                    }
                } else {
                    continue;
                }
            }
            b'j' | 66 => i = (i + 1).min(options.len() - 1),
            b'k' | 65 => i = i.saturating_sub(1),
            _ => continue,
        }
        draw(i, false);
    }

    unsafe {
        sys::tcsetattr(STDIN_FILENO, TCSANOW, &old);
    }
    set_saved_termios(None);
    T::show_cursor();
    i
}

// MARK: - Full-screen alternate buffer helper

pub struct Screen;

impl Screen {
    pub fn height() -> usize {
        if let Some((_, rows)) = sys::term_size() {
            if rows > 5 {
                return rows;
            }
        }
        24
    }

    pub fn enter() {
        T::write("\x1b[?1049h\x1b[?25l");
    }

    pub fn leave() {
        T::write("\x1b[?25h\x1b[?1049l");
    }

    pub fn paint(lines: &[String], footer: &[String]) {
        let room = Self::height().saturating_sub(footer.len() + 1);
        let mut body: Vec<String> = lines.to_vec();
        if body.len() > room && room > 0 {
            body.truncate(room - 1);
            body.push(T::dim("  … (more than fits, make the window taller)"));
        }
        while body.len() < room {
            body.push(String::new());
        }
        let w = T::width();
        for l in &mut body {
            if vis(l) > w {
                *l = short(&plain(l), w);
            }
        }
        body.push(String::new());
        body.extend_from_slice(footer);
        let rendered = body
            .iter()
            .map(|l| format!("\x1b[2K{}", l))
            .collect::<Vec<_>>()
            .join("\n");
        T::write(&format!("\x1b[H{}", rendered));
    }

    pub fn with_keys<F: FnMut(&mut dyn FnMut() -> String)>(mut body: F) {
        let mut old = Termios::default();
        unsafe {
            sys::tcgetattr(STDIN_FILENO, &mut old);
        }
        set_saved_termios(Some(old));
        let mut raw = old;
        raw.c_lflag &= !(ICANON | ECHO);
        raw.c_cc[VMIN] = 1;
        raw.c_cc[VTIME] = 0;
        unsafe {
            sys::tcsetattr(STDIN_FILENO, TCSANOW, &raw);
        }

        let mut read_key = || -> String {
            let mut b = 0u8;
            if unsafe { sys::read(STDIN_FILENO, &mut b as *mut u8, 1) } != 1 {
                return "q".to_string();
            }
            if b == 27 {
                // Non-blocking peek for escape sequence so bare ESC returns immediately!
                let mut nb = raw;
                nb.c_cc[VMIN] = 0;
                nb.c_cc[VTIME] = 1; // 100ms
                unsafe {
                    sys::tcsetattr(STDIN_FILENO, TCSANOW, &nb);
                }
                let mut seq = [0u8; 2];
                let got = unsafe { sys::read(STDIN_FILENO, seq.as_mut_ptr(), 2) };
                unsafe {
                    sys::tcsetattr(STDIN_FILENO, TCSANOW, &raw);
                }
                if got == 2 && seq[0] == 91 {
                    match seq[1] {
                        67 => return "right".to_string(),
                        68 => return "left".to_string(),
                        65 => return "up".to_string(),
                        66 => return "down".to_string(),
                        _ => {}
                    }
                }
                return "esc".to_string();
            }
            if b == 3 {
                return "ctrl-c".to_string();
            }
            if b == 13 || b == 10 {
                return "enter".to_string();
            }
            if b == 32 {
                return "space".to_string();
            }
            (b as char).to_string()
        };

        body(&mut read_key);

        unsafe {
            sys::tcsetattr(STDIN_FILENO, TCSANOW, &old);
        }
        set_saved_termios(None);
    }
}
