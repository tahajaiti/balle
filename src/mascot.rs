use std::collections::HashMap;

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Face {
    Happy,
    Fine,
    Worried,
    Panic,
    Sleepy,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Pose {
    Normal,
    Blink,
    LookLeft,
    LookRight,
    Read,
    Sweep,
    Scan,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct Rgb {
    pub r: u8,
    pub g: u8,
    pub b: u8,
}

impl Rgb {
    pub const fn new(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b }
    }
    pub const fn gray(v: u8) -> Self {
        Self { r: v, g: v, b: v }
    }
}

pub struct Mascot;

impl Mascot {
    pub const BASE: [&'static str; 9] = [
        "..LLLLLLL..",
        ".LVVVVVVVL.",
        ".LVEVVVEVL.",
        ".LVVVVVVVL.",
        "..LLLLLLL..",
        "...GGGGG...",
        "..aGYGGGa..",
        "..aGGGGGa..",
        "...GGGGG...",
    ];

    pub const THEMES: [&'static str; 5] =
        ["standard", "noir", "cyberpunk", "martian", "contrast"];

    pub fn palette(face: Face, theme: &str) -> HashMap<char, Rgb> {
        let eye = match face {
            Face::Panic => Rgb::new(215, 0, 0),
            Face::Sleepy => Rgb::gray(58),
            _ => Rgb::gray(238),
        };
        let mut p = HashMap::new();
        p.insert('L', Rgb::gray(168));
        p.insert('l', Rgb::gray(118));
        p.insert('V', Rgb::gray(18));
        p.insert('E', eye);
        p.insert('G', Rgb::gray(138));
        p.insert('Y', Rgb::new(255, 215, 0));
        p.insert('a', Rgb::gray(168));
        p.insert('K', Rgb::new(135, 95, 0));
        p.insert('P', Rgb::gray(238));
        p.insert('S', Rgb::new(215, 175, 95));
        p.insert('C', Rgb::new(0, 255, 255));

        match theme {
            "noir" => {
                p.insert('Y', Rgb::gray(238));
                p.insert('K', Rgb::gray(78));
                p.insert('S', Rgb::gray(198));
                p.insert('C', Rgb::gray(238));
            }
            "cyberpunk" => {
                p.insert('L', Rgb::new(175, 0, 255));
                p.insert('a', Rgb::new(175, 0, 255));
                p.insert('G', Rgb::gray(58));
                p.insert('Y', Rgb::new(255, 0, 175));
                if face != Face::Panic {
                    p.insert('E', Rgb::new(0, 255, 255));
                }
            }
            "martian" => {
                p.insert('L', Rgb::new(215, 95, 0));
                p.insert('a', Rgb::new(215, 95, 0));
                p.insert('G', Rgb::new(135, 95, 0));
                p.insert('V', Rgb::new(95, 0, 0));
                p.insert('Y', Rgb::new(255, 175, 0));
                if face != Face::Panic {
                    p.insert('E', Rgb::new(255, 175, 0));
                }
            }
            "contrast" => {
                p.insert('L', Rgb::gray(238));
                p.insert('a', Rgb::gray(238));
                p.insert('V', Rgb::new(0, 0, 0));
                p.insert('G', Rgb::gray(168));
                p.insert('Y', Rgb::new(255, 255, 0));
                if face != Face::Panic {
                    p.insert('E', Rgb::new(255, 255, 0));
                }
            }
            _ => {}
        }
        p
    }

    pub fn pixels(face: Face, theme: &str, pose: Pose) -> Vec<Vec<Option<Rgb>>> {
        let mut rows: Vec<Vec<char>> = Self::BASE.iter().map(|r| r.chars().collect()).collect();
        let mut set_eyes = |row: usize, cols: &[usize], c: char| {
            rows[2][3] = 'V';
            rows[2][7] = 'V';
            for &x in cols {
                rows[row][x] = c;
            }
        };
        match pose {
            Pose::Normal => {}
            Pose::Blink => set_eyes(2, &[3, 7], 'l'),
            Pose::LookLeft => set_eyes(2, &[2, 6], 'E'),
            Pose::LookRight => set_eyes(2, &[4, 8], 'E'),
            Pose::Read => {
                set_eyes(3, &[3, 7], 'E');
                rows[6] = "..aKPPPKa..".chars().collect();
                rows[7] = "..aKPPPKa..".chars().collect();
            }
            Pose::Scan => set_eyes(2, &[3, 7], 'C'),
            Pose::Sweep => {
                for r in &mut rows {
                    r.push('.');
                    r.push('.');
                }
                rows[5][11] = 'K';
                rows[6][10] = 'K';
                rows[7][10] = 'K';
                rows[8][9] = 'S';
                rows[8][10] = 'S';
                rows[8][11] = 'S';
                rows[6][8] = 'a';
            }
        }
        if face == Face::Sleepy && pose != Pose::Read {
            rows[2][3] = 'l';
            rows[2][7] = 'l';
        }
        let pal = Self::palette(face, theme);
        rows.into_iter()
            .map(|r| r.into_iter().map(|ch| pal.get(&ch).copied()).collect())
            .collect()
    }

    pub fn colors(face: Face, theme: &str) -> HashMap<char, Rgb> {
        Self::palette(face, theme)
    }

    pub fn face(free: i64, total: i64, floor_gb: f64) -> Face {
        let fr = free as f64 / 1e9;
        let used = if total > 0 {
            1.0 - (free as f64 / total as f64)
        } else {
            0.0
        };
        if fr < floor_gb / 4.0 || used > 0.98 {
            Face::Panic
        } else if fr < floor_gb || used > 0.92 {
            Face::Worried
        } else if used > 0.80 {
            Face::Fine
        } else {
            Face::Happy
        }
    }
}
