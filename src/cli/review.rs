use balle_core::compactor::Compactor;
use balle_core::directive::Directive;
use balle_core::fs::{exists, tilde, DiskStatus, OpenFiles};
use balle_core::ledger::{Event, EventKind, Ledger};
use balle_core::mascot::{Face, Pose};
use balle_core::model::{Advisory, Candidate, Proof, Tier};
use balle_core::prefs::Prefs;
use balle_core::scanner::fmt_bytes;
use balle_core::sys::format_local_mmm_d;

use crate::cli::art::Art;
use crate::cli::term::{pad, short, vis, wrap, Screen, T};

fn mechanical_label(check: &str) -> Option<&'static str> {
    match check {
        "agent" => Some("agent-made"),
        "quiet" => Some("quiet 24h+"),
        "idle" => Some("not open"),
        "git" => Some("pushed"),
        "unprotected" => Some("unprotected"),
        "writer" => Some("no git running"),
        "unreachable" => Some("unreferenced"),
        "regenerable" => Some("reinstallable"),
        "writable" => Some("writable"),
        _ => None,
    }
}

fn chip(p: &Proof) -> String {
    if p.check == "quiet" {
        // e.g. "newest file inside is 3d old (...)"
        for word in p.detail.split_whitespace() {
            let ok_unit = word.ends_with('m') || word.ends_with('h') || word.ends_with('d');
            if ok_unit
                && word.len() >= 2
                && word[..word.len() - 1].chars().all(|c| c.is_ascii_digit())
            {
                return format!("quiet {}", word);
            }
        }
        if p.detail.contains("older than") {
            return "all 24h+ old".to_string();
        }
    }
    mechanical_label(&p.check)
        .map(String::from)
        .unwrap_or_else(|| p.check.clone())
}

#[derive(Clone)]
enum ReviewState {
    Open,
    Done(i64, bool),
    Skipped,
    Never,
    Gone,
    Failed(String),
}

pub fn review(pool: Vec<Candidate>) {
    let mut items: Vec<Candidate> = pool
        .into_iter()
        .filter(|c| c.cleared() && c.action.touched().iter().any(|p| exists(p)))
        .collect();
    items.sort_by(|a, b| {
        let ja = i32::from(a.tier == Tier::Judgment);
        let jb = i32::from(b.tier == Tier::Judgment);
        (ja, -a.bytes).cmp(&(jb, -b.bytes))
    });
    if items.is_empty() {
        println!("{}", T::dim("  nothing to review."));
        return;
    }

    let mut st = vec![ReviewState::Open; items.len()];
    let mut i = 0usize;
    let mut expanded = false;
    let mut flash = String::new();
    let dir = Directive::load();
    let declined = Prefs::declined(60.0);
    let open = OpenFiles::load();
    let before = DiskStatus::current().free;

    let build_card = |k: usize, st: &[ReviewState], expanded: bool| -> Vec<String> {
        let c = &items[k];
        let w = T::width().saturating_sub(4);
        let mut lines = Vec::new();
        let progress: String = (0..items.len())
            .map(|j| match st[j] {
                ReviewState::Done(_, _) => T::green("■"),
                ReviewState::Skipped | ReviewState::Never | ReviewState::Gone => T::dim("■"),
                ReviewState::Failed(_) => T::red("■"),
                ReviewState::Open => {
                    if j == k {
                        T::rust("■")
                    } else {
                        T::dim("□")
                    }
                }
            })
            .collect();
        lines.push(String::new());
        lines.push(format!(
            "  {}{}{}",
            T::bold("review"),
            T::dim(&format!("  {} of {}   ", k + 1, items.len())),
            progress
        ));
        lines.push(String::new());

        let art = Art::big(Face::Happy, Pose::Normal);
        let touched = c.action.touched();
        let display_path = if c.path.ends_with(" places") {
            touched.first().map(|s| s.as_str()).unwrap_or(&c.path)
        } else {
            c.path.as_str()
        };
        let mut head = vec![
            format!("{}  {}", T::bold(&fmt_bytes(c.bytes)), T::bold(&c.title)),
            T::sand(&short(&tilde(display_path), w.saturating_sub(18))),
            T::dim(&format!(
                "{} · {}",
                c.agent.label(),
                if c.tier == Tier::Judgment {
                    "your call"
                } else {
                    Art::tier_badge(c.tier)
                }
            )),
        ];
        match &st[k] {
            ReviewState::Done(b, held) => head.push(T::green(&if *held {
                format!(
                    "✓ moved to holding ({}), balle rescue brings it back",
                    fmt_bytes(*b)
                )
            } else {
                format!("✓ cleaned, freed {}", fmt_bytes(*b))
            })),
            ReviewState::Skipped => head.push(T::dim("skipped")),
            ReviewState::Never => {
                head.push(T::dim("skipped, and balle won't propose this path again"))
            }
            ReviewState::Gone => head.push(T::dim("already gone, nothing to do")),
            ReviewState::Failed(n) => {
                head.push(format!("{}{}", T::red("✗ not cleaned: "), T::dim(n)))
            }
            ReviewState::Open => {
                if let Some(&d) = declined.get(&c.path) {
                    head.push(T::yellow(&format!(
                        "you skipped this on {}",
                        format_local_mmm_d(d)
                    )));
                }
            }
        }
        for l in Art::beside(&art, &head, 14, 0).split('\n') {
            lines.push(l.to_string());
        }
        lines.push(String::new());

        let notes: Vec<&str> = c
            .proofs
            .iter()
            .filter(|p| mechanical_label(&p.check).is_none() && p.ok)
            .map(|p| p.detail.as_str())
            .collect();
        lines.push(format!("  {}{}", T::rust("▣ "), T::bold("why it's safe")));
        let why_list: Vec<&str> = if notes.is_empty() {
            vec![c.why.as_str()]
        } else {
            notes
        };
        for n in why_list {
            for l in wrap(n, w.saturating_sub(4)) {
                lines.push(format!("    {}", l));
            }
        }
        if let Some(ag) = c.proofs.iter().find(|p| p.check == "agent") {
            for l in wrap(&ag.detail, w.saturating_sub(4)) {
                lines.push(format!("    {}", T::dim(&l)));
            }
        }
        lines.push(String::new());

        let chips: Vec<String> = c
            .proofs
            .iter()
            .filter(|p| mechanical_label(&p.check).is_some())
            .map(|p| {
                format!(
                    "{}{}",
                    if p.ok { T::green("✓ ") } else { T::red("✗ ") },
                    T::dim(&chip(p))
                )
            })
            .collect();
        let mut chip_line = String::from("    ");
        let mut shown = 0usize;
        for ch in &chips {
            let more = chips.len().saturating_sub(shown + 1);
            let tail = if more > 0 {
                T::dim(&format!("  +{}", more))
            } else {
                String::new()
            };
            if vis(&chip_line) + vis(ch) + vis(&tail) + 3 > w {
                chip_line.push_str(&T::dim(&format!("  +{}", chips.len() - shown)));
                break;
            }
            if shown > 0 {
                chip_line.push_str("   ");
            }
            chip_line.push_str(ch);
            shown += 1;
        }
        lines.push(chip_line);

        if expanded {
            lines.push(String::new());
            lines.push(format!("  {}{}", T::rust("▣ "), T::bold("details")));
            for p in &c.proofs {
                for (j, l) in wrap(&p.detail, w.saturating_sub(18)).into_iter().enumerate() {
                    let prefix = if j == 0 {
                        pad(&T::dim(&p.check), 12, false)
                    } else {
                        " ".repeat(12)
                    };
                    lines.push(format!("    {}{}", prefix, l));
                }
            }
            lines.push(format!(
                "    {}{}",
                pad(&T::dim("paths"), 12, false),
                touched.len()
            ));
            for p in touched.iter().take(8) {
                lines.push(format!(
                    "{}{}",
                    " ".repeat(16),
                    T::sand(&short(&tilde(p), w.saturating_sub(16)))
                ));
            }
            if touched.len() > 8 {
                lines.push(format!(
                    "{}{}",
                    " ".repeat(16),
                    T::dim(&format!("+{} more", touched.len() - 8))
                ));
            }
            if let Some(ref np) = c.newest_path {
                if !np.is_empty() {
                    lines.push(format!(
                        "    {}{}",
                        pad(&T::dim("newest"), 12, false),
                        short(&tilde(np), w.saturating_sub(16))
                    ));
                }
            }
            lines.push(format!(
                "    {}{}{}",
                pad(&T::dim("id"), 12, false),
                c.id,
                T::dim(&format!("  ·  rule {}", c.rule))
            ));
        }
        lines
    };

    Screen::enter();
    Screen::with_keys(|key| loop {
        let keys_footer = format!(
            "  {}{}{}{}{}{}{}{}{}{}{}{}",
            T::bold("c"),
            T::dim(" clean up   "),
            T::bold("n"),
            T::dim(" skip   "),
            T::bold("x"),
            T::dim(" never   "),
            T::bold("space"),
            T::dim(if expanded { " less   " } else { " details   " }),
            T::bold("← →"),
            T::dim(" move   "),
            T::bold("q"),
            T::dim(" done")
        );
        let footer = vec![
            if flash.is_empty() {
                String::new()
            } else {
                format!("  {}", flash)
            },
            keys_footer,
        ];
        Screen::paint(&build_card(i, &st, expanded), &footer);
        flash.clear();

        let k = key();
        let next_idx = |cur: usize, st: &[ReviewState]| -> usize {
            if let Some(n) =
                ((cur + 1)..items.len()).find(|&idx| matches!(st[idx], ReviewState::Open))
            {
                n
            } else if cur + 1 < items.len() {
                cur + 1
            } else {
                cur
            }
        };

        match k.as_str() {
            "c" => {
                if !matches!(st[i], ReviewState::Open) {
                    i = next_idx(i, &st);
                    continue;
                }
                let c = &items[i];
                Screen::paint(
                    &build_card(i, &st, expanded),
                    &[
                        format!(
                            "  {}{}",
                            T::yellow("? "),
                            T::bold(&format!(
                                "delete {}: {}",
                                fmt_bytes(c.bytes),
                                short(&c.title, T::width().saturating_sub(30))
                            ))
                        ),
                        format!(
                            "  {}{}",
                            T::bold("enter"),
                            T::dim(" confirm   any other key cancels")
                        ),
                    ],
                );
                if key() != "enter" {
                    flash = T::dim("cancelled");
                    continue;
                }
                Screen::paint(
                    &build_card(i, &st, expanded),
                    &[
                        format!("  {}cleaning up {}…", T::rust("⠿ "), c.title),
                        String::new(),
                    ],
                );
                Ledger::append(
                    Event::new(EventKind::Approved)
                        .with_rule(c.rule.clone())
                        .with_path(c.path.clone())
                        .with_bytes(c.bytes)
                        .with_agent(c.agent),
                );
                let o = Compactor::run(c, false, false, &dir, Some(&open));
                st[i] = if o.ok {
                    ReviewState::Done(if o.held { c.bytes } else { o.freed }, o.held)
                } else if o.note == "already gone" {
                    ReviewState::Gone
                } else {
                    ReviewState::Failed(o.note.clone())
                };
                flash = if o.ok {
                    format!(
                        "{}{}",
                        T::green("✓ "),
                        if o.held {
                            format!("held {}", fmt_bytes(c.bytes))
                        } else {
                            format!("freed {}", fmt_bytes(o.freed))
                        }
                    )
                } else {
                    format!("{}{}", T::red("✗ "), o.note)
                };
                i = next_idx(i, &st);
            }
            "n" | "s" => {
                if matches!(st[i], ReviewState::Open) {
                    let c = &items[i];
                    Ledger::append(
                        Event::new(EventKind::Declined)
                            .with_rule(c.rule.clone())
                            .with_path(c.path.clone())
                            .with_bytes(c.bytes)
                            .with_agent(c.agent),
                    );
                    st[i] = ReviewState::Skipped;
                }
                i = next_idx(i, &st);
            }
            "x" => {
                if matches!(st[i], ReviewState::Open) {
                    let c = &items[i];
                    Ledger::append(
                        Event::new(EventKind::Declined)
                            .with_rule(c.rule.clone())
                            .with_path(c.path.clone())
                            .with_bytes(c.bytes)
                            .with_agent(c.agent),
                    );
                    let mut d = Directive::load();
                    for p in c.action.touched() {
                        let tp = tilde(&p);
                        if !d.protect.contains(&tp) {
                            d.protect.push(tp);
                        }
                    }
                    let _ = d.save();
                    st[i] = ReviewState::Never;
                    flash = T::dim(
                        "protected: balle won't propose it again (balle directive unprotect to undo)",
                    );
                }
                i = next_idx(i, &st);
            }
            "space" | "d" | "e" => expanded = !expanded,
            "right" | "l" | "down" | "j" => i = (i + 1).min(items.len() - 1),
            "left" | "h" | "up" | "k" => i = i.saturating_sub(1),
            "q" | "esc" | "ctrl-c" => break,
            _ => continue,
        }

        if st.iter().all(|s| !matches!(s, ReviewState::Open)) {
            Screen::paint(
                &build_card(i, &st, expanded),
                &[
                    format!("  {}", T::green("all reviewed.")),
                    T::dim("  any key to finish"),
                ],
            );
            let _ = key();
            break;
        }
    });
    Screen::leave();

    let mut freed = 0i64;
    let mut held = 0i64;
    let mut cleaned = 0usize;
    let mut skipped = 0usize;
    for s in &st {
        match s {
            ReviewState::Done(b, h) => {
                cleaned += 1;
                if *h {
                    held += *b;
                } else {
                    freed += *b;
                }
            }
            ReviewState::Skipped | ReviewState::Never => skipped += 1,
            _ => {}
        }
    }
    let now = DiskStatus::current().free;
    if cleaned == 0 && skipped == 0 {
        println!("{}", T::dim("  nothing changed."));
        return;
    }
    let mut line = format!(
        "  {}{}{}",
        T::green("✓ "),
        T::bold(&format!("cleaned {}", cleaned)),
        T::dim(&format!(", skipped {}", skipped))
    );
    if freed > 0 || now > before {
        line.push_str(&format!(
            "{}{}",
            T::dim(" · freed "),
            T::bold(&fmt_bytes(freed.max(now - before)))
        ));
    }
    if held > 0 {
        line.push_str(&T::dim(&format!(
            " · {} in holding (balle rescue)",
            fmt_bytes(held)
        )));
    }
    line.push_str(&T::dim(&format!(" · {} free now", fmt_bytes(now))));
    println!("{}", line);
    if skipped > 0 {
        println!(
            "{}",
            T::dim("  balle remembers what you skip and won't push it again.")
        );
    }
}

pub fn show_leaks(advs: &[Advisory]) {
    if advs.is_empty() {
        return;
    }
    let w = T::width().saturating_sub(6);
    let mut lines = vec![
        String::new(),
        format!(
            "  {}{}",
            T::bold("why your disk keeps filling up"),
            T::dim("  · balle cleans the mess; these stop it coming back")
        ),
        String::new(),
    ];
    for (n, a) in advs.iter().enumerate() {
        for (j, l) in wrap(&a.title, w).into_iter().enumerate() {
            let pre = if j == 0 {
                format!("  {}", T::yellow(&format!("{}. ", n + 1)))
            } else {
                "     ".to_string()
            };
            lines.push(format!("{}{}", pre, T::bold(&l)));
        }
        if !a.detail.is_empty() {
            for l in wrap(&a.detail, w) {
                lines.push(format!("     {}", T::dim(&l)));
            }
        }
        for (j, l) in wrap(&a.fix, w.saturating_sub(2)).into_iter().enumerate() {
            let pre = if j == 0 {
                format!("     {}", T::plant("→ "))
            } else {
                "       ".to_string()
            };
            lines.push(format!("{}{}", pre, l));
        }
        lines.push(String::new());
    }

    let mut top = 0usize;
    Screen::enter();
    Screen::with_keys(|key| loop {
        let room = Screen::height().saturating_sub(3);
        let slice: Vec<String> = lines.iter().skip(top).take(room).cloned().collect();
        Screen::paint(
            &slice,
            &[
                String::new(),
                format!(
                    "  {}{}{}{}",
                    T::bold("↑ ↓"),
                    T::dim(" scroll   "),
                    T::bold("q"),
                    T::dim(" back")
                ),
            ],
        );
        match key().as_str() {
            "down" | "j" | "space" => top = (top + 1).min(lines.len().saturating_sub(room)),
            "up" | "k" => top = top.saturating_sub(1),
            "q" | "esc" | "ctrl-c" | "enter" => break,
            _ => continue,
        }
    });
    Screen::leave();
}
