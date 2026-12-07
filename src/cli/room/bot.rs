use std::collections::HashMap;

use balle_core::mascot::{Face, Mascot, Rgb};

use crate::cli::room::raster::{
    clampf, draw_box, mat, mix_v, norm, rgb, Box3, Camera, CellBuffer, Rng, V3, TAU,
};

#[derive(Copy, Clone, PartialEq)]
pub enum Act {
    Idle,
    Walk(V3),
    Sweep,
    Read,
    Scan,
    Nap,
}

pub struct Bot {
    pub pos: V3,
    pub yaw: f32,
    pub act: Act,
    pub look_at: Option<V3>,
    pub scan_target: V3,
    pub palette: HashMap<char, Rgb>,

    walk_phase: f32,
    speed: f32,
    head_yaw: f32,
    head_pitch: f32,
    bob: f32,
    arm_l: f32,
    arm_r: f32,
    raise: f32,
    sweep_phase: f32,
    blink: f32,
    next_blink: f32,
    sleepy: f32,
    scan_glow: f32,
    t: f32,
    rng: Rng,
}

impl Default for Bot {
    fn default() -> Self {
        Self {
            pos: V3::new(-0.3, 0.0, 0.7),
            yaw: 0.35,
            act: Act::Idle,
            look_at: None,
            scan_target: V3::ZERO,
            palette: Mascot::colors(Face::Happy, "standard"),
            walk_phase: 0.0,
            speed: 0.0,
            head_yaw: 0.0,
            head_pitch: 0.0,
            bob: 0.0,
            arm_l: 0.0,
            arm_r: 0.0,
            raise: 0.0,
            sweep_phase: 0.0,
            blink: 0.0,
            next_blink: 3.0,
            sleepy: 0.0,
            scan_glow: 0.0,
            t: 0.0,
            rng: Rng::new(777),
        }
    }
}

impl Bot {
    pub fn update(&mut self, dt: f32) {
        self.t += dt;
        let mut want_yaw = self.yaw;
        let mut want_speed = 0.0f32;
        let mut want_head_yaw = 0.25 * (self.t * 0.21).sin() + 0.1 * (self.t * 0.67).sin();
        let mut want_head_pitch = 0.0f32;
        let mut want_raise = 0.0f32;
        let mut want_sleepy = 0.0f32;
        let mut want_scan = 0.0f32;

        match self.act {
            Act::Walk(to) => {
                let d = V3::new(to.x - self.pos.x, 0.0, to.z - self.pos.z);
                let dist = d.len();
                if dist < 0.06 {
                    self.act = Act::Idle;
                } else {
                    want_yaw = d.x.atan2(d.z);
                    want_speed = clampf(dist * 1.2, 0.15, 0.55);
                }
                want_head_yaw = 0.08 * (self.t * 1.3).sin();
            }
            Act::Sweep => {
                self.sweep_phase += dt * 4.2;
                want_yaw =
                    (self.scan_target.x - self.pos.x).atan2(self.scan_target.z - self.pos.z);
                want_head_pitch = 0.22;
                want_head_yaw = 0.15 * (self.sweep_phase * 0.5).sin();
            }
            Act::Read => {
                want_yaw = 0.25 * (self.t * 0.05).sin();
                want_raise = 1.0;
                want_head_pitch = 0.32;
                want_head_yaw = 0.05 * (self.t * 0.4).sin();
            }
            Act::Scan => {
                want_yaw =
                    (self.scan_target.x - self.pos.x).atan2(self.scan_target.z - self.pos.z);
                want_scan = 1.0;
                want_head_yaw = 0.3 * (self.t * 1.7).sin();
            }
            Act::Nap => {
                want_sleepy = 1.0;
                want_head_pitch = 0.38;
                want_head_yaw = 0.04 * (self.t * 0.3).sin();
            }
            Act::Idle => {
                if let Some(l) = self.look_at {
                    let a = (l.x - self.pos.x).atan2(l.z - self.pos.z);
                    let rel = Self::wrap_angle(a - self.yaw);
                    want_head_yaw = clampf(rel, -0.9, 0.9);
                    want_head_pitch = clampf(-0.35 * (l.y - 1.0), -0.35, 0.3);
                    if rel.abs() > 1.1 {
                        want_yaw = a;
                    }
                }
            }
        }

        self.yaw += clampf(Self::wrap_angle(want_yaw - self.yaw), -2.4 * dt, 2.4 * dt);
        self.speed += (want_speed - self.speed) * (dt * 3.0).min(1.0);
        self.pos += V3::new(self.yaw.sin(), 0.0, self.yaw.cos()) * (self.speed * dt);
        self.pos.x = clampf(self.pos.x, -2.9, 2.6);
        self.pos.z = clampf(self.pos.z, -1.6, 1.5);
        self.walk_phase += dt * (2.0 + 13.0 * self.speed);
        self.bob = if self.speed > 0.05 {
            self.walk_phase.sin().abs() * 0.035
        } else {
            0.006 * (self.t * 1.6).sin()
        };

        self.head_yaw += (want_head_yaw - self.head_yaw) * (dt * 4.0).min(1.0);
        self.head_pitch += (want_head_pitch - self.head_pitch) * (dt * 2.5).min(1.0);
        self.raise += (want_raise - self.raise) * (dt * 3.0).min(1.0);
        self.sleepy += (want_sleepy - self.sleepy) * (dt * 0.8).min(1.0);
        self.scan_glow += (want_scan - self.scan_glow) * (dt * 4.0).min(1.0);

        let swing = if self.speed > 0.05 {
            0.55 * self.walk_phase.sin() * (self.speed * 4.0).min(1.0)
        } else {
            0.0
        };
        let (mut l, mut r) = (swing, -swing);
        if self.act == Act::Sweep {
            r = 0.6 + 0.45 * self.sweep_phase.sin();
            l = 0.15;
        }
        self.arm_l += (l - self.arm_l) * (dt * 6.0).min(1.0);
        self.arm_r += (r - self.arm_r) * (dt * 6.0).min(1.0);

        if self.t > self.next_blink {
            self.blink = 1.0;
            self.next_blink = self.t + self.rng.range(2.5, 6.0);
        }
        self.blink = (self.blink - dt * 7.0).max(0.0);
    }

    pub fn eye_open(&self) -> f32 {
        (1.0 - self.sleepy * 0.85) * if self.blink > 0.5 { 0.15 } else { 1.0 }
    }
    pub fn napping(&self) -> bool {
        self.sleepy > 0.6
    }
    pub fn reading(&self) -> bool {
        self.raise > 0.6
    }
    pub fn head_top(&self) -> V3 {
        self.pos + V3::new(0.0, 1.25 + self.bob, 0.0)
    }

    fn wrap_angle(mut x: f32) -> f32 {
        while x > std::f32::consts::PI {
            x -= TAU;
        }
        while x < -std::f32::consts::PI {
            x += TAU;
        }
        x
    }

    fn col(&self, k: char) -> V3 {
        match self.palette.get(&k) {
            Some(c) => V3::new(c.r as f32 / 255.0, c.g as f32 / 255.0, c.b as f32 / 255.0),
            None => V3::splat(0.63),
        }
    }

    pub fn draw<F: Fn(V3, V3) -> f32>(&self, buf: &mut CellBuffer, cam: &Camera, light: &F) {
        let fwd = V3::new(self.yaw.sin(), 0.0, self.yaw.cos());
        let side = V3::new(self.yaw.cos(), 0.0, -self.yaw.sin());
        let up = V3::new(0.0, 1.0, 0.0);
        let root = self.pos + V3::new(0.0, self.bob, 0.0);
        let at = |x: f32, y: f32, z: f32| root + side * x + up * y + fwd * z;

        let body = self.col('G');
        let lid = self.col('L');
        let visor = self.col('V');
        let arm = self.col('a');
        let mut eye = self.col('E');
        let mut belly = self.col('Y');
        if self.scan_glow > 0.05 {
            eye = mix_v(eye, rgb(80.0, 240.0, 255.0), self.scan_glow);
        }
        if self.napping() {
            belly = belly * 0.5;
        }

        let one_light = |_: V3, _: V3| 1.0f32;

        // Feet & torso
        for s in [-1.0f32, 1.0] {
            draw_box(
                Box3 {
                    c: at(0.17 * s, 0.05, 0.02) - V3::new(0.0, self.bob, 0.0),
                    h: V3::new(0.11, 0.05, 0.15),
                    ax: side,
                    ay: up,
                    az: fwd,
                },
                buf,
                cam,
                lid * 0.6,
                10,
                mat::SOLID,
                light,
            );
        }
        draw_box(
            Box3 {
                c: at(0.0, 0.4, 0.0),
                h: V3::new(0.3, 0.28, 0.22),
                ax: side,
                ay: up,
                az: fwd,
            },
            buf,
            cam,
            body,
            11,
            mat::SOLID,
            light,
        );
        draw_box(
            Box3 {
                c: at(-0.11, 0.47, 0.226),
                h: V3::new(0.055, 0.05, 0.008),
                ax: side,
                ay: up,
                az: fwd,
            },
            buf,
            cam,
            belly,
            12,
            mat::GLOW,
            &one_light,
        );
        draw_box(
            Box3 {
                c: at(0.0, 0.74, 0.0),
                h: V3::new(0.07, 0.05, 0.07),
                ax: side,
                ay: up,
                az: fwd,
            },
            buf,
            cam,
            arm * 0.7,
            13,
            mat::SOLID,
            light,
        );

        // Arms
        for (s, swing) in [(-1.0f32, self.arm_l), (1.0, self.arm_r)] {
            let lift = self.raise * 1.25;
            let a = swing + lift;
            let dir = norm(up * (-a.cos()) + fwd * a.sin(), -up);
            let shoulder = at(0.37 * s, 0.6, 0.0);
            let inward = self.raise * 0.08 * (-s);
            let mid = shoulder + dir * 0.2 + side * inward;
            let axz = norm(side.cross(dir), fwd);
            draw_box(
                Box3 {
                    c: mid,
                    h: V3::new(0.06, 0.2, 0.07),
                    ax: side,
                    ay: -dir,
                    az: axz,
                },
                buf,
                cam,
                arm,
                14 + u16::from(s > 0.0),
                mat::SOLID,
                light,
            );
        }

        // Head
        let hy = self.yaw + self.head_yaw;
        let hf0 = V3::new(hy.sin(), 0.0, hy.cos());
        let hs = V3::new(hy.cos(), 0.0, -hy.sin());
        let hf = norm(
            hf0 * self.head_pitch.cos() - up * self.head_pitch.sin(),
            fwd,
        );
        let hu = hf.cross(hs) * -1.0;
        let hc = at(0.0, 0.99, 0.0);
        let hat = |x: f32, y: f32, z: f32| hc + hs * x + hu * y + hf * z;

        draw_box(
            Box3 {
                c: hc,
                h: V3::new(0.41, 0.22, 0.27),
                ax: hs,
                ay: hu,
                az: hf,
            },
            buf,
            cam,
            lid,
            20,
            mat::SOLID,
            light,
        );
        for s in [-1.0f32, 1.0] {
            draw_box(
                Box3 {
                    c: hat(0.44 * s, 0.0, -0.02),
                    h: V3::new(0.035, 0.1, 0.1),
                    ax: hs,
                    ay: hu,
                    az: hf,
                },
                buf,
                cam,
                lid * 0.75,
                21,
                mat::SOLID,
                light,
            );
        }
        let visor_light = |p: V3, n: V3| 0.35 + 0.6 * light(p, n);
        draw_box(
            Box3 {
                c: hat(0.0, 0.0, 0.262),
                h: V3::new(0.34, 0.135, 0.02),
                ax: hs,
                ay: hu,
                az: hf,
            },
            buf,
            cam,
            visor,
            22,
            mat::SOLID,
            &visor_light,
        );

        let open = self.eye_open();
        let eye_y = if self.reading() { -0.05 } else { 0.01 };
        for s in [-1.0f32, 1.0] {
            let ec = hat(0.165 * s, eye_y, 0.286);
            draw_box(
                Box3 {
                    c: ec,
                    h: V3::new(0.055, (0.045 * open).max(0.008), 0.006),
                    ax: hs,
                    ay: hu,
                    az: hf,
                },
                buf,
                cam,
                eye * (0.35 + 0.65 * open),
                23,
                mat::GLOW,
                &one_light,
            );
            if hf.dot(cam.pos - ec) > 0.0 {
                let mut p = cam.project(ec);
                p.z -= 0.03;
                buf.plot(
                    p,
                    if open > 0.5 { b'@' } else { b'-' },
                    eye * (0.4 + 0.6 * open),
                    mat::GLOW,
                );
            }
        }

        // Book
        if self.raise > 0.3 {
            let bc = at(0.0, 0.78, 0.42);
            let bu = norm(up * 0.85 + fwd * 0.5, up);
            let bf = side.cross(bu);
            draw_box(
                Box3 {
                    c: bc,
                    h: V3::new(0.2, 0.15, 0.025),
                    ax: side,
                    ay: bu,
                    az: bf,
                },
                buf,
                cam,
                rgb(150.0, 70.0, 40.0),
                30,
                mat::SOLID,
                light,
            );
            draw_box(
                Box3 {
                    c: bc + bf * 0.03,
                    h: V3::new(0.18, 0.135, 0.012),
                    ax: side,
                    ay: bu,
                    az: bf,
                },
                buf,
                cam,
                rgb(236.0, 228.0, 205.0),
                31,
                mat::SOLID,
                light,
            );
        }

        // Broom
        if self.act == Act::Sweep {
            let a = self.arm_r;
            let dir = norm(up * (-a.cos()) + fwd * a.sin(), -up);
            let hand = at(0.37, 0.6, 0.0) + dir * 0.4;
            let foot =
                at(0.25 + 0.12 * self.sweep_phase.sin(), 0.02, 0.75) - V3::new(0.0, self.bob, 0.0);
            let wood = rgb(160.0, 110.0, 50.0) * 0.9;
            buf.stroke(
                cam.project(hand + (hand - foot) * 0.25),
                cam.project(foot),
                wood,
                0,
            );
            for k in -2..=2 {
                let tip = foot + side * (k as f32 * 0.05) + fwd * 0.06;
                buf.stroke(
                    cam.project(foot + up * 0.07),
                    cam.project(V3::new(tip.x, 0.0, tip.z)),
                    rgb(215.0, 175.0, 95.0),
                    0,
                );
            }
        }

        // Scan light fan
        if self.scan_glow > 0.3 {
            let from = hat(0.0, 0.0, 0.3);
            for k in 0..7 {
                let w = k as f32 / 6.0 - 0.5;
                let to = self.scan_target
                    + side * (w * 0.9)
                    + V3::new(0.0, 0.15 * (self.t * 3.0 + k as f32).sin(), 0.0);
                if ((self.t * 12.0 + k as f32) as i32) % 3 == 0 {
                    continue;
                }
                buf.stroke(
                    cam.project(from),
                    cam.project(to),
                    rgb(60.0, 200.0, 230.0) * (0.35 * self.scan_glow),
                    0,
                );
            }
        }
    }
}
