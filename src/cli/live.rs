use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use balle_core::compactor::{Compactor, Holding};
use balle_core::directive::Directive;
use balle_core::fs::{DiskStatus, OpenFiles};
use balle_core::json::now_secs;
use balle_core::ledger::{Event, EventKind, Ledger};
use balle_core::model::{Candidate, Tier};
use balle_core::scanner::{fmt_bytes, LastScan, Scanner};
use balle_core::sys::{
    self, format_local_hhmm, Termios, ECHO, ICANON, STDIN_FILENO, TCSANOW, VMIN, VTIME,
};

use crate::cli::term::{set_saved_termios, short, Spinner, T};
use crate::Args;

struct LiveState {
    ready: Vec<Candidate>,
    sweeping: bool,
    next_sweep: Instant,
}

pub fn cmd_live(_a: &Args, sweep_now: bool) {
    if !T::tty() {
        crate::fail("balle live needs a terminal. for background patrol: balle install");
    }
    let dir = Directive::load();
    let every = Duration::from_secs(600);
    let start_free = DiskStatus::current().free;
    let mut last_minute = (Instant::now(), start_free);

    let initial_ready: Vec<Candidate> = LastScan::load()
        .into_iter()
        .filter(|c| c.cleared() && c.tier != Tier::Judgment && !c.needs_force)
        .collect();

    let state = Arc::new(Mutex::new(LiveState {
        ready: initial_ready,
        sweeping: false,
        next_sweep: if sweep_now {
            Instant::now()
        } else {
            Instant::now() + every
        },
    }));

    let stamp = || T::dim(&format_local_hhmm(now_secs()));
    let mut sp = Arc::new(Spinner::new());
    println!();
    println!(
        "  {}{}c{}s{}q{}",
        T::bold("watching"),
        T::dim("  ·  "),
        T::dim(" clean ready  "),
        T::dim(" sweep now  "),
        T::dim(" quit")
    );
    println!();

    let mut old = Termios::default();
    unsafe {
        sys::tcgetattr(STDIN_FILENO, &mut old);
    }
    set_saved_termios(Some(old));
    let mut raw = old;
    raw.c_lflag &= !(ICANON | ECHO);
    raw.c_cc[VMIN] = 0;
    raw.c_cc[VTIME] = 0;
    unsafe {
        sys::tcsetattr(STDIN_FILENO, TCSANOW, &raw);
    }

    Arc::get_mut(&mut sp).unwrap().start("");

    loop {
        let mut b = 0u8;
        if unsafe { sys::read(STDIN_FILENO, &mut b as *mut u8, 1) } == 1 {
            match b {
                b'q' | b'Q' => break,
                b'c' | b'C' => {
                    let (items, is_sweeping) = {
                        let st = state.lock().unwrap();
                        (st.ready.clone(), st.sweeping)
                    };
                    if is_sweeping || items.is_empty() {
                        sp.event(&format!(
                            "  {}  {}",
                            stamp(),
                            T::dim(if is_sweeping {
                                "sweeping, one sec"
                            } else {
                                "nothing ready"
                            })
                        ));
                    } else {
                        state.lock().unwrap().sweeping = true;
                        let st_clone = Arc::clone(&state);
                        let sp_clone = Arc::clone(&sp);
                        let dir_clone = dir.clone();
                        thread::spawn(move || {
                            let open = OpenFiles::load();
                            for c in items {
                                Ledger::append(
                                    Event::new(EventKind::Approved)
                                        .with_rule(c.rule.clone())
                                        .with_path(c.path.clone())
                                        .with_bytes(c.bytes)
                                        .with_agent(c.agent),
                                );
                                let o = Compactor::run(&c, false, false, &dir_clone, Some(&open));
                                let amt = if o.ok {
                                    let b = if o.held { c.bytes } else { o.freed };
                                    format!(
                                        "{}{}",
                                        T::bold(&fmt_bytes(b)),
                                        if o.held { T::dim(" held") } else { String::new() }
                                    )
                                } else {
                                    format!("{}{}", T::red("skipped"), T::dim(&format!(" {}", short(&o.note, 40))))
                                };
                                let mark = if o.ok { T::green("▣ ") } else { T::red("✗ ") };
                                sp_clone.event(&format!(
                                    "  {}  {}{}{}{}",
                                    T::dim(&format_local_hhmm(now_secs())),
                                    mark,
                                    short(&c.title, T::width().saturating_sub(34)),
                                    T::dim(" · "),
                                    amt
                                ));
                            }
                            let mut st = st_clone.lock().unwrap();
                            st.ready.clear();
                            st.sweeping = false;
                        });
                    }
                }
                b's' | b'S' => {
                    let mut st = state.lock().unwrap();
                    if !st.sweeping {
                        st.next_sweep = Instant::now();
                    }
                }
                _ => {}
            }
        }

        let should_sweep = {
            let mut st = state.lock().unwrap();
            if !st.sweeping && Instant::now() >= st.next_sweep {
                st.sweeping = true;
                true
            } else {
                false
            }
        };

        if should_sweep {
            let st_clone = Arc::clone(&state);
            let sp_clone = Arc::clone(&sp);
            let dir_clone = dir.clone();
            thread::spawn(move || {
                let purged = Holding::purge(&dir_clone, false);
                let r = Scanner::scan(
                    false,
                    None,
                    &dir_clone,
                    false,
                    &mut |_| {},
                    Box::new(|_| {}),
                    &mut |_| {},
                );
                let mut lines = Vec::new();
                if purged > 0 {
                    lines.push(format!(
                        "{}emptied holding bay {}{}",
                        T::green("▣ "),
                        T::dim("· "),
                        T::bold(&fmt_bytes(purged))
                    ));
                }
                let left: Vec<Candidate> = r
                    .candidates
                    .into_iter()
                    .filter(|c| c.tier != Tier::Judgment && !c.needs_force)
                    .collect();
                let new_b: i64 = left.iter().map(|c| c.bytes).sum();
                let sweep_msg = if new_b > 0 {
                    format!(
                        "{}{}{}",
                        T::dim("swept · "),
                        T::green(&format!("{} ready", fmt_bytes(new_b))),
                        T::dim(" · press c")
                    )
                } else {
                    format!("{}{}", T::dim("swept · "), T::dim("nothing new"))
                };
                lines.push(sweep_msg);
                {
                    let mut st = st_clone.lock().unwrap();
                    st.ready = left;
                    st.sweeping = false;
                    st.next_sweep = Instant::now() + every;
                }
                for l in lines {
                    sp_clone.event(&format!(
                        "  {}  {}",
                        T::dim(&format_local_hhmm(now_secs())),
                        l
                    ));
                }
            });
        }

        let now_free = DiskStatus::current().free;
        if last_minute.0.elapsed() >= Duration::from_secs(60) {
            let d = now_free - last_minute.1;
            if d.abs() >= 500_000_000 {
                let txt = if d < 0 {
                    format!(
                        "{}disk {}{}",
                        T::yellow("⇣ "),
                        T::bold(&format!("−{}", fmt_bytes(-d))),
                        T::dim(" in the last minute")
                    )
                } else {
                    format!(
                        "{}disk {}{}",
                        T::green("⇡ "),
                        T::bold(&format!("+{}", fmt_bytes(d))),
                        T::dim(" in the last minute")
                    )
                };
                sp.event(&format!("  {}  {}", stamp(), txt));
            }
            last_minute = (Instant::now(), now_free);
        }

        {
            let st = state.lock().unwrap();
            let delta = now_free - start_free;
            let sign = if delta >= 0 { "+" } else { "−" };
            let ready_b: i64 = st.ready.iter().map(|c| c.bytes).sum();
            let mut s = format!(
                "{}{}",
                T::bold(&fmt_bytes(now_free)),
                T::dim(&format!(" free · {}{} since start", sign, fmt_bytes(delta.abs())))
            );
            if ready_b > 0 {
                s.push_str(&format!(
                    "{}{}",
                    T::dim(" · "),
                    T::green(&format!("{} ready", fmt_bytes(ready_b)))
                ));
            }
            if st.sweeping {
                s.push_str(&T::dim(" · sweeping…"));
            } else {
                let left = st
                    .next_sweep
                    .saturating_duration_since(Instant::now())
                    .as_secs();
                s.push_str(&T::dim(&format!(
                    " · next sweep {}:{:02}",
                    left / 60,
                    left % 60
                )));
            }
            sp.update(&s);
        }

        thread::sleep(Duration::from_millis(200));
    }

    // Stop spinner cleanly and restore terminal
    unsafe {
        sys::tcsetattr(STDIN_FILENO, TCSANOW, &old);
    }
    set_saved_termios(None);
    // Stop spinner via drop/cleanup
    T::write("\r\x1b[J");
    T::show_cursor();
    println!("  {}\n", T::dim("stopped watching."));
}
