use std::fmt::Write as _;

use crate::cli::room::raster::{clamp01, V3};
use crate::cli::term::T;

pub struct Painter {
    cols: usize,
    rows: usize,
    prev_g: Vec<u32>,
    prev_f: Vec<u32>,
    prev_b: Vec<u32>,
    pub truecolor: bool,
}

impl Default for Painter {
    fn default() -> Self {
        Self::new()
    }
}

impl Painter {
    pub fn new() -> Self {
        let ct = std::env::var("COLORTERM")
            .unwrap_or_default()
            .to_lowercase();
        let prog = std::env::var("TERM_PROGRAM").unwrap_or_default();
        let term = std::env::var("TERM").unwrap_or_default();
        let truecolor = ct.contains("truecolor")
            || ct.contains("24bit")
            || [
                "iTerm.app",
                "WezTerm",
                "ghostty",
                "vscode",
                "Hyper",
                "Tabby",
                "WarpTerminal",
                "Alacritty",
            ]
            .contains(&prog.as_str())
            || term.contains("kitty")
            || term.contains("ghostty")
            || term.contains("alacritty");
        Self {
            cols: 0,
            rows: 0,
            prev_g: Vec::new(),
            prev_f: Vec::new(),
            prev_b: Vec::new(),
            truecolor,
        }
    }

    pub fn reset(&mut self, cols: usize, rows: usize) {
        self.cols = cols;
        self.rows = rows;
        let n = cols * rows;
        self.prev_g = vec![u32::MAX; n];
        self.prev_f = vec![u32::MAX; n];
        self.prev_b = vec![u32::MAX; n];
        T::write("\x1b[0m\x1b[2J");
    }

    #[inline(always)]
    fn pack(c: V3) -> u32 {
        let r = (clamp01(c.x) * 31.0) as u32;
        let g = (clamp01(c.y) * 31.0) as u32;
        let b = (clamp01(c.z) * 31.0) as u32;
        (r << 10) | (g << 5) | b
    }

    fn write_sgr(&self, out: &mut String, v: u32, is_bg: bool) {
        let r = ((v >> 10) & 31) as i32 * 255 / 31;
        let g = ((v >> 5) & 31) as i32 * 255 / 31;
        let b = (v & 31) as i32 * 255 / 31;
        let prefix = if is_bg { 48 } else { 38 };
        if self.truecolor {
            let _ = write!(out, "\x1b[{};2;{};{};{}m", prefix, r, g, b);
        } else {
            let _ = write!(out, "\x1b[{};5;{}m", prefix, Self::xterm256(r, g, b));
        }
    }

    pub fn as256(c: V3) -> V3 {
        let r = (clamp01(c.x) * 255.0) as i32;
        let g = (clamp01(c.y) * 255.0) as i32;
        let b = (clamp01(c.z) * 255.0) as i32;
        let i = Self::xterm256(r, g, b);
        if i >= 232 {
            let v = (8 + (i - 232) * 10) as f32 / 255.0;
            return V3::new(v, v, v);
        }
        let steps: [f32; 6] = [0.0, 95.0, 135.0, 175.0, 215.0, 255.0];
        let k = i - 16;
        V3::new(steps[k / 36], steps[(k / 6) % 6], steps[k % 6]) / 255.0
    }

    fn xterm256(r: i32, g: i32, b: i32) -> usize {
        let steps = [0, 95, 135, 175, 215, 255];
        let idx = |v: i32| -> usize {
            let mut best = 0;
            for (k, &s) in steps.iter().enumerate() {
                if (s - v).abs() < (steps[best] - v).abs() {
                    best = k;
                }
            }
            best
        };
        let (ri, gi, bi) = (idx(r), idx(g), idx(b));
        let cube = 16 + 36 * ri + 6 * gi + bi;
        let cd = (steps[ri] - r).pow(2) + (steps[gi] - g).pow(2) + (steps[bi] - b).pow(2);
        let avg = (r + g + b) / 3;
        let gi2 = ((avg - 8) / 10).clamp(0, 23);
        let gv = 8 + gi2 * 10;
        let gd = (gv - r).pow(2) + (gv - g).pow(2) + (gv - b).pow(2);
        if gd < cd {
            (232 + gi2) as usize
        } else {
            cube
        }
    }

    pub fn paint(&mut self, glyphs: &[u32], fg: &[V3], bg: &[V3]) {
        let n = self.cols * self.rows;
        let mut out = String::with_capacity(n * 4);
        out.push_str("\x1b[?7l");
        let mut pen_f = u32::MAX;
        let mut pen_b = u32::MAX;
        let mut cursor: isize = -1;

        for i in 0..n {
            let g = glyphs[i];
            let f = Self::pack(fg[i]);
            let b = Self::pack(bg[i]);
            let f_eff = if g == 32 { self.prev_f[i] } else { f };
            if g == self.prev_g[i] && f_eff == self.prev_f[i] && b == self.prev_b[i] {
                continue;
            }
            if cursor != i as isize {
                let _ = write!(out, "\x1b[{};{}H", i / self.cols + 1, i % self.cols + 1);
            }
            if b != pen_b {
                self.write_sgr(&mut out, b, true);
                pen_b = b;
            }
            if g != 32 && f != pen_f {
                self.write_sgr(&mut out, f, false);
                pen_f = f;
            }
            out.push(char::from_u32(g).unwrap_or(' '));
            self.prev_g[i] = g;
            self.prev_f[i] = f_eff;
            self.prev_b[i] = b;
            cursor = if i % self.cols == self.cols - 1 {
                -1
            } else {
                (i + 1) as isize
            };
        }
        out.push_str("\x1b[0m\x1b[?7h");
        T::write(&out);
    }
}
