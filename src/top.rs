use std::collections::{BTreeSet, HashMap};
use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::PathBuf;

use crate::agents::Footprint;
use crate::fs::{exists, expand, is_dir, tilde};
use crate::json::{now_secs, Json};

#[derive(Clone, Debug)]
pub struct Eater {
    pub path: String,
    pub bytes: i64,
    pub files: usize,
}

impl Eater {
    pub fn to_json(&self) -> Json {
        Json::obj()
            .with("path", self.path.clone())
            .with("bytes", self.bytes)
            .with("files", self.files)
    }
}

#[derive(Default, Clone)]
struct Node {
    bytes: i64,
    files: usize,
    kids: HashMap<String, Node>,
}

pub struct Top;

impl Top {
    pub fn agent_roots(fp: &Footprint) -> Vec<String> {
        let mut set = BTreeSet::new();
        for (h, _) in Footprint::HOMES {
            let eh = expand(h);
            if is_dir(&eh) {
                set.insert(eh);
            }
        }
        for w in fp.deep_workspaces() {
            if is_dir(&w.path) {
                set.insert(w.path.clone());
            }
        }
        for k in fp.scratch_refs.keys() {
            if exists(k) {
                set.insert(k.clone());
            }
        }
        for w in &fp.workspaces {
            if w.broad {
                let gd = format!("{}/.git", w.path);
                if is_dir(&gd) {
                    set.insert(gd);
                }
            }
        }
        let sorted: Vec<String> = set.into_iter().collect();
        sorted
            .iter()
            .filter(|r| {
                !sorted
                    .iter()
                    .any(|other| other != *r && r.starts_with(&format!("{}/", other)))
            })
            .cloned()
            .collect()
    }

    pub fn eaters(
        hours: f64,
        limit: usize,
        roots: &[String],
        progress: &mut dyn FnMut(&str),
    ) -> Vec<Eater> {
        let since = now_secs() - hours * 3600.0;
        let mut root = Node::default();

        for r in roots {
            progress(&format!("sniffing {}", tilde(r)));
            let Ok(rmeta) = fs::symlink_metadata(r) else {
                continue;
            };
            let root_dev = rmeta.dev();

            let mut record_file = |path_str: &str, m: &fs::Metadata| {
                if (m.mtime() as f64) < since || m.blocks() == 0 {
                    return;
                }
                let b = (m.blocks() as i64).saturating_mul(512);
                root.bytes += b;
                root.files += 1;
                let comps: Vec<&str> = path_str
                    .split('/')
                    .filter(|s| !s.is_empty())
                    .collect();
                let dir_comps = if comps.len() > 1 {
                    &comps[..comps.len() - 1]
                } else {
                    &comps[..]
                };
                let mut cur = &mut root;
                for comp in dir_comps.iter().take(12) {
                    cur = cur.kids.entry((*comp).to_string()).or_default();
                    cur.bytes += b;
                    cur.files += 1;
                }
            };

            if !rmeta.file_type().is_dir() {
                record_file(r, &rmeta);
                continue;
            }

            let mut stack = vec![PathBuf::from(r)];
            while let Some(dir) = stack.pop() {
                let Ok(rd) = fs::read_dir(&dir) else { continue };
                for entry in rd.flatten() {
                    let p = entry.path();
                    let Ok(m) = fs::symlink_metadata(&p) else {
                        continue;
                    };
                    if m.dev() != root_dev {
                        continue;
                    }
                    let ft = m.file_type();
                    if ft.is_dir() {
                        stack.push(p);
                    } else if ft.is_file() {
                        record_file(&p.to_string_lossy(), &m);
                    }
                }
            }
        }

        if root.bytes == 0 {
            return Vec::new();
        }

        fn descend(mut path: String, mut cur: Node) -> (String, Node) {
            loop {
                let Some((best_k, best_b)) = cur
                    .kids
                    .iter()
                    .max_by_key(|(_, v)| v.bytes)
                    .map(|(k, v)| (k.clone(), v.bytes))
                else {
                    break;
                };
                if (best_b as f64) >= 0.7 * (cur.bytes as f64) && !cur.kids.is_empty() {
                    let child = cur.kids.remove(&best_k).unwrap();
                    path = format!("{}/{}", path, best_k);
                    cur = child;
                    if cur.kids.is_empty() {
                        break;
                    }
                } else {
                    break;
                }
            }
            if path.is_empty() {
                path = "/".to_string();
            }
            (path, cur)
        }

        let mut rows: Vec<(String, Node)> = vec![descend(String::new(), root.clone())];
        let min_row = (50 * 1_048_576i64).max(root.bytes / 200);

        while rows.len() < limit {
            let Some(i) = rows
                .iter()
                .enumerate()
                .filter(|(_, (_, n))| !n.kids.is_empty())
                .max_by_key(|(_, (_, n))| n.bytes)
                .map(|(idx, _)| idx)
            else {
                break;
            };
            let (p, n) = rows.remove(i);
            let base = if p == "/" { String::new() } else { p.clone() };
            let kids: Vec<(String, Node)> = n
                .kids
                .into_iter()
                .filter(|(_, v)| v.bytes >= min_row)
                .map(|(k, v)| descend(format!("{}/{}", base, k), v))
                .collect();
            if kids.is_empty() {
                rows.push((
                    p,
                    Node {
                        bytes: n.bytes,
                        files: n.files,
                        kids: HashMap::new(),
                    },
                ));
                continue;
            }
            let covered: i64 = kids.iter().map(|(_, kn)| kn.bytes).sum();
            rows.extend(kids);
            if n.bytes - covered >= min_row {
                rows.push((
                    format!("{}/…other", base),
                    Node {
                        bytes: n.bytes - covered,
                        files: n.files,
                        kids: HashMap::new(),
                    },
                ));
            }
        }

        rows.sort_by(|a, b| b.1.bytes.cmp(&a.1.bytes));
        rows.into_iter()
            .take(limit)
            .map(|(path, node)| Eater {
                path,
                bytes: node.bytes,
                files: node.files,
            })
            .collect()
    }
}
