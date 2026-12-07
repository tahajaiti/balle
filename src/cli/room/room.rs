use std::collections::HashMap;

use balle_core::json::now_secs;
use balle_core::mascot::{Face, Mascot};
use balle_core::model::Agent;
use balle_core::scanner::fmt_bytes;
use balle_core::sys::format_local_12h;

use crate::cli::room::bot::{Act, Bot};
use crate::cli::room::raster::{
    clamp01, draw_box, hash01, mat, mix_v, norm, rgb, rim_glyph, smooth, vnoise, Box3, Camera,
    CellBuffer, Rng, V3, TAU,
};

struct Cube {
    p: V3,
    yaw: f32,
    col: V3,
    s: f32,
}

struct DropItem {
    p: V3,
    v: V3,
    col: V3,
    size: f32,
    spin: f32,
}

struct Mote {
    p: V3,
    ph: f32,
    sp: f32,
}

struct Puff {
    p: V3,
    v: V3,
    life: f32,
    g: u32,
    col: V3,
}

pub struct Room {
    pub cols: usize,
    pub rows: usize,
    pub buf: CellBuffer,
    pub cam: Camera,
    pub bot: Bot,
    pub t: f32,
    rng: Rng,

    ready_bytes: i64,
    pub free: i64,
    pub rate: f64,
    pub written: HashMap<Agent, i64>,
    pub ticker: Vec<String>,
    pub scanning: bool,
    pub night: bool,
    pub agents_quiet: bool,
    pub theme: String,

    cubes: Vec<Cube>,
    drops: Vec<DropItem>,
    last_drop: f32,
    motes: Vec<Mote>,
    puffs: Vec<Puff>,
    stars: Vec<(f32, f32, f32)>,

    plan: Vec<Act>,
    next_think: f32,
    bubble: String,
    bubble_left: f32,

    pub glyphs: Vec<u32>,
    pub fg: Vec<V3>,
    pub bg: Vec<V3>,
    glow_a: Vec<V3>,
    glow_b: Vec<V3>,
}

impl Room {
    const WALL_Z: f32 = -2.2;
    const WIN_X0: f32 = -2.55;
    const WIN_X1: f32 = -0.95;
    const WIN_Y0: f32 = 1.15;
    const WIN_Y1: f32 = 2.45;
    const LAMP: V3 = V3::new(0.35, 2.45, -1.05);
    const PILE_AT: V3 = V3::new(1.65, 0.0, -0.55);
    const FOCUS: V3 = V3::new(0.15, 0.85, 0.0);

    fn moon_dir() -> V3 {
        norm(V3::new(0.55, -0.62, 1.0), V3::new(0.0, -0.5, 1.0))
    }

    fn key_dir() -> V3 {
        norm(V3::new(-0.55, 0.35, 0.8), V3::new(0.0, 1.0, 0.0))
    }

    pub fn pipes() -> [(Agent, V3); 3] {
        [
            (Agent::Claude, V3::new(1.15, 2.25, -0.6)),
            (Agent::Codex, V3::new(1.65, 2.25, -0.6)),
            (Agent::Gemini, V3::new(2.15, 2.25, -0.6)),
        ]
    }

    pub fn agent_tint(ag: Agent) -> V3 {
        match ag {
            Agent::Claude => rgb(222.0, 120.0, 80.0),
            Agent::Codex => rgb(120.0, 170.0, 255.0),
            Agent::Gemini | Agent::Antigravity => rgb(110.0, 220.0, 185.0),
            Agent::OpenCode => rgb(205.0, 145.0, 250.0),
            _ => rgb(170.0, 170.0, 170.0),
        }
    }

    pub fn new(cols: usize, rows: usize) -> Self {
        let cols = cols.max(40);
        let rows = rows.max(16);
        let n = cols * rows;
        let mut rng = Rng::new(now_secs() as u64);
        let mut motes = Vec::with_capacity(70);
        for _ in 0..70 {
            motes.push(Mote {
                p: V3::new(
                    rng.range(-3.2, 3.2),
                    rng.range(0.1, 2.8),
                    rng.range(-2.0, 2.2),
                ),
                ph: rng.range(0.0, TAU),
                sp: rng.range(0.5, 1.6),
            });
        }
        let mut stars = Vec::with_capacity(26);
        for _ in 0..26 {
            stars.push((rng.uni(), rng.uni(), rng.range(0.0, TAU)));
        }
        let mut room = Self {
            cols,
            rows,
            buf: CellBuffer::new(cols, rows),
            cam: Camera::default(),
            bot: Bot::default(),
            t: 0.0,
            rng,
            ready_bytes: 0,
            free: 0,
            rate: 0.0,
            written: HashMap::new(),
            ticker: Vec::new(),
            scanning: false,
            night: true,
            agents_quiet: false,
            theme: "standard".to_string(),
            cubes: Vec::new(),
            drops: Vec::new(),
            last_drop: -1.0,
            motes,
            puffs: Vec::new(),
            stars,
            plan: Vec::new(),
            next_think: 2.0,
            bubble: String::new(),
            bubble_left: 0.0,
            glyphs: vec![32; n],
            fg: vec![V3::ZERO; n],
            bg: vec![V3::ZERO; n],
            glow_a: vec![V3::ZERO; n],
            glow_b: vec![V3::ZERO; n],
        };
        room.fit();
        room.say("hi. I'll keep an eye on things.", 5.0);
        room
    }

    fn fit(&mut self) {
        self.cam.aspect = 2.05;
        self.cam.pos = V3::new(0.0, 1.2, 5.0);
        self.cam.cx = self.cols as f32 / 2.0;
        self.cam.cy = self.rows as f32 * 0.5;
        let (want_hw, want_hh) = (3.1f32, 1.2f32);
        let d = self.cam.pos.z;
        let fx = (self.cols as f32 / 2.0) / (want_hw / d) / self.cam.aspect;
        let fy = (self.rows as f32 / 2.0) / (want_hh / d);
        self.cam.focal = fx.min(fy);
        self.cam.look_at(Self::FOCUS);
    }

    pub fn ready(&self) -> i64 {
        self.ready_bytes
    }

    pub fn set_ready(&mut self, b: i64) {
        self.ready_bytes = b;
        if Self::pile_for(b) != self.cubes.len() {
            self.build_pile();
        }
    }

    pub fn say(&mut self, s: &str, secs: f32) {
        self.bubble = s.to_string();
        self.bubble_left = secs;
    }

    pub fn spawn(&mut self, agent: Agent, bytes: i64) {
        if self.drops.len() >= 14 || self.t - self.last_drop <= 0.12 {
            return;
        }
        self.last_drop = self.t;
        let pipes = Self::pipes();
        let mapped = match agent {
            Agent::Antigravity => Agent::Gemini,
            Agent::OpenCode => Agent::Codex,
            other => other,
        };
        let pipe = pipes
            .iter()
            .find(|(a, _)| *a == mapped)
            .map(|(_, p)| *p)
            .unwrap_or_else(|| pipes[(self.rng.uni() * pipes.len() as f32) as usize % pipes.len()].1);
        let tint = Self::agent_tint(agent);
        let size = if bytes > 100_000_000 {
            0.1
        } else if bytes > 2_000_000 {
            0.03
        } else {
            0.0
        };
        self.drops.push(DropItem {
            p: pipe
                + V3::new(
                    self.rng.range(-0.03, 0.03),
                    -0.05,
                    self.rng.range(-0.03, 0.03),
                ),
            v: V3::new(self.rng.range(-0.08, 0.08), -0.2, 0.0),
            col: tint,
            size,
            spin: self.rng.range(-3.0, 3.0),
        });
    }

    fn pile_for(b: i64) -> usize {
        let gb = b as f64 / 1e9;
        if gb < 0.05 {
            0
        } else {
            ((gb + 1.0).log2() * 5.5).round().clamp(1.0, 30.0) as usize
        }
    }

    fn build_pile(&mut self) {
        let mut r = Rng::new(42);
        let n = Self::pile_for(self.ready_bytes);
        self.cubes.clear();
        let s = 0.27f32;
        let mut layer = 0usize;
        let mut placed = 0usize;
        while placed < n && layer <= 3 {
            let side = (4usize.saturating_sub(layer)).max(1);
            for i in 0..side * side {
                if placed >= n {
                    break;
                }
                let gx = (i % side) as f32 - (side as f32 - 1.0) / 2.0;
                let gz = (i / side) as f32 - (side as f32 - 1.0) / 2.0;
                let p = Self::PILE_AT
                    + V3::new(
                        gx * s * 1.05 + r.range(-0.03, 0.03),
                        s / 2.0 + layer as f32 * s * 0.95,
                        gz * s * 1.05 + r.range(-0.03, 0.03),
                    );
                let pick = r.uni();
                let col = if pick < 0.35 {
                    Self::agent_tint(Agent::Claude) * 0.75
                } else if pick < 0.7 {
                    Self::agent_tint(Agent::Codex) * 0.7
                } else if pick < 0.88 {
                    Self::agent_tint(Agent::Gemini) * 0.7
                } else {
                    rgb(150.0, 150.0, 140.0)
                };
                self.cubes.push(Cube {
                    p,
                    yaw: r.range(-0.35, 0.35),
                    col,
                    s: s * r.range(0.85, 1.0),
                });
                placed += 1;
            }
            layer += 1;
        }
    }

    fn pile_top(&self) -> f32 {
        self.cubes
            .iter()
            .map(|c| c.p.y)
            .fold(0.0f32, f32::max)
            + 0.12
    }

    pub fn step(&mut self, dt: f32) {
        self.t += dt;
        self.think();
        self.bot.update(dt);
        self.bubble_left -= dt;

        let ptop = self.pile_top();
        for i in (0..self.drops.len()).rev() {
            self.drops[i].v.y -= 2.2 * dt;
            let dv = self.drops[i].v * dt;
            self.drops[i].p += dv;
            let xz = V3::new(self.drops[i].p.x, 0.0, self.drops[i].p.z);
            let land_y = if xz.dist(Self::PILE_AT) < 0.5 {
                ptop
            } else {
                0.0
            };
            if self.drops[i].p.y <= land_y {
                let dp = self.drops[i].p;
                let dc = self.drops[i].col * 0.8;
                for _ in 0..3 {
                    self.puffs.push(Puff {
                        p: dp,
                        v: V3::new(
                            self.rng.range(-0.4, 0.4),
                            self.rng.range(0.2, 0.6),
                            self.rng.range(-0.2, 0.2),
                        ),
                        life: 0.6,
                        g: b'.' as u32,
                        col: dc,
                    });
                }
                self.drops.remove(i);
            }
        }

        for m in &mut self.motes {
            m.p.x += (0.04 + 0.03 * (self.t * 0.2 + m.ph).sin()) * dt;
            m.p.y += 0.02 * (self.t * 0.3 + m.ph * 2.0).sin() * dt - 0.006 * dt;
            if m.p.x > 3.3 {
                m.p.x = -3.3;
            }
            if m.p.y < 0.05 {
                m.p.y = 2.8;
            }
        }

        for i in (0..self.puffs.len()).rev() {
            self.puffs[i].life -= dt;
            let pv = self.puffs[i].v * dt;
            self.puffs[i].p += pv;
            self.puffs[i].v.y -= 0.4 * dt;
            if self.puffs[i].life <= 0.0 {
                self.puffs.remove(i);
            }
        }

        if self.bot.reading() && ((self.t * 10.0) as i32) % 14 == 0 && self.rng.uni() < 0.3 {
            self.puffs.push(Puff {
                p: self.bot.head_top() + V3::new(0.3, -0.1, 0.2),
                v: V3::new(0.15, 0.25, 0.0),
                life: 2.5,
                g: 0x266A,
                col: rgb(200.0, 170.0, 230.0),
            });
        }
        if self.bot.napping() && self.rng.uni() < dt * 0.8 {
            self.puffs.push(Puff {
                p: self.bot.head_top() + V3::new(0.25, 0.0, 0.0),
                v: V3::new(0.12, 0.2, 0.0),
                life: 3.0,
                g: b'z' as u32,
                col: rgb(150.0, 160.0, 190.0),
            });
        }
        if self.bot.act == Act::Sweep && self.rng.uni() < dt * 8.0 {
            let f = self.bot.pos + V3::new(self.bot.yaw.sin(), 0.0, self.bot.yaw.cos()) * 0.75;
            let ch = if self.rng.uni() < 0.5 { b'.' } else { b'\'' };
            self.puffs.push(Puff {
                p: f + V3::new(self.rng.range(-0.2, 0.2), 0.02, 0.0),
                v: V3::new(
                    self.rng.range(-0.3, 0.3),
                    self.rng.range(0.1, 0.4),
                    0.0,
                ),
                life: 0.9,
                g: ch as u32,
                col: rgb(200.0, 180.0, 140.0),
            });
        }
        if self.puffs.len() > 120 {
            let drain = self.puffs.len() - 120;
            self.puffs.drain(0..drain);
        }
        self.bot.look_at = self.drops.last().map(|d| d.p);
    }

    fn duration(a: Act) -> f32 {
        match a {
            Act::Walk(_) => 0.5,
            Act::Sweep => 8.0,
            Act::Read => 14.0,
            Act::Scan => 5.0,
            Act::Nap => 30.0,
            Act::Idle => 6.0,
        }
    }

    fn think(&mut self) {
        if self.t <= self.next_think {
            return;
        }
        if matches!(self.bot.act, Act::Walk(_)) {
            return;
        }
        if !self.plan.is_empty() {
            let next = self.plan.remove(0);
            self.bot.act = next;
            self.next_think = self.t + Self::duration(next);
            return;
        }
        let r = self.rng.uni();
        if self.agents_quiet {
            if self.bot.act != Act::Nap {
                self.plan = vec![Act::Walk(V3::new(-1.6, 0.0, 0.9)), Act::Nap];
                self.say("agents are quiet. nap time.", 3.0);
            }
            self.next_think = self.t + 20.0;
            return;
        }
        let gb = self.ready_bytes as f64 / 1e9;
        if gb > 2.0 && r < 0.3 {
            self.plan = vec![
                Act::Walk(Self::PILE_AT + V3::new(-0.55, 0.0, 0.75)),
                Act::Sweep,
            ];
            self.say(&format!("{} in the pile. on it.", fmt_bytes(self.ready_bytes)), 4.0);
        } else if r < 0.55 {
            let dest = V3::new(
                self.rng.range(-2.4, 1.0),
                0.0,
                self.rng.range(-1.2, 1.4),
            );
            self.plan = vec![Act::Walk(dest)];
        } else if r < 0.75 {
            let dest = V3::new(
                self.rng.range(-2.0, -0.6),
                0.0,
                self.rng.range(0.4, 1.2),
            );
            self.plan = vec![Act::Walk(dest), Act::Read];
            let quotes = [
                "good chapter.",
                "shh, reading.",
                "chapter 9: the git pack that never was.",
            ];
            let q = quotes[(self.rng.uni() * 3.0) as usize % 3];
            self.say(q, 3.0);
        } else if r < 0.88 {
            self.plan = vec![Act::Scan];
            let msg = if self.rate > 5_000_000.0 {
                format!("busy agents: {}/s", fmt_bytes(self.rate as i64))
            } else {
                "scanning. all quiet.".to_string()
            };
            self.say(&msg, 3.0);
        } else {
            self.plan = vec![Act::Idle];
        }
        self.bot.scan_target = Self::PILE_AT + V3::new(0.0, 0.3, 0.0);
        let next = self.plan.remove(0);
        self.bot.act = next;
        self.next_think = self.t + Self::duration(next);
    }

    pub fn force(&mut self, name: &str) {
        self.bot.scan_target = Self::PILE_AT + V3::new(0.0, 0.3, 0.0);
        match name {
            "read" => self.bot.act = Act::Read,
            "sweep" => {
                self.bot.pos = Self::PILE_AT + V3::new(-0.55, 0.0, 0.75);
                self.bot.act = Act::Sweep;
            }
            "scan" => self.bot.act = Act::Scan,
            "nap" => self.bot.act = Act::Nap,
            "walk" => self.bot.act = Act::Walk(V3::new(1.0, 0.0, 1.0)),
            _ => self.bot.act = Act::Idle,
        }
        self.plan.clear();
        self.next_think = self.t + 30.0;
    }

    pub fn scan_now(&mut self) {
        self.plan = vec![Act::Scan];
        self.next_think = 0.0;
        self.bot.scan_target = Self::PILE_AT + V3::new(0.0, 0.3, 0.0);
        self.say("having a look.", 2.0);
    }

    #[inline(always)]
    fn moonlit(p: V3, bot_pos: V3) -> f32 {
        let l = Self::moon_dir();
        let back = (p.z - Self::WALL_Z) / l.z;
        if back <= 0.0 {
            return 0.0;
        }
        let q = p - l * back;
        let in_x = smooth(Self::WIN_X0, Self::WIN_X0 + 0.05, q.x)
            * smooth(Self::WIN_X1, Self::WIN_X1 - 0.05, q.x);
        let in_y = smooth(Self::WIN_Y0, Self::WIN_Y0 + 0.05, q.y)
            * smooth(Self::WIN_Y1, Self::WIN_Y1 - 0.05, q.y);
        let mut lit = in_x * in_y;
        if (q.x - (Self::WIN_X0 + Self::WIN_X1) / 2.0).abs() < 0.035
            || (q.y - (Self::WIN_Y0 + Self::WIN_Y1) / 2.0).abs() < 0.035
        {
            lit *= 0.25;
        }
        if lit > 0.0 {
            let a = V3::new(p.x, 0.0, p.z);
            let b = V3::new(q.x, 0.0, q.z);
            let c = V3::new(bot_pos.x, 0.0, bot_pos.z);
            let ab = b - a;
            let k = clamp01((c - a).dot(ab) / ab.dot(ab).max(1e-6));
            let near = a + ab * k;
            let h = p.y + (q.y - p.y) * k;
            if near.dist(c) < 0.36 && h < 1.2 {
                lit *= 0.15;
            }
        }
        lit
    }

    fn light_at(p: V3, n: V3, bot_pos: V3, cam_pos: V3) -> f32 {
        let mut l = 0.12f32;
        l += 0.55 * n.dot(Self::key_dir()).max(0.0);
        let to_win = norm(
            V3::new(
                (Self::WIN_X0 + Self::WIN_X1) / 2.0,
                (Self::WIN_Y0 + Self::WIN_Y1) / 2.0,
                Self::WALL_Z,
            ) - p,
            V3::new(0.0, 0.0, -1.0),
        );
        let ml = Self::moonlit(p, bot_pos);
        l += 0.35 * n.dot(to_win).max(0.0) * (0.3 + 0.7 * ml);
        l += 0.3 * ml * n.dot(-Self::moon_dir()).max(0.0);
        let lp = Self::LAMP - p;
        let d = lp.len().max(1e-4);
        l += 0.5 * n.dot(lp / d).max(0.0) / (1.0 + d * d * 0.3);
        l += 0.1 * n.dot(norm(cam_pos - p, V3::new(0.0, 0.0, 1.0))).max(0.0);
        l *= 0.62 + 0.38 * smooth(0.0, 0.45, p.y);
        l.min(1.0)
    }

    pub fn render(&mut self) {
        self.cam.pos.x = 0.22 * (self.t * 0.05).sin();
        self.cam.pos.y = 1.2 + 0.035 * (self.t * 0.041).sin();
        self.cam.look_at(Self::FOCUS);
        self.buf.clear();

        let bot_pos = self.bot.pos;
        let cam_pos = self.cam.pos;
        let lit = |p: V3, n: V3| Self::light_at(p, n, bot_pos, cam_pos);

        for c in &self.cubes {
            let ax = V3::new(c.yaw.cos(), 0.0, -c.yaw.sin());
            let az = V3::new(c.yaw.sin(), 0.0, c.yaw.cos());
            draw_box(
                Box3 {
                    c: c.p,
                    h: V3::splat(c.s / 2.0),
                    ax,
                    ay: V3::new(0.0, 1.0, 0.0),
                    az,
                },
                &mut self.buf,
                &self.cam,
                c.col,
                100,
                mat::SOLID,
                &lit,
            );
        }

        self.bot.palette = Mascot::colors(
            if self.agents_quiet {
                Face::Sleepy
            } else {
                Face::Happy
            },
            &self.theme,
        );
        self.bot.draw(&mut self.buf, &self.cam, &lit);

        // Pipes
        for (ag, m) in Self::pipes() {
            let tint = Self::agent_tint(ag);
            draw_box(
                Box3::axis_aligned(m + V3::new(0.0, 1.2, 0.0), V3::new(0.055, 1.2, 0.055)),
                &mut self.buf,
                &self.cam,
                rgb(110.0, 112.0, 122.0),
                200,
                mat::SOLID,
                &lit,
            );
            draw_box(
                Box3::axis_aligned(m + V3::new(0.0, 0.04, 0.0), V3::new(0.085, 0.045, 0.085)),
                &mut self.buf,
                &self.cam,
                tint,
                201,
                mat::SOLID,
                &lit,
            );
        }

        // Lamp
        let top = self.cam.project(Self::LAMP + V3::new(0.0, 2.0, 0.0));
        let b = self.cam.project(Self::LAMP + V3::new(0.0, 0.12, 0.0));
        self.buf.stroke(top, b, rgb(70.0, 70.0, 76.0), 0);
        let shade_l = self.cam.project(Self::LAMP + V3::new(-0.22, 0.0, 0.0));
        let shade_r = self.cam.project(Self::LAMP + V3::new(0.22, 0.0, 0.0));
        let shade_t = self.cam.project(Self::LAMP + V3::new(0.0, 0.14, 0.0));
        self.buf
            .stroke(shade_t, shade_l, rgb(160.0, 120.0, 70.0), 0);
        self.buf
            .stroke(shade_t, shade_r, rgb(160.0, 120.0, 70.0), 0);
        self.buf
            .stroke(shade_l, shade_r, rgb(255.0, 200.0, 120.0), b'_');
        let mut bulb = self.cam.project(Self::LAMP + V3::new(0.0, -0.04, 0.0));
        bulb.z -= 0.05;
        self.buf
            .plot(bulb, b'o', rgb(255.0, 225.0, 160.0), mat::GLOW);

        // Plant
        let base = V3::new(-2.05, 0.0, 0.3);
        draw_box(
            Box3::axis_aligned(base + V3::new(0.0, 0.15, 0.0), V3::new(0.17, 0.15, 0.17)),
            &mut self.buf,
            &self.cam,
            rgb(170.0, 90.0, 60.0),
            300,
            mat::SOLID,
            &lit,
        );
        for k in 0..7 {
            let a = k as f32 / 7.0 * TAU + 0.3;
            let sway = 0.05 * (self.t * 0.7 + k as f32).sin();
            let mid = base + V3::new(a.cos() * 0.18 + sway, 0.55, a.sin() * 0.12);
            let tip = base
                + V3::new(
                    a.cos() * 0.38 + sway * 2.0,
                    0.75 + 0.1 * (k as f32 * 2.1).sin(),
                    a.sin() * 0.25,
                );
            let g = rgb(90.0, 160.0, 100.0) * (0.5 + 0.5 * Self::moonlit(tip, bot_pos) + 0.2);
            self.buf.stroke(
                self.cam.project(base + V3::new(0.0, 0.3, 0.0)),
                self.cam.project(mid),
                g,
                0,
            );
            self.buf
                .stroke(self.cam.project(mid), self.cam.project(tip), g * 1.1, 0);
        }

        // Window
        let z = Self::WALL_Z + 0.01;
        let frame = rgb(120.0, 110.0, 100.0) * 0.8;
        let corners = [
            self.cam.project(V3::new(Self::WIN_X0, Self::WIN_Y0, z)),
            self.cam.project(V3::new(Self::WIN_X1, Self::WIN_Y0, z)),
            self.cam.project(V3::new(Self::WIN_X1, Self::WIN_Y1, z)),
            self.cam.project(V3::new(Self::WIN_X0, Self::WIN_Y1, z)),
        ];
        for k in 0..4 {
            self.buf
                .stroke(corners[k], corners[(k + 1) % 4], frame, 0);
        }
        let mx = (Self::WIN_X0 + Self::WIN_X1) / 2.0;
        let my = (Self::WIN_Y0 + Self::WIN_Y1) / 2.0;
        self.buf.stroke(
            self.cam.project(V3::new(mx, Self::WIN_Y0, z)),
            self.cam.project(V3::new(mx, Self::WIN_Y1, z)),
            frame,
            0,
        );
        self.buf.stroke(
            self.cam.project(V3::new(Self::WIN_X0, my, z)),
            self.cam.project(V3::new(Self::WIN_X1, my, z)),
            frame,
            0,
        );
        self.buf.stroke(
            self.cam
                .project(V3::new(Self::WIN_X0 - 0.08, Self::WIN_Y0 - 0.03, z + 0.1)),
            self.cam
                .project(V3::new(Self::WIN_X1 + 0.08, Self::WIN_Y0 - 0.03, z + 0.1)),
            frame * 1.2,
            b'=',
        );

        if self.night {
            for &(sx, sy, ph) in &self.stars {
                let p = V3::new(
                    Self::WIN_X0 + 0.06 + sx * (Self::WIN_X1 - Self::WIN_X0 - 0.12),
                    Self::WIN_Y0 + 0.08 + sy * (Self::WIN_Y1 - Self::WIN_Y0 - 0.16),
                    z - 0.02,
                );
                let tw = 0.5 + 0.5 * (self.t * 1.3 + ph).sin();
                let ch = if tw > 0.75 {
                    b'*'
                } else if tw > 0.35 {
                    b'+'
                } else {
                    b'.'
                };
                self.buf.plot(
                    self.cam.project(p),
                    ch,
                    rgb(170.0, 190.0, 255.0) * (0.3 + 0.6 * tw),
                    mat::DIRECT,
                );
            }
            let moon = self
                .cam
                .project(V3::new(Self::WIN_X0 + 0.42, Self::WIN_Y1 - 0.32, z - 0.02));
            for dy in -1..=1 {
                for dx in -2..=2 {
                    if (dx as i32).abs() + (dy as i32).abs() * 2 <= 3 {
                        let ch = if (dx as i32).abs() + (dy as i32).abs() * 2 <= 1 {
                            b'@'
                        } else {
                            b'o'
                        };
                        self.buf.plot(
                            V3::new(moon.x + dx as f32, moon.y + dy as f32, moon.z),
                            ch,
                            rgb(255.0, 245.0, 210.0),
                            mat::GLOW,
                        );
                    }
                }
            }
        } else {
            for k in 0..3 {
                let cx = Self::WIN_X0
                    + 0.2
                    + (self.t * 0.03 + k as f32 * 0.5) % (Self::WIN_X1 - Self::WIN_X0 - 0.3);
                let cy = Self::WIN_Y1 - 0.3 - k as f32 * 0.3;
                self.buf.stroke(
                    self.cam.project(V3::new(cx, cy, z - 0.02)),
                    self.cam.project(V3::new(cx + 0.2, cy, z - 0.02)),
                    rgb(235.0, 240.0, 250.0),
                    b'~',
                );
            }
        }

        // Particles
        for m in &self.motes {
            let ml = Self::moonlit(m.p, bot_pos);
            let p = self.cam.project(m.p);
            let tw = 0.5 + 0.5 * (self.t * m.sp + m.ph).sin();
            let b = (0.12 + 0.88 * ml) * (0.4 + 0.6 * tw);
            if b < 0.18 {
                continue;
            }
            let ch = if b > 0.7 {
                b'*'
            } else if b > 0.4 {
                b'+'
            } else {
                b'.'
            };
            self.buf
                .plot(p, ch, rgb(200.0, 215.0, 255.0) * b, mat::DIRECT);
        }
        for d in &self.drops {
            if d.size > 0.06 {
                let a = self.t * d.spin;
                draw_box(
                    Box3 {
                        c: d.p,
                        h: V3::splat(d.size / 2.0),
                        ax: V3::new(a.cos(), 0.0, -a.sin()),
                        ay: V3::new(0.0, 1.0, 0.0),
                        az: V3::new(a.sin(), 0.0, a.cos()),
                    },
                    &mut self.buf,
                    &self.cam,
                    d.col,
                    400,
                    mat::SOLID,
                    &lit,
                );
            } else {
                let p = self.cam.project(d.p);
                self.buf.plot(
                    p,
                    if d.size > 0.02 { b'o' } else { b'.' },
                    d.col,
                    mat::DIRECT,
                );
                self.buf.plot(
                    V3::new(p.x, p.y - 1.0, p.z + 0.01),
                    b'\'',
                    d.col * 0.4,
                    mat::DIRECT,
                );
            }
        }
        for f in &self.puffs {
            if f.g < 128 {
                let p = self.cam.project(f.p);
                self.buf
                    .plot(p, f.g as u8, f.col * clamp01(f.life * 1.5), mat::DIRECT);
            }
        }

        self.resolve();
        self.glow();
        self.hud();
    }

    fn background(&self, c: usize, r: usize) -> (u8, V3) {
        let fc = c as f32 + 0.5;
        let fr = r as f32 + 0.5;
        let bot_pos = self.bot.pos;

        if (c + r) % 3 == 0 {
            if let Some(end) = self
                .cam
                .ground(fc, fr, 0.0)
                .or_else(|| self.cam.wall(fc, fr, Self::WALL_Z))
            {
                let mut acc = 0.0f32;
                for k in 1..=7 {
                    let p = mix_v(self.cam.pos, end, k as f32 / 8.0);
                    if p.z > Self::WALL_Z && p.y > 0.0 && p.y < 3.0 {
                        acc += Self::moonlit(p, bot_pos);
                    }
                }
                if acc > 0.45 && self.night {
                    let shift = (self.t * 1.1) as i32;
                    if hash01((c + r) as i32, (r as i32 - shift) >> 2) < 0.55 {
                        return (
                            b'/',
                            rgb(110.0, 130.0, 190.0) * (0.16 + 0.13 * acc).min(0.6),
                        );
                    }
                }
            }
        }

        if let Some(g) = self.cam.ground(fc, fr, 0.0) {
            if g.z > Self::WALL_Z && g.z < 9.0 {
                let moon = Self::moonlit(g, bot_pos);
                let ld = g.dist(V3::new(Self::LAMP.x, 0.0, Self::LAMP.z));
                let lamp = 0.9 / (1.0 + ld * ld * 0.5);
                let mut b =
                    0.08 + 0.75 * moon * if self.night { 1.0 } else { 0.7 } + 0.5 * lamp;
                b *= 0.75 + 0.5 * vnoise(g.x * 2.2, g.z * 6.0);
                let rb = V3::new(g.x, 0.0, g.z).dist(V3::new(bot_pos.x, 0.0, bot_pos.z));
                let pb = V3::new(g.x, 0.0, g.z).dist(Self::PILE_AT);
                b *= (0.35 + 0.65 * smooth(0.2, 0.55, rb))
                    * (0.4 + 0.6 * smooth(0.35, 0.75, pb));
                let seam = (((g.x + 10.2) % 0.42).abs() - 0.21).abs() > 0.19;
                let col = mix_v(
                    rgb(120.0, 100.0, 85.0),
                    rgb(180.0, 195.0, 240.0),
                    moon * 0.7,
                ) * b.min(1.0);
                if b < 0.2 {
                    let ch = if c % 4 == 0 && r % 2 == 0 && hash01(c as i32, r as i32) < 0.35 {
                        b'.'
                    } else {
                        0
                    };
                    return (ch, col * 0.7);
                }
                if seam && (c & 1 == 0) {
                    return (b'|', col * 0.7);
                }
                if c & 1 == 0 {
                    return (if b > 0.55 { b':' } else { b'.' }, col);
                }
                return (0, V3::ZERO);
            }
        }

        if let Some(w) = self.cam.wall(fc, fr, Self::WALL_Z) {
            if w.y >= 0.0 && w.y < 3.4 {
                let ld = w.dist(Self::LAMP);
                let lamp = 0.8 / (1.0 + ld * ld * 0.6);
                let b = 0.05 + lamp;
                if w.y < 0.12 {
                    return (b'_', rgb(120.0, 100.0, 80.0) * (0.3 + b));
                }
                if c % 7 == 0 && hash01(c as i32, (r >> 1) as i32) < b * 0.9 - 0.08 {
                    return (
                        if b > 0.3 { b':' } else { b'.' },
                        rgb(150.0, 120.0, 95.0) * b.min(0.55),
                    );
                }
            }
        }
        (0, V3::ZERO)
    }

    fn resolve(&mut self) {
        const RAMP: &[u8] = b"-=+*#%&8B$@";
        for r in 0..self.rows {
            for c in 0..self.cols {
                let i = r * self.cols + c;
                let (g, col) = match self.buf.mat[i] {
                    mat::EMPTY => self.background(c, r),
                    mat::DIRECT => (self.buf.glyph[i], self.buf.color[i]),
                    mat::GLOW => {
                        let g = if self.buf.glyph[i] != 0 {
                            self.buf.glyph[i]
                        } else {
                            b'#'
                        };
                        let col = if self.buf.glyph[i] != 0 {
                            self.buf.color[i]
                        } else {
                            self.buf.base[i]
                        };
                        (g, col)
                    }
                    _ => {
                        let l = self.buf.lum[i];
                        let (rim, crease, gx, gy) = self.buf.edge(c, r);
                        if (rim || crease) && l < 0.6 && (gx.abs() + gy.abs() >= 0.5) {
                            (rim_glyph(gx, gy), self.buf.base[i] * (0.3 + 0.7 * l))
                        } else {
                            let lt = l
                                * (0.9
                                    + 0.2 * vnoise(c as f32 * 0.35 + self.t * 0.3, r as f32 * 0.7));
                            let k = ((clamp01(lt).powf(1.2) * RAMP.len() as f32) as usize)
                                .min(RAMP.len() - 1);
                            (RAMP[k], self.buf.base[i] * (0.28 + 0.9 * l))
                        }
                    }
                };
                self.glyphs[i] = if g == 0 { 32 } else { g as u32 };
                self.fg[i] = col;
                let is_glow = self.buf.mat[i] == mat::GLOW;
                let ink = if g == 0 {
                    0.0
                } else if g == b'.' || g == b'\'' {
                    0.3
                } else {
                    1.0
                };
                self.glow_a[i] = col * (ink * if is_glow { 1.6 } else { 0.18 });
            }
        }
    }

    fn glow(&mut self) {
        Self::blur_h(self.cols, self.rows, &self.glow_a, &mut self.glow_b, 3);
        Self::blur_h(self.cols, self.rows, &self.glow_b, &mut self.glow_a, 3);
        Self::blur_v(self.cols, self.rows, &self.glow_a, &mut self.glow_b, 1);
        Self::blur_v(self.cols, self.rows, &self.glow_b, &mut self.glow_a, 1);
        let room_col = if self.night {
            rgb(8.0, 9.0, 15.0)
        } else {
            rgb(16.0, 15.0, 18.0)
        };
        for i in 0..(self.cols * self.rows) {
            self.bg[i] = room_col + self.glow_a[i] * 0.42;
        }
    }

    fn blur_h(cols: usize, rows: usize, s: &[V3], d: &mut [V3], rad: isize) {
        let k = 1.0 / (2 * rad + 1) as f32;
        for r in 0..rows {
            let o = r * cols;
            let mut sum = V3::ZERO;
            for c in -rad..=rad {
                let idx = c.clamp(0, cols as isize - 1) as usize;
                sum += s[o + idx];
            }
            for c in 0..cols as isize {
                d[o + c as usize] = sum * k;
                let add_i = (c + rad + 1).min(cols as isize - 1) as usize;
                let sub_i = (c - rad).max(0) as usize;
                sum += s[o + add_i] - s[o + sub_i];
            }
        }
    }

    fn blur_v(cols: usize, rows: usize, s: &[V3], d: &mut [V3], rad: isize) {
        let k = 1.0 / (2 * rad + 1) as f32;
        for c in 0..cols {
            let mut sum = V3::ZERO;
            for r in -rad..=rad {
                let idx = r.clamp(0, rows as isize - 1) as usize;
                sum += s[idx * cols + c];
            }
            for r in 0..rows as isize {
                d[(r as usize) * cols + c] = sum * k;
                let add_i = (r + rad + 1).min(rows as isize - 1) as usize;
                let sub_i = (r - rad).max(0) as usize;
                sum += s[add_i * cols + c] - s[sub_i * cols + c];
            }
        }
    }

    fn put_text(&mut self, s: &str, c0: isize, r: isize, col: V3) {
        if r < 0 || r >= self.rows as isize {
            return;
        }
        let mut c = c0;
        for ch in s.chars() {
            if c >= 0 && (c as usize) < self.cols {
                let idx = (r as usize) * self.cols + (c as usize);
                self.glyphs[idx] = ch as u32;
                self.fg[idx] = col;
            }
            c += 1;
        }
    }

    fn hud(&mut self) {
        let dim = rgb(120.0, 125.0, 140.0);
        let soft = rgb(185.0, 190.0, 205.0);
        self.put_text("balle", 2, 0, Self::agent_tint(Agent::Claude));
        let mut x = 7isize;
        let mut seg = |this: &mut Self, s: &str, col: V3| {
            this.put_text(s, x, 0, col);
            x += s.chars().count() as isize;
        };
        seg(self, " · cozy", dim);

        let mut ws = Vec::new();
        for ag in [
            Agent::Claude,
            Agent::Codex,
            Agent::Gemini,
            Agent::Antigravity,
            Agent::OpenCode,
        ] {
            if let Some(&b) = self.written.get(&ag) {
                if b > 0 {
                    ws.push((format!("{} {}", ag.label(), fmt_bytes(b)), Self::agent_tint(ag)));
                }
            }
        }
        if !ws.is_empty() {
            seg(self, "   written since you sat down: ", dim);
            for (k, (txt, col)) in ws.iter().enumerate() {
                if k > 0 {
                    seg(self, " · ", dim);
                }
                seg(self, txt, *col * 0.9);
            }
        }

        let clock = format_local_12h(now_secs());
        self.put_text(
            &clock,
            self.cols as isize - clock.chars().count() as isize - 2,
            0,
            dim,
        );

        let ptop = self.pile_top();
        let top = self
            .cam
            .project(Self::PILE_AT + V3::new(0.0, ptop + 0.35, 0.0));
        let label = if self.ready_bytes > 0 {
            format!("{} ready", fmt_bytes(self.ready_bytes))
        } else {
            "pile's empty".to_string()
        };
        self.put_text(
            &label,
            top.x as isize - (label.chars().count() as isize / 2),
            top.y as isize,
            soft,
        );
        if self.scanning {
            self.put_text("rescanning", top.x as isize - 5, top.y as isize - 1, dim);
        }
        for (ag, m) in Self::pipes() {
            let p = self.cam.project(m + V3::new(0.0, -0.12, 0.2));
            let offset = match ag {
                Agent::Claude => -(ag.label().len() as isize) - 1,
                Agent::Codex => -2,
                _ => 1,
            };
            self.put_text(
                ag.label(),
                p.x as isize + offset,
                p.y as isize,
                Self::agent_tint(ag) * 0.8,
            );
        }

        for i in 0..self.puffs.len() {
            let f = &self.puffs[i];
            if f.g >= 128 {
                let p = self.cam.project(f.p);
                if p.x >= 0.0
                    && p.y >= 0.0
                    && (p.x as usize) < self.cols
                    && (p.y as usize) < self.rows
                {
                    let idx = (p.y as usize) * self.cols + (p.x as usize);
                    self.glyphs[idx] = f.g;
                    self.fg[idx] = f.col * clamp01(f.life);
                }
            }
        }

        if self.bubble_left > 0.0 && !self.bubble.is_empty() {
            let h = self
                .cam
                .project(self.bot.head_top() + V3::new(0.0, 0.25, 0.0));
            let blen = self.bubble.chars().count() as isize;
            let bx = (h.x as isize - blen / 2)
                .max(1)
                .min(self.cols as isize - blen - 2);
            let btxt = self.bubble.clone();
            let bcol = soft * clamp01(self.bubble_left);
            self.put_text(&btxt, bx, h.y as isize - 1, bcol);
        }

        let rate_s = if self.rate > 1_000_000.0 {
            format!("filling {}/s", fmt_bytes(self.rate as i64))
        } else if self.rate < -1_000_000.0 {
            format!("freeing {}/s", fmt_bytes((-self.rate) as i64))
        } else {
            "steady".to_string()
        };
        self.put_text(
            &format!("{} free · {}", fmt_bytes(self.free), rate_s),
            2,
            self.rows as isize - 1,
            dim,
        );
        let keys = "r review   s scan   t theme   q leave";
        self.put_text(
            keys,
            self.cols as isize - keys.len() as isize - 2,
            self.rows as isize - 1,
            dim,
        );
        let ticker_tail: Vec<String> = self
            .ticker
            .iter()
            .rev()
            .take(2)
            .cloned()
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect();
        for (k, s) in ticker_tail.iter().enumerate() {
            let clipped: String = s.chars().take(self.cols.saturating_sub(4)).collect();
            self.put_text(
                &clipped,
                2,
                self.rows as isize - 3 + k as isize,
                dim,
            );
        }
    }
}
