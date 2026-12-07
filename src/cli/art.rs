use balle_core::compactor::Outcome;
use balle_core::fs::DiskStatus;
use balle_core::mascot::{Face, Mascot, Pose, Rgb};
use balle_core::model::Tier;

use crate::cli::term::{pad, Spinner, T};
use crate::cli::theme::Theme;

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Mood {
    Sunny,
    Fine,
    Worried,
    Panic,
}

impl Mood {
    pub fn of(d: DiskStatus, floor_gb: f64) -> Self {
        let free = d.free as f64 / 1e9;
        if free < floor_gb / 4.0 || d.fraction() > 0.98 {
            Mood::Panic
        } else if free < floor_gb || d.fraction() > 0.92 {
            Mood::Worried
        } else if d.fraction() > 0.80 {
            Mood::Fine
        } else {
            Mood::Sunny
        }
    }

    pub fn line(&self) -> &'static str {
        match self {
            Mood::Sunny => "all clear. lots of room.",
            Mood::Fine => "tidy enough. watching.",
            Mood::Worried => "getting cramped in here.",
            Mood::Panic => "disk nearly full! clean up!",
        }
    }
}

pub struct Art;

impl Art {
    pub fn beside(art: &[String], text: &[String], width: usize, top: usize) -> String {
        let n = art.len().max(text.len() + top);
        (0..n)
            .map(|i| {
                let a = art.get(i).map(|s| s.as_str()).unwrap_or("");
                let t = if i >= top && i - top < text.len() {
                    text[i - top].as_str()
                } else {
                    ""
                };
                format!("{} {}", pad(a, width, false), t)
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    pub fn gauge(d: DiskStatus, width: usize) -> String {
        let filled = ((d.fraction() * width as f64).round() as usize).min(width);
        let filled_str = "█".repeat(filled);
        let colored = if d.fraction() > 0.95 {
            T::red(&filled_str)
        } else if d.fraction() > 0.85 {
            T::yellow(&filled_str)
        } else {
            T::green(&filled_str)
        };
        format!("{}{}", colored, T::dim(&"░".repeat(width - filled)))
    }

    pub fn bar(part: i64, whole: i64, width: usize) -> String {
        if whole <= 0 || part <= 0 {
            return String::new();
        }
        let f = ((part as f64 / whole as f64) * width as f64).min(width as f64);
        let full = f as usize;
        let eighths = ["", "▏", "▎", "▍", "▌", "▋", "▊", "▉"];
        let rem_idx = (((f - full as f64) * 8.0) as usize).min(7);
        let rem = if full >= width { "" } else { eighths[rem_idx] };
        T::rust(&format!("{}{}", "█".repeat(full), rem))
    }

    pub fn sparkline(v: &[f64]) -> String {
        if v.is_empty() {
            return String::new();
        }
        let lo = v.iter().copied().fold(f64::INFINITY, f64::min);
        let hi = v.iter().copied().fold(f64::NEG_INFINITY, f64::max);
        if (hi - lo).abs() < 1e-9 {
            return "▄".repeat(v.len());
        }
        let ticks = ['▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'];
        v.iter()
            .map(|&x| {
                let idx = (((x - lo) / (hi - lo) * 7.0) as usize).min(7);
                ticks[idx]
            })
            .collect()
    }

    pub fn tier_badge(t: Tier) -> &'static str {
        match t {
            Tier::Lossless => "lossless",
            Tier::Regenerable => "regen",
            Tier::Orphan => "orphan",
            Tier::Judgment => "judgment",
        }
    }

    pub fn tier(t: Tier) -> String {
        let s = pad(Self::tier_badge(t), 8, false);
        match t {
            Tier::Lossless => T::plant(&s),
            Tier::Regenerable => T::green(&s),
            Tier::Orphan => T::sand(&s),
            Tier::Judgment => T::yellow(&s),
        }
    }

    pub fn chug<F: FnOnce() -> Outcome>(label: &str, work: F) -> Outcome {
        let mut sp = Spinner::new();
        sp.start(&format!("cleaning {}", label));
        let res = work();
        sp.stop();
        res
    }

    pub fn big(face: Face, pose: Pose) -> Vec<String> {
        let px = Mascot::pixels(face, &Theme::name(), pose);
        let ct = std::env::var("COLORTERM").unwrap_or_default().to_lowercase();
        let truecolor = ct == "truecolor" || ct == "24bit";

        let idx = |c: Rgb| -> usize {
            let levels: [u8; 6] = [0, 95, 135, 175, 215, 255];
            let r_pos = levels.iter().position(|&x| x == c.r);
            let g_pos = levels.iter().position(|&x| x == c.g);
            let b_pos = levels.iter().position(|&x| x == c.b);
            if let (Some(r), Some(g), Some(b)) = (r_pos, g_pos, b_pos) {
                if !(c.r == c.g && c.g == c.b && !levels.contains(&c.r)) {
                    return 16 + 36 * r + 6 * g + b;
                }
            }
            let v = c.r as i32;
            (232 + ((v - 8) / 10).clamp(0, 23)) as usize
        };

        let fg = |c: Rgb| -> String {
            if truecolor {
                format!("38;2;{};{};{}", c.r, c.g, c.b)
            } else {
                format!("38;5;{}", idx(c))
            }
        };
        let bg = |c: Rgb| -> String {
            if truecolor {
                format!("48;2;{};{};{}", c.r, c.g, c.b)
            } else {
                format!("48;5;{}", idx(c))
            }
        };

        let mut out = Vec::new();
        let mut y = 0;
        while y < px.len() {
            let mut line = String::new();
            for x in 0..px[y].len() {
                let top = px[y][x];
                let bot = if y + 1 < px.len() { px[y + 1][x] } else { None };
                match (top, bot) {
                    (None, None) => line.push(' '),
                    (Some(t), None) => {
                        if T::color() {
                            line.push_str(&T::c(&fg(t), "▀"));
                        } else {
                            line.push('▀');
                        }
                    }
                    (None, Some(b)) => {
                        if T::color() {
                            line.push_str(&T::c(&fg(b), "▄"));
                        } else {
                            line.push('▄');
                        }
                    }
                    (Some(t), Some(b)) => {
                        if T::color() {
                            line.push_str(&T::c(&format!("{};{}", fg(t), bg(b)), "▀"));
                        } else {
                            line.push('█');
                        }
                    }
                }
            }
            out.push(format!("  {}", line));
            y += 2;
        }
        out
    }
}
