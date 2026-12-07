use std::ops::{Add, AddAssign, Div, Mul, Neg, Sub};

pub const TAU: f32 = std::f32::consts::TAU;

#[derive(Copy, Clone, Debug, Default, PartialEq)]
pub struct V3 {
    pub x: f32,
    pub y: f32,
    pub z: f32,
}

impl V3 {
    pub const ZERO: Self = Self {
        x: 0.0,
        y: 0.0,
        z: 0.0,
    };

    #[inline(always)]
    pub const fn new(x: f32, y: f32, z: f32) -> Self {
        Self { x, y, z }
    }

    #[inline(always)]
    pub const fn splat(v: f32) -> Self {
        Self { x: v, y: v, z: v }
    }

    #[inline(always)]
    pub fn dot(self, o: Self) -> f32 {
        self.x * o.x + self.y * o.y + self.z * o.z
    }

    #[inline(always)]
    pub fn cross(self, o: Self) -> Self {
        Self {
            x: self.y * o.z - self.z * o.y,
            y: self.z * o.x - self.x * o.z,
            z: self.x * o.y - self.y * o.x,
        }
    }

    #[inline(always)]
    pub fn len_sq(self) -> f32 {
        self.dot(self)
    }

    #[inline(always)]
    pub fn len(self) -> f32 {
        self.len_sq().sqrt()
    }

    #[inline(always)]
    pub fn dist(self, o: Self) -> f32 {
        (self - o).len()
    }
}

impl Add for V3 {
    type Output = Self;
    #[inline(always)]
    fn add(self, r: Self) -> Self {
        Self::new(self.x + r.x, self.y + r.y, self.z + r.z)
    }
}

impl AddAssign for V3 {
    #[inline(always)]
    fn add_assign(&mut self, r: Self) {
        self.x += r.x;
        self.y += r.y;
        self.z += r.z;
    }
}

impl Sub for V3 {
    type Output = Self;
    #[inline(always)]
    fn sub(self, r: Self) -> Self {
        Self::new(self.x - r.x, self.y - r.y, self.z - r.z)
    }
}

impl Mul<f32> for V3 {
    type Output = Self;
    #[inline(always)]
    fn mul(self, s: f32) -> Self {
        Self::new(self.x * s, self.y * s, self.z * s)
    }
}

impl Div<f32> for V3 {
    type Output = Self;
    #[inline(always)]
    fn div(self, s: f32) -> Self {
        Self::new(self.x / s, self.y / s, self.z / s)
    }
}

impl Neg for V3 {
    type Output = Self;
    #[inline(always)]
    fn neg(self) -> Self {
        Self::new(-self.x, -self.y, -self.z)
    }
}

#[inline(always)]
pub fn clamp01(x: f32) -> f32 {
    x.clamp(0.0, 1.0)
}

#[inline(always)]
pub fn clampf(x: f32, a: f32, b: f32) -> f32 {
    x.clamp(a, b)
}

#[inline(always)]
pub fn mix_f(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

#[inline(always)]
pub fn mix_v(a: V3, b: V3, t: f32) -> V3 {
    a + (b - a) * t
}

#[inline(always)]
pub fn smooth(e0: f32, e1: f32, x: f32) -> f32 {
    let t = clamp01((x - e0) / (e1 - e0));
    t * t * (3.0 - 2.0 * t)
}

#[inline(always)]
pub fn rgb(r: f32, g: f32, b: f32) -> V3 {
    V3::new(r / 255.0, g / 255.0, b / 255.0)
}

#[inline(always)]
pub fn norm(v: V3, fb: V3) -> V3 {
    let l = v.len_sq();
    if l > 1e-12 {
        v / l.sqrt()
    } else {
        fb
    }
}

#[derive(Clone)]
pub struct Rng {
    s: u64,
}

impl Rng {
    pub fn new(seed: u64) -> Self {
        let mut r = Self {
            s: seed.wrapping_add(0x9E37_79B9_7F4A_7C15) | 1,
        };
        for _ in 0..8 {
            let _ = r.next_u64();
        }
        r
    }

    pub fn next_u64(&mut self) -> u64 {
        self.s ^= self.s >> 12;
        self.s ^= self.s << 25;
        self.s ^= self.s >> 27;
        self.s.wrapping_mul(2_685_821_657_736_338_717)
    }

    pub fn uni(&mut self) -> f32 {
        (self.next_u64() >> 40) as f32 / 16_777_216.0
    }

    pub fn range(&mut self, a: f32, b: f32) -> f32 {
        a + (b - a) * self.uni()
    }
}

#[inline(always)]
pub fn hash01(x: i32, y: i32) -> f32 {
    let mut h = (x as u32).wrapping_mul(0x85EB_CA6B);
    h ^= (y as u32).wrapping_mul(0xC2B2_AE35);
    h ^= h >> 15;
    h = h.wrapping_mul(0x2C1B_3C6D);
    h ^= h >> 12;
    h = h.wrapping_mul(0x297A_2D39);
    h ^= h >> 15;
    (h >> 8) as f32 / 16_777_216.0
}

pub fn vnoise(x: f32, y: f32) -> f32 {
    let xi = x.floor();
    let yi = y.floor();
    let fx = x - xi;
    let fy = y - yi;
    let ix = xi as i32;
    let iy = yi as i32;
    let u = fx * fx * (3.0 - 2.0 * fx);
    let v = fy * fy * (3.0 - 2.0 * fy);
    mix_f(
        mix_f(hash01(ix, iy), hash01(ix + 1, iy), u),
        mix_f(hash01(ix, iy + 1), hash01(ix + 1, iy + 1), u),
        v,
    )
}

#[derive(Copy, Clone)]
pub struct Camera {
    pub pos: V3,
    pub right: V3,
    pub up: V3,
    pub fwd: V3,
    pub focal: f32,
    pub aspect: f32,
    pub cx: f32,
    pub cy: f32,
}

impl Default for Camera {
    fn default() -> Self {
        Self {
            pos: V3::new(0.0, 1.25, 6.2),
            right: V3::new(1.0, 0.0, 0.0),
            up: V3::new(0.0, 1.0, 0.0),
            fwd: V3::new(0.0, 0.0, -1.0),
            focal: 10.0,
            aspect: 2.0,
            cx: 0.0,
            cy: 0.0,
        }
    }
}

impl Camera {
    pub fn look_at(&mut self, t: V3) {
        self.fwd = norm(t - self.pos, V3::new(0.0, 0.0, -1.0));
        self.right = norm(self.fwd.cross(V3::new(0.0, 1.0, 0.0)), V3::new(1.0, 0.0, 0.0));
        self.up = self.right.cross(self.fwd);
    }

    #[inline(always)]
    pub fn project(&self, p: V3) -> V3 {
        let d = p - self.pos;
        let z = d.dot(self.fwd).max(0.05);
        let k = self.focal / z;
        V3::new(
            self.cx + d.dot(self.right) * k * self.aspect,
            self.cy - d.dot(self.up) * k,
            z,
        )
    }

    pub fn ground(&self, c: f32, r: f32, h: f32) -> Option<V3> {
        let dir = norm(
            self.fwd + self.right * ((c - self.cx) / (self.focal * self.aspect))
                - self.up * ((r - self.cy) / self.focal),
            V3::new(0.0, -1.0, 0.0),
        );
        if dir.y >= -1e-4 {
            return None;
        }
        let t = (h - self.pos.y) / dir.y;
        (t > 0.0).then(|| self.pos + dir * t)
    }

    pub fn wall(&self, c: f32, r: f32, w: f32) -> Option<V3> {
        let dir = norm(
            self.fwd + self.right * ((c - self.cx) / (self.focal * self.aspect))
                - self.up * ((r - self.cy) / self.focal),
            V3::new(0.0, 0.0, -1.0),
        );
        if dir.z >= -1e-4 {
            return None;
        }
        let t = (w - self.pos.z) / dir.z;
        (t > 0.0).then(|| self.pos + dir * t)
    }
}

pub mod mat {
    pub const EMPTY: u8 = 0;
    pub const DIRECT: u8 = 1;
    pub const SOLID: u8 = 2;
    pub const GLOW: u8 = 3;
}

#[derive(Copy, Clone)]
pub struct Vtx {
    pub s: V3,
    pub lum: f32,
}

pub struct CellBuffer {
    pub cols: usize,
    pub rows: usize,
    pub depth: Vec<f32>,
    pub mat: Vec<u8>,
    pub oid: Vec<u16>,
    pub face: Vec<u16>,
    pub lum: Vec<f32>,
    pub base: Vec<V3>,
    pub glyph: Vec<u8>,
    pub color: Vec<V3>,
}

impl CellBuffer {
    pub fn new(cols: usize, rows: usize) -> Self {
        let count = cols * rows;
        Self {
            cols,
            rows,
            depth: vec![f32::MAX; count],
            mat: vec![0; count],
            oid: vec![0; count],
            face: vec![0; count],
            lum: vec![0.0; count],
            base: vec![V3::ZERO; count],
            glyph: vec![0; count],
            color: vec![V3::ZERO; count],
        }
    }

    pub fn clear(&mut self) {
        self.depth.fill(f32::MAX);
        self.mat.fill(0);
        self.oid.fill(0);
        self.face.fill(0);
        self.glyph.fill(0);
        self.color.fill(V3::ZERO);
    }

    #[inline(always)]
    pub fn plot(&mut self, s: V3, g: u8, c: V3, m: u8) {
        if s.x < 0.0 || s.y < 0.0 || s.x >= self.cols as f32 || s.y >= self.rows as f32 {
            return;
        }
        let i = (s.y as usize) * self.cols + (s.x as usize);
        if s.z >= self.depth[i] {
            return;
        }
        self.depth[i] = s.z;
        self.mat[i] = m;
        self.oid[i] = 0;
        self.glyph[i] = g;
        self.color[i] = c;
    }

    pub fn stroke(&mut self, a: V3, b: V3, c: V3, g: u8) {
        let dx = b.x - a.x;
        let dy = b.y - a.y;
        if !dx.is_finite() || !dy.is_finite() {
            return;
        }
        let span = dx.abs().max(dy.abs());
        if span > 2000.0 {
            return;
        }
        let n = (span.ceil() as usize).max(1);
        let ch = if g != 0 { g } else { stroke_glyph(dx, dy) };
        for k in 0..=n {
            let t = k as f32 / n as f32;
            self.plot(
                V3::new(a.x + dx * t, a.y + dy * t, a.z + (b.z - a.z) * t),
                ch,
                c,
                mat::DIRECT,
            );
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn tri(&mut self, a: Vtx, b: Vtx, c: Vtx, col: V3, m: u8, id: u16, f: u16) {
        let (x0, y0) = (a.s.x, a.s.y);
        let (x1, y1) = (b.s.x, b.s.y);
        let (x2, y2) = (c.s.x, c.s.y);
        let area = (x1 - x0) * (y2 - y0) - (x2 - x0) * (y1 - y0);
        if area.abs() <= 1e-5 || !area.is_finite() {
            return;
        }
        let c0 = ((x0.min(x1).min(x2) - 0.5).ceil() as isize).max(0) as usize;
        let c1 = ((x0.max(x1).max(x2) - 0.5).floor() as isize).min(self.cols as isize - 1);
        let r0 = ((y0.min(y1).min(y2) - 0.5).ceil() as isize).max(0) as usize;
        let r1 = ((y0.max(y1).max(y2) - 0.5).floor() as isize).min(self.rows as isize - 1);
        if c1 < 0 || r1 < 0 || c0 > c1 as usize || r0 > r1 as usize {
            return;
        }
        let c1 = c1 as usize;
        let r1 = r1 as usize;
        let inv = 1.0 / area;
        let eps = -1e-4f32;
        for r in r0..=r1 {
            let py = r as f32 + 0.5;
            for cc in c0..=c1 {
                let px = cc as f32 + 0.5;
                let w0 = ((x1 - px) * (y2 - py) - (x2 - px) * (y1 - py)) * inv;
                let w1 = ((x2 - px) * (y0 - py) - (x0 - px) * (y2 - py)) * inv;
                let w2 = 1.0 - w0 - w1;
                if w0 < eps || w1 < eps || w2 < eps {
                    continue;
                }
                let z = w0 * a.s.z + w1 * b.s.z + w2 * c.s.z;
                let i = r * self.cols + cc;
                if z >= self.depth[i] {
                    continue;
                }
                self.depth[i] = z;
                self.mat[i] = m;
                self.oid[i] = id;
                self.face[i] = f;
                self.lum[i] = w0 * a.lum + w1 * b.lum + w2 * c.lum;
                self.base[i] = col;
            }
        }
    }

    pub fn edge(&self, c: usize, r: usize) -> (bool, bool, f32, f32) {
        let i = r * self.cols + c;
        let id = self.oid[i];
        let z = self.depth[i];
        let f = self.face[i];
        let mi = self.mat[i];
        let mut crease = false;

        let mut inside = |dc: isize, dr: isize| -> f32 {
            let cc = c as isize + dc;
            let rr = r as isize + dr;
            if cc < 0 || rr < 0 || cc >= self.cols as isize || rr >= self.rows as isize {
                return 1.0;
            }
            let j = (rr as usize) * self.cols + (cc as usize);
            if self.oid[j] == id && self.mat[j] == mi {
                if self.face[j] != f && dc >= 0 && dr >= 0 {
                    crease = true;
                }
                return 1.0;
            }
            if self.mat[j] != mat::EMPTY && self.depth[j] < z - 0.02 {
                return 1.0;
            }
            0.0
        };

        let l = inside(-1, 0);
        let rt = inside(1, 0);
        let u = inside(0, -1);
        let d = inside(0, 1);
        let ul = inside(-1, -1);
        let ur = inside(1, -1);
        let dl = inside(-1, 1);
        let dr = inside(1, 1);
        let rim = l == 0.0 || rt == 0.0 || u == 0.0 || d == 0.0;
        let gx = (ur + 2.0 * rt + dr) - (ul + 2.0 * l + dl);
        let gy = (dl + 2.0 * d + dr) - (ul + 2.0 * u + ur);
        (rim, crease, gx, gy)
    }
}

#[inline(always)]
pub fn stroke_glyph(dx: f32, dy: f32) -> u8 {
    let ax = dx.abs();
    let ay = dy.abs();
    if ay < 0.42 * ax {
        b'-'
    } else if ax < 0.42 * ay {
        b'|'
    } else if dx * dy < 0.0 {
        b'/'
    } else {
        b'\\'
    }
}

#[inline(always)]
pub fn rim_glyph(gx: f32, gy: f32) -> u8 {
    let tx = -gy;
    let ty = gx;
    let ax = tx.abs();
    let ay = ty.abs();
    if ay < 0.42 * ax {
        if gy > 0.0 {
            b'_'
        } else {
            b'-'
        }
    } else if ax < 0.42 * ay {
        b'|'
    } else if tx * ty < 0.0 {
        b'/'
    } else {
        b'\\'
    }
}

#[derive(Copy, Clone)]
pub struct Box3 {
    pub c: V3,
    pub h: V3,
    pub ax: V3,
    pub ay: V3,
    pub az: V3,
}

impl Box3 {
    pub fn axis_aligned(c: V3, h: V3) -> Self {
        Self {
            c,
            h,
            ax: V3::new(1.0, 0.0, 0.0),
            ay: V3::new(0.0, 1.0, 0.0),
            az: V3::new(0.0, 0.0, 1.0),
        }
    }
}

pub fn draw_box<F: Fn(V3, V3) -> f32>(
    b: Box3,
    buf: &mut CellBuffer,
    cam: &Camera,
    color: V3,
    oid: u16,
    m: u8,
    light: &F,
) {
    let sx = b.ax * b.h.x;
    let sy = b.ay * b.h.y;
    let sz = b.az * b.h.z;
    let mut p = [V3::ZERO; 8];
    for (k, slot) in p.iter_mut().enumerate() {
        let kx = if k & 1 == 0 { -1.0 } else { 1.0 };
        let ky = if k & 2 == 0 { -1.0 } else { 1.0 };
        let kz = if k & 4 == 0 { -1.0 } else { 1.0 };
        *slot = b.c + sx * kx + sy * ky + sz * kz;
    }
    let faces: [([usize; 4], V3); 6] = [
        ([1, 3, 7, 5], b.ax),
        ([0, 4, 6, 2], -b.ax),
        ([2, 6, 7, 3], b.ay),
        ([0, 1, 5, 4], -b.ay),
        ([4, 5, 7, 6], b.az),
        ([0, 2, 3, 1], -b.az),
    ];
    for (fi, (q, n)) in faces.iter().enumerate() {
        let mid = (p[q[0]] + p[q[2]]) * 0.5;
        if n.dot(cam.pos - mid) <= 0.0 {
            continue;
        }
        let mut v = [Vtx {
            s: V3::ZERO,
            lum: 0.0,
        }; 4];
        for (vi, &idx) in q.iter().enumerate() {
            let corner = norm(p[idx] - b.c, *n);
            let vn = norm(*n * 0.7 + corner * 0.3, *n);
            v[vi] = Vtx {
                s: cam.project(p[idx]),
                lum: light(p[idx], vn),
            };
        }
        let f = (fi + 1) as u16;
        buf.tri(v[0], v[1], v[2], color, m, oid, f);
        buf.tri(v[0], v[2], v[3], color, m, oid, f);
    }
}
