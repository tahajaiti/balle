use std::sync::{Mutex, OnceLock};

use balle_core::directive::Directive;
use balle_core::fs::{run, which};
use balle_core::mascot::Face;
use balle_core::sys::is_tty_stdin;

use crate::cli::art::Art;
use crate::cli::term::{pad, Screen, T};
use crate::Args;

pub struct ThemeSpec {
    pub name: &'static str,
    pub blurb: &'static str,
    pub dark: [u8; 7],
    pub light: [u8; 7],
}

pub const ALL_THEMES: [ThemeSpec; 5] = [
    ThemeSpec {
        name: "standard",
        blurb: "warm orange, the default",
        dark: [172, 180, 108, 179, 167, 110, 71],
        light: [166, 137, 28, 136, 160, 25, 22],
    },
    ThemeSpec {
        name: "noir",
        blurb: "black and white",
        dark: [255, 250, 252, 248, 231, 245, 250],
        light: [232, 238, 236, 240, 16, 242, 238],
    },
    ThemeSpec {
        name: "cyberpunk",
        blurb: "neon magenta and cyan",
        dark: [201, 51, 48, 226, 197, 45, 87],
        light: [127, 30, 29, 136, 161, 25, 30],
    },
    ThemeSpec {
        name: "martian",
        blurb: "rust, red and brown",
        dark: [202, 180, 179, 214, 160, 137, 173],
        light: [130, 94, 94, 130, 88, 95, 131],
    },
    ThemeSpec {
        name: "contrast",
        blurb: "high contrast",
        dark: [226, 231, 46, 226, 196, 51, 46],
        light: [16, 16, 22, 130, 124, 19, 22],
    },
];

static OVERRIDE: Mutex<Option<String>> = Mutex::new(None);
static SAVED: OnceLock<Mutex<String>> = OnceLock::new();
static IS_DARK: OnceLock<bool> = OnceLock::new();

pub struct Theme;

impl Theme {
    fn saved_mutex() -> &'static Mutex<String> {
        SAVED.get_or_init(|| Mutex::new(Directive::load().theme))
    }

    pub fn name() -> String {
        if let Some(ref o) = *OVERRIDE.lock().unwrap() {
            return o.clone();
        }
        Self::saved_mutex().lock().unwrap().clone()
    }

    pub fn set_saved(n: &str) {
        *Self::saved_mutex().lock().unwrap() = n.to_string();
    }

    pub fn set_override(n: Option<String>) {
        *OVERRIDE.lock().unwrap() = n;
    }

    pub fn dark() -> bool {
        *IS_DARK.get_or_init(|| {
            if let Ok(fgbg) = std::env::var("COLORFGBG") {
                if let Some(last) = fgbg.split(';').next_back() {
                    if let Ok(n) = last.parse::<i32>() {
                        return n < 7 || n == 8;
                    }
                }
            }
            if let Ok(m) = std::env::var("BALLE_APPEARANCE") {
                return m.to_lowercase() != "light";
            }
            #[cfg(target_os = "macos")]
            {
                return run("defaults", &["read", "-g", "AppleInterfaceStyle"], None, 2.0)
                    .contains("Dark");
            }
            #[cfg(not(target_os = "macos"))]
            {
                if which("gsettings").is_some() {
                    let s = run(
                        "gsettings",
                        &["get", "org.gnome.desktop.interface", "color-scheme"],
                        None,
                        1.5,
                    )
                    .to_lowercase();
                    if s.contains("prefer-light") {
                        return false;
                    }
                    if s.contains("prefer-dark") {
                        return true;
                    }
                }
                // Linux terminals are predominantly dark unless COLORFGBG/gsettings indicates light
                true
            }
        })
    }

    pub fn code(role: usize) -> u8 {
        let cur = Self::name();
        let spec = ALL_THEMES
            .iter()
            .find(|t| t.name == cur)
            .unwrap_or(&ALL_THEMES[0]);
        if Self::dark() {
            spec.dark[role]
        } else {
            spec.light[role]
        }
    }
}

pub fn cmd_theme(a: &Args) {
    let names: Vec<&str> = ALL_THEMES.iter().map(|t| t.name).collect();
    if let Some(want) = a.pos.first() {
        if !names.contains(&want.as_str()) {
            crate::fail(&format!("themes: {}", names.join(", ")));
        }
        let mut d = Directive::load();
        d.theme = want.clone();
        let _ = d.save();
        Theme::set_saved(want);
        println!("  {}theme {}", T::rust("▣ "), T::bold(want));
        return;
    }
    if !T::tty() || !is_tty_stdin() {
        println!(
            "  current: {}  ·  options: {}",
            Theme::name(),
            names.join(", ")
        );
        return;
    }

    let mut i = names
        .iter()
        .position(|&n| n == Theme::name())
        .unwrap_or(0);
    let mut drawn = 0usize;

    let draw = |idx: usize, drawn: &mut usize| {
        Theme::set_override(Some(names[idx].to_string()));
        let mut left = Vec::new();
        for (k, spec) in ALL_THEMES.iter().enumerate() {
            let row = if k == idx {
                format!(
                    "{}{}{}",
                    T::rust("❯ "),
                    T::bold(&pad(spec.name, 11, false)),
                    T::dim(spec.blurb)
                )
            } else {
                format!("  {}", T::dim(&pad(spec.name, 11, false)))
            };
            left.push(row);
        }
        let art = Art::big(Face::Happy, balle_core::mascot::Pose::Normal);
        let sample = vec![
            format!("{}{}all clear", T::bold("balle"), T::dim(" · ")),
            format!(
                "{}{}{}",
                T::green("✓ "),
                T::bold("11.9 GB"),
                T::dim("  safe to delete")
            ),
            format!(
                "{}{}{}",
                T::yellow("? "),
                T::bold("1.4 GB"),
                T::dim("  needs your ok")
            ),
            format!(
                "{}{}  {}",
                T::rust("▣ "),
                T::sand("~/projects/agent-run"),
                T::blue("codex")
            ),
            format!("{}{}", T::red("✗ "), T::dim("held back")),
        ];
        let right: Vec<String> = Art::beside(&art, &sample, 14, 0)
            .split('\n')
            .map(String::from)
            .collect();
        let mut lines = vec![
            format!(
                "{}{}",
                T::bold("theme"),
                T::dim(&format!(
                    "  ↑ ↓ to try, enter to keep, q to cancel  ·  {} mode",
                    if Theme::dark() { "dark" } else { "light" }
                ))
            ),
            String::new(),
        ];
        lines.extend(left);
        lines.push(String::new());
        lines.extend(right);

        let mut out = String::from("\r");
        if *drawn > 1 {
            out.push_str(&format!("\x1b[{}A", *drawn - 1));
        }
        out.push_str(
            &lines
                .iter()
                .map(|l| format!("\x1b[2K  {}", l))
                .collect::<Vec<_>>()
                .join("\n"),
        );
        *drawn = lines.len();
        T::write(&out);
    };

    println!();
    T::hide_cursor();
    let mut result: Option<String> = None;
    Screen::with_keys(|key| {
        draw(i, &mut drawn);
        loop {
            match key().as_str() {
                "down" | "j" => i = (i + 1) % names.len(),
                "up" | "k" => i = (i + names.len() - 1) % names.len(),
                "enter" => {
                    result = Some(names[i].to_string());
                    break;
                }
                "q" | "esc" | "ctrl-c" => break,
                _ => continue,
            }
            draw(i, &mut drawn);
        }
    });
    T::write("\n");
    T::show_cursor();
    Theme::set_override(None);
    if let Some(r) = result {
        let mut d = Directive::load();
        d.theme = r.clone();
        let _ = d.save();
        Theme::set_saved(&r);
        println!("\n  {}theme {}\n", T::rust("▣ "), T::bold(&r));
    } else {
        println!("{}\n", T::dim(&format!("\n  kept {}", Theme::name())));
    }
}
