use std::fs;
use std::process::{Command, Stdio};

use balle_core::agents::Footprints;
use balle_core::directive::Directive;
use balle_core::fs::{expand, run, run_status, standardize_path, tilde, which};
use balle_core::json::Json;
use balle_core::ledger::Ledger;
use balle_core::mascot::{Face, Pose};
use balle_core::model::Agent;

use crate::cli::art::Art;
use crate::cli::term::{choose, pad, Spinner, T};
use crate::{cmd_scan, emit, fail, parse_hours, Args};

pub fn cmd_setup(a: &Args) {
    let mut d = Directive::load();
    let interactive = T::tty() && !a.has(&["--yes", "-y"]) && !a.json();

    if interactive {
        println!();
        println!(
            "{}",
            Art::beside(
                &Art::big(Face::Happy, Pose::Normal),
                &[
                    T::bold("hi, I'm balle."),
                    T::dim("I clean up after your coding agents."),
                ],
                14,
                2
            )
        );
        println!();
    }

    let mut sp = Spinner::new();
    if interactive {
        sp.start("looking for your agents");
    }
    let mut probe = d.clone();
    probe.roots.clear();
    let fp = Footprints::discover(60.0, 0.0, &probe);
    sp.stop();

    let all_coding = [
        Agent::Claude,
        Agent::Codex,
        Agent::Gemini,
        Agent::OpenCode,
        Agent::Antigravity,
    ];
    let found: Vec<Agent> = all_coding
        .iter()
        .copied()
        .filter(|ag| fp.installed.contains_key(ag))
        .collect();
    // CLI agents capable of headless investigation
    let engines: Vec<Agent> = [Agent::Claude, Agent::Codex, Agent::Gemini, Agent::OpenCode]
        .iter()
        .copied()
        .filter(|ag| fp.installed.contains_key(ag))
        .collect();

    let sessions_for = |ag: Agent| -> usize {
        fp.workspaces
            .iter()
            .filter(|w| w.agents.contains(&ag))
            .map(|w| w.sessions)
            .sum()
    };

    if interactive {
        if found.is_empty() {
            println!(
                "  {}{}",
                T::yellow("no coding agents detected yet"),
                T::dim(" · built-in rules ready")
            );
        }
        for &ag in &found {
            println!(
                "  {}{}{}",
                T::green("✓ "),
                pad(ag.display_name(), 15, false),
                T::dim(&format!("{} sessions", sessions_for(ag)))
            );
        }
    }

    if let Some(v) = a.opts.get("--analyst") {
        if !["auto", "claude", "codex", "gemini", "opencode", "off", "rules"].contains(&v.as_str())
        {
            fail("--analyst claude|codex|gemini|opencode|auto|off");
        }
        d.analyst = if v == "rules" {
            "off".to_string()
        } else {
            v.clone()
        };
    } else if interactive && !engines.is_empty() {
        let mut opts_owned: Vec<(String, String)> = engines
            .iter()
            .enumerate()
            .map(|(idx, ag)| {
                (
                    ag.display_name().to_string(),
                    if idx == 0 {
                        "recommended".to_string()
                    } else {
                        String::new()
                    },
                )
            })
            .collect();
        opts_owned.push(("Built-in rules".to_string(), "no agent".to_string()));
        let opts_ref: Vec<(&str, &str)> = opts_owned
            .iter()
            .map(|(a, b)| (a.as_str(), b.as_str()))
            .collect();
        let pick = choose("Who runs the analysis?", &opts_ref, 0);
        if pick < engines.len() {
            d.analyst = engines[pick].as_str().to_string();
            println!(
                "{}",
                T::dim(&format!(
                    "    headless · read-only · uses your {} account",
                    engines[pick].display_name()
                ))
            );
        } else {
            d.analyst = "off".to_string();
        }
    } else if !interactive {
        d.analyst = "off".to_string();
    }

    if let Some(p) = a.opts.get("--protect") {
        for one in p.split(',') {
            let trimmed = one.trim();
            if !trimmed.is_empty() {
                let norm = tilde(&standardize_path(&expand(trimmed)));
                if !d.protect.contains(&norm) {
                    d.protect.push(norm);
                }
            }
        }
    }

    d.onboarded = true;
    if let Err(e) = d.save() {
        fail(&format!("couldn't save {}: {}", Directive::file(), e));
    }

    let want_patrol = if a.has(&["--no-menubar", "--no-patrol"]) {
        false
    } else if interactive {
        choose(
            "Background patrol + desktop notifications?",
            &[
                (
                    "Yes",
                    "checks every 10 min, pings you when there's something worth cleaning",
                ),
                ("No", ""),
            ],
            0,
        ) == 0
    } else {
        a.has(&["--menubar", "--patrol"])
    };

    let mut patrol = "off";
    if want_patrol {
        cmd_install(&Args::parse(&["install".to_string()]));
        patrol = "background";
    }

    Ledger::sample();

    if a.json() {
        let j = Json::obj()
            .with("analyst", d.analyst.clone())
            .with("protect", d.protect.clone())
            .with("patrol", patrol)
            .with(
                "agents",
                found
                    .iter()
                    .map(|ag| ag.as_str().to_string())
                    .collect::<Vec<_>>(),
            );
        emit(&j);
        return;
    }

    if interactive {
        if choose("Scan now?", &[("Yes", ""), ("Later", "")], 0) == 0 {
            cmd_scan(&Args::parse(&["scan".to_string()]));
        } else {
            println!("{}", T::dim("\n  ready when you are: balle scan\n"));
        }
    } else {
        println!(
            "balle is set up: analyst {}, patrol {}",
            d.analyst, patrol
        );
    }
}

pub fn require_setup(a: &Args) {
    let exempt = [
        "setup",
        "init",
        "help",
        "version",
        "--version",
        "statusline",
        "watch",
        "install",
        "uninstall",
        "doctor",
    ];
    if exempt.contains(&a.cmd.as_str())
        || Directive::load().onboarded
        || std::env::var_os("BALLE_ENGINE").is_some()
    {
        return;
    }
    if T::tty() && !a.json() {
        cmd_setup(&Args::parse(&["setup".to_string()]));
        std::process::exit(0);
    }
    eprintln!(
        "balle isn't set up yet. Ask the user which engine runs the analysis: Claude Code,\n\
Codex, Gemini CLI, OpenCode, or built-in rules (claude | codex | gemini | opencode | off), then run:\n\
  balle setup --yes --analyst <claude|codex|gemini|opencode|off> [--protect PATH,PATH] [--patrol]\n"
    );
    std::process::exit(2);
}

// MARK: - Background patrol installer (Linux systemd --user + cron fallback / macOS launchd)

fn current_binary_path() -> String {
    if let Ok(exe) = std::env::current_exe() {
        return exe.to_string_lossy().into_owned();
    }
    let arg0 = std::env::args().next().unwrap_or_else(|| "balle".to_string());
    if arg0.starts_with('/') {
        standardize_path(&arg0)
    } else if let Some(w) = which(&arg0) {
        w
    } else {
        let cwd = std::env::current_dir()
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_default();
        standardize_path(&format!("{}/{}", cwd, arg0))
    }
}

pub fn cmd_install(a: &Args) {
    let bin = current_binary_path();
    let interval = a
        .opts
        .get("--every")
        .and_then(|s| parse_hours(s))
        .map(|h| (h * 3600.0) as u64)
        .unwrap_or(600)
        .max(60);

    #[cfg(target_os = "macos")]
    {
        let label = "ai.balle.watch";
        let plist = expand(&format!("~/Library/LaunchAgents/{}.plist", label));
        let uid = balle_core::sys::uid();
        if a.cmd == "uninstall" {
            let _ = run_status("launchctl", &["bootout", &format!("gui/{}/{}", uid, label)], None);
            let _ = fs::remove_file(&plist);
            println!(
                "  {}",
                T::dim("watch stopped and removed. ~/.balle (ledger, directive, holding bay) left in place.")
            );
            return;
        }
        let xml = format!(
            r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
  <key>Label</key><string>{label}</string>
  <key>ProgramArguments</key><array><string>{bin}</string><string>watch</string></array>
  <key>StartInterval</key><integer>{interval}</integer>
  <key>RunAtLoad</key><true/>
  <key>LowPriorityIO</key><true/>
  <key>ProcessType</key><string>Background</string>
  <key>Nice</key><integer>10</integer>
  <key>StandardErrorPath</key><string>{dir}/watch.log</string>
</dict></plist>
"#,
            label = label,
            bin = bin,
            interval = interval,
            dir = Directive::dir()
        );
        let _ = fs::create_dir_all(Directive::dir());
        let _ = fs::create_dir_all(expand("~/Library/LaunchAgents"));
        if let Err(e) = fs::write(&plist, xml) {
            fail(&format!("couldn't write {}: {}", plist, e));
        }
        let _ = run_status("launchctl", &["bootout", &format!("gui/{}/{}", uid, label)], None);
        let _ = run_status("launchctl", &["bootstrap", &format!("gui/{}", uid), &plist], None);
        println!(
            "  {}balle is on patrol: checks every {} min, tells you when something's worth cleaning",
            T::rust("▣ "),
            interval / 60
        );
        println!(
            "{}",
            T::dim(&format!("    {} · balle uninstall to stop", tilde(&plist)))
        );
    }

    #[cfg(not(target_os = "macos"))]
    {
        let unit_dir = std::env::var("XDG_CONFIG_HOME")
            .ok()
            .filter(|s| !s.is_empty())
            .map(|d| format!("{}/systemd/user", d.trim_end_matches('/')))
            .unwrap_or_else(|| expand("~/.config/systemd/user"));
        let svc_path = format!("{}/balle-watch.service", unit_dir);
        let tmr_path = format!("{}/balle-watch.timer", unit_dir);

        if a.cmd == "uninstall" {
            if which("systemctl").is_some() {
                let _ = run_status(
                    "systemctl",
                    &["--user", "disable", "--now", "balle-watch.timer"],
                    None,
                );
                let _ = run_status("systemctl", &["--user", "stop", "balle-watch.service"], None);
            }
            let _ = fs::remove_file(&svc_path);
            let _ = fs::remove_file(&tmr_path);
            if which("systemctl").is_some() {
                let _ = run_status("systemctl", &["--user", "daemon-reload"], None);
            }
            remove_cron_fallback();
            println!(
                "  {}",
                T::dim("watch stopped and removed. ~/.balle (ledger, directive, holding bay) left in place.")
            );
            return;
        }

        let _ = fs::create_dir_all(Directive::dir());
        let _ = fs::create_dir_all(&unit_dir);

        let path_env = std::env::var("PATH").unwrap_or_else(|_| "/usr/local/bin:/usr/bin:/bin".to_string());
        let service = format!(
            "[Unit]\n\
Description=balle coding-agent disk exhaust patrol\n\n\
[Service]\n\
Type=oneshot\n\
ExecStart=\"{bin}\" watch\n\
Nice=10\n\
IOSchedulingClass=idle\n\
Environment=\"PATH={path_env}\"\n\
StandardError=append:{dir}/watch.log\n",
            bin = bin,
            path_env = path_env,
            dir = Directive::dir()
        );
        let timer = format!(
            "[Unit]\n\
Description=Run balle disk patrol every {mins} minutes\n\n\
[Timer]\n\
OnBootSec=2min\n\
OnUnitActiveSec={interval}s\n\
Persistent=true\n\
AccuracySec=30s\n\n\
[Install]\n\
WantedBy=timers.target\n",
            mins = (interval / 60).max(1),
            interval = interval
        );

        if let Err(e) = fs::write(&svc_path, service).and_then(|_| fs::write(&tmr_path, timer)) {
            fail(&format!("couldn't write systemd user units in {}: {}", unit_dir, e));
        }

        let systemd_ok = which("systemctl").is_some()
            && run_status("systemctl", &["--user", "daemon-reload"], None) == 0
            && run_status(
                "systemctl",
                &["--user", "enable", "--now", "balle-watch.timer"],
                None,
            ) == 0;

        if systemd_ok {
            let _ = run_status("systemctl", &["--user", "start", "balle-watch.service"], None);
            println!(
                "  {}balle is on patrol (systemd --user): checks every {} min, notifies when something's worth cleaning",
                T::rust("▣ "),
                (interval / 60).max(1)
            );
            println!(
                "{}",
                T::dim(&format!(
                    "    {} · balle uninstall to stop",
                    tilde(&tmr_path)
                ))
            );
        } else if install_cron_fallback(&bin, (interval / 60).max(1)) {
            println!(
                "  {}balle is on patrol (crontab): checks every {} min",
                T::rust("▣ "),
                (interval / 60).max(1)
            );
            println!("{}", T::dim("    systemd --user unavailable, installed user cron job · balle uninstall to stop"));
        } else {
            println!(
                "  {}wrote systemd units to {}",
                T::yellow("! "),
                tilde(&tmr_path)
            );
            println!(
                "{}",
                T::dim("    enable outside container/sandbox with: systemctl --user enable --now balle-watch.timer")
            );
        }
    }
}

#[cfg(not(target_os = "macos"))]
fn install_cron_fallback(bin: &str, mins: u64) -> bool {
    let Some(crontab) = which("crontab") else {
        return false;
    };
    let existing = run(&crontab, &["-l"], None, 5.0);
    let mut lines: Vec<String> = existing
        .lines()
        .filter(|l| !l.contains("# balle-watch"))
        .map(String::from)
        .collect();
    let step = mins.clamp(1, 59);
    lines.push(format!(
        "*/{} * * * * \"{}\" watch >> \"{}/watch.log\" 2>&1 # balle-watch",
        step,
        bin,
        Directive::dir()
    ));
    let body = format!("{}\n", lines.join("\n"));
    let Ok(mut child) = Command::new(&crontab)
        .arg("-")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    else {
        return false;
    };
    if let Some(mut stdin) = child.stdin.take() {
        use std::io::Write;
        let _ = stdin.write_all(body.as_bytes());
    }
    child.wait().map(|s| s.success()).unwrap_or(false)
}

#[cfg(not(target_os = "macos"))]
fn remove_cron_fallback() {
    let Some(crontab) = which("crontab") else {
        return;
    };
    let existing = run(&crontab, &["-l"], None, 5.0);
    if !existing.contains("# balle-watch") {
        return;
    }
    let lines: Vec<&str> = existing
        .lines()
        .filter(|l| !l.contains("# balle-watch"))
        .collect();
    let body = if lines.is_empty() {
        String::new()
    } else {
        format!("{}\n", lines.join("\n"))
    };
    if let Ok(mut child) = Command::new(&crontab)
        .arg("-")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    {
        if let Some(mut stdin) = child.stdin.take() {
            use std::io::Write;
            let _ = stdin.write_all(body.as_bytes());
        }
        let _ = child.wait();
    }
}

// MARK: - Cross-platform Desktop Notifications (Linux notify-send / gdbus, macOS osascript)

pub fn notify(title: &str, body: &str, crisis: bool) -> bool {
    #[cfg(target_os = "macos")]
    {
        let _ = crisis;
        if which("pgrep").is_some() && !run("pgrep", &["-x", "BalleBar"], None, 5.0).is_empty() {
            return false;
        }
        let esc = |s: &str| s.replace('\\', "\\\\").replace('"', "\\\"");
        if which("osascript").is_some() {
            let script = format!(
                "display notification \"{}\" with title \"{}\"",
                esc(body),
                esc(title)
            );
            return run_status("osascript", &["-e", &script], None) == 0;
        }
        false
    }

    #[cfg(not(target_os = "macos"))]
    {
        if let Some(ns) = which("notify-send") {
            let urgency = if crisis { "critical" } else { "normal" };
            let icon = if crisis {
                "drive-harddisk-warning"
            } else {
                "drive-harddisk"
            };
            if run_status(
                &ns,
                &[
                    "--app-name=balle",
                    &format!("--urgency={}", urgency),
                    &format!("--icon={}", icon),
                    title,
                    body,
                ],
                None,
            ) == 0
            {
                return true;
            }
        }
        // Fallback to freedesktop D-Bus Notifications via gdbus if notify-send isn't installed
        if let Some(gdbus) = which("gdbus") {
            return run_status(
                &gdbus,
                &[
                    "call",
                    "--session",
                    "--dest=org.freedesktop.Notifications",
                    "--object-path=/org/freedesktop/Notifications",
                    "--method=org.freedesktop.Notifications.Notify",
                    "balle",
                    "0",
                    "drive-harddisk",
                    title,
                    body,
                    "[]",
                    "{}",
                    "10000",
                ],
                None,
            ) == 0;
        }
        false
    }
}
