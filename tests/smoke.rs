use std::fs::{self, File};
use std::io::Write;
use std::path::Path;
use std::process::Command;
use std::sync::Mutex;

use balle_core::agents::Footprints;
use balle_core::compactor::{Compactor, Holding};
use balle_core::directive::Directive;
use balle_core::fs::{
    canonical, exists, expand, measure, physical_offset, sha256, supports_cow_clone, DiskStatus,
    OpenFiles,
};
use balle_core::guards::{Context, Guard};
use balle_core::json::{extract_json_string_values, format_iso8601, now_secs, parse_iso8601, Json};
use balle_core::ledger::{Event, EventKind, Ledger};
use balle_core::model::{Action, Agent, Candidate, Proof, Tier};
use balle_core::nudge::Nudge;
use balle_core::prefs::Prefs;
use balle_core::rules::all_rules;
use balle_core::sha256::sha256_bytes;
use balle_core::top::Top;
use balle_core::verdicts::Verdicts;

/// Serialize env-mutating tests (`BALLE_HOME` / `HOME`) so parallel test threads don't race.
static ENV_LOCK: Mutex<()> = Mutex::new(());

struct TempEnv {
    dir: String,
    prev_home: Option<String>,
}

impl TempEnv {
    fn new(tag: &str) -> Self {
        let base = std::env::temp_dir().join(format!(
            "balle-test-{}-{}-{}",
            tag,
            std::process::id(),
            (now_secs() * 1_000_000.0) as u64
        ));
        let dir = base.to_string_lossy().into_owned();
        fs::create_dir_all(format!("{}/balle_home", dir)).unwrap();
        fs::create_dir_all(format!("{}/fake_user_home", dir)).unwrap();
        let prev_home = std::env::var("HOME").ok();
        std::env::set_var("BALLE_HOME", format!("{}/balle_home", dir));
        Self { dir, prev_home }
    }

    fn with_fake_home(tag: &str) -> Self {
        let env = Self::new(tag);
        std::env::set_var("HOME", format!("{}/fake_user_home", env.dir));
        env
    }

    fn write_file(&self, rel: &str, size: usize, age_secs: f64) -> String {
        let p = format!("{}/{}", self.dir, rel);
        if let Some(parent) = Path::new(&p).parent() {
            fs::create_dir_all(parent).unwrap();
        }
        let mut f = File::create(&p).unwrap();
        let chunk: Vec<u8> = (0..4096).map(|i| (i % 251) as u8).collect();
        let mut rem = size;
        while rem > 0 {
            let n = rem.min(chunk.len());
            f.write_all(&chunk[..n]).unwrap();
            rem -= n;
        }
        drop(f);
        set_mtime(&p, now_secs() - age_secs);
        p
    }
}

impl Drop for TempEnv {
    fn drop(&mut self) {
        if let Some(ref h) = self.prev_home {
            std::env::set_var("HOME", h);
        }
        std::env::remove_var("BALLE_HOME");
        let _ = fs::remove_dir_all(&self.dir);
    }
}

fn set_mtime(path: &str, epoch_secs: f64) {
    use std::ffi::CString;
    #[repr(C)]
    struct Timespec {
        tv_sec: i64,
        tv_nsec: i64,
    }
    extern "C" {
        fn utimensat(
            dirfd: i32,
            pathname: *const std::os::raw::c_char,
            times: *const Timespec,
            flags: i32,
        ) -> i32;
    }
    const AT_FDCWD: i32 = -100;
    let c = CString::new(path).unwrap();
    let ts = [
        Timespec {
            tv_sec: epoch_secs as i64,
            tv_nsec: 0,
        },
        Timespec {
            tv_sec: epoch_secs as i64,
            tv_nsec: 0,
        },
    ];
    unsafe {
        let _ = utimensat(AT_FDCWD, c.as_ptr(), ts.as_ptr(), 0);
    }
}

#[test]
fn test_ids_are_stable_and_six_chars() {
    assert_eq!(Candidate::make_id("a", "b"), Candidate::make_id("a", "b"));
    assert_eq!(Candidate::make_id("a", "b").len(), 6);
    for i in 0..500 {
        let id = Candidate::make_id("rule", &format!("/path/{}", i));
        assert_eq!(id.len(), 6);
        assert!(id.chars().all(|c| c.is_ascii_hexdigit()));
    }
}

#[test]
fn test_sha256_nist_vectors() {
    assert_eq!(
        sha256_bytes(b""),
        "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
    );
    assert_eq!(
        sha256_bytes(b"abc"),
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
    assert_eq!(
        sha256_bytes(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"),
        "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
    );
}

#[test]
fn test_json_escapes_and_iso8601_roundtrip() {
    let j = Json::obj()
        .with("cwd", "/home/user/my \"quoted\" project\\dir")
        .with("emoji", "🤖 balle")
        .with("num", 42i64);
    let text = j.to_string_pretty();
    let parsed = Json::parse(&text).unwrap();
    assert_eq!(parsed, j);

    let extracted = extract_json_string_values(&text, "cwd");
    assert_eq!(extracted, vec!["/home/user/my \"quoted\" project\\dir"]);

    let ts = 1796652773.0;
    let iso = format_iso8601(ts);
    assert_eq!(parse_iso8601(&iso), Some(ts));
}

#[test]
fn test_linux_canonical_tmp() {
    #[cfg(target_os = "linux")]
    {
        assert_eq!(canonical("/tmp/foo"), "/tmp/foo");
        assert_eq!(canonical("/private/tmp/foo"), "/tmp/foo");
    }
    #[cfg(target_os = "macos")]
    {
        assert_eq!(canonical("/tmp/foo"), "/private/tmp/foo");
    }
}

#[test]
fn test_newest_is_measured_deep_inside() {
    let _g = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let env = TempEnv::new("newest");
    let _ = env.write_file("proj/old.txt", 4096, 90.0 * 86400.0);
    let fresh = env.write_file("proj/deep/er/fresh.txt", 4096, 60.0);
    set_mtime(&format!("{}/proj", env.dir), now_secs() - 90.0 * 86400.0);

    let info = measure(&format!("{}/proj", env.dir));
    assert_eq!(info.newest_path, fresh);
    assert!(now_secs() - info.newest < 3600.0);
}

#[test]
fn test_quiet_and_protect_guards() {
    let _g = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let env = TempEnv::new("guards");
    let _ = env.write_file("stale/a", 4096, 3.0 * 86400.0);
    let ctx = Context::new(
        Directive::default(),
        false,
        Some(OpenFiles::empty()),
        Box::new(|_| {}),
    );
    assert!(Guard::quiet(&measure(&format!("{}/stale", env.dir)), &ctx, None).ok);

    let _ = env.write_file("stale/b", 4096, 600.0);
    assert!(!Guard::quiet(&measure(&format!("{}/stale", env.dir)), &ctx, None).ok);

    let mut d = Directive::default();
    d.protect = vec![format!("{}/keep", env.dir)];
    assert!(d.is_protected(&format!("{}/keep/x", env.dir)).is_some());
    assert!(
        d.is_protected(&env.dir).is_some(),
        "removing a parent would remove the protected child"
    );
    assert!(d.is_protected(&format!("{}/keeper", env.dir)).is_none());
    assert!(d.is_protected(&expand("~/.ssh/id_ed25519")).is_some());
    assert!(d
        .is_protected(&expand("~/.local/share/keyrings/login.keyring"))
        .is_some());
    assert!(d.is_protected(&Directive::file()).is_some());
}

#[test]
fn test_hold_and_rescue_roundtrip() {
    let _g = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let env = TempEnv::new("hold");
    let f = env.write_file("scratch/run-1/out.log", 8192, 3.0 * 86400.0);
    let dir = Path::new(&f).parent().unwrap().to_string_lossy().into_owned();
    let c = Candidate::new(
        "agent.scratch",
        "run-1",
        dir.clone(),
        8192,
        Tier::Orphan,
        Agent::Codex,
        "test",
        Action::Remove {
            paths: vec![dir.clone()],
        },
        vec![Proof::new(true, "quiet", "ok")],
        None,
        None,
    );
    let o = Compactor::run(
        &c,
        true,
        false,
        &Directive::default(),
        Some(&OpenFiles::empty()),
    );
    assert!(o.ok, "{}", o.note);
    assert!(o.held);
    assert!(!exists(&dir));

    let rescued = Holding::rescue(&c.id).unwrap();
    assert_eq!(rescued.id, c.id);
    assert!(exists(&f));
}

#[test]
fn test_recheck_refuses_fresh_writes_and_dirty_git_worktree() {
    let _g = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let env = TempEnv::new("recheck");

    // 1. Fresh write between scan and compact
    let dir = format!("{}/scratch2", env.dir);
    let _ = env.write_file("scratch2/a", 4096, 3.0 * 86400.0);
    let c = Candidate::new(
        "agent.scratch",
        "s",
        dir.clone(),
        4096,
        Tier::Orphan,
        Agent::Unknown,
        "",
        Action::Remove {
            paths: vec![dir.clone()],
        },
        vec![Proof::new(true, "quiet", "")],
        None,
        None,
    );
    let _ = env.write_file("scratch2/new", 4096, 5.0);
    let o = Compactor::run(
        &c,
        false,
        false,
        &Directive::default(),
        Some(&OpenFiles::empty()),
    );
    assert!(!o.ok);
    assert!(exists(&dir));

    // 2. Dirty git worktree created after scan must fail Compactor::recheck!
    let repo = format!("{}/wt", env.dir);
    fs::create_dir_all(&repo).unwrap();
    let status = Command::new("git")
        .args(["init", "-q", &repo])
        .status()
        .unwrap();
    assert!(status.success());
    let untracked = env.write_file("wt/uncommitted.rs", 1024, 5.0 * 86400.0);
    set_mtime(&untracked, now_secs() - 5.0 * 86400.0);

    let wt_cand = Candidate::new(
        "codex.worktrees",
        "wt",
        repo.clone(),
        4096,
        Tier::Judgment,
        Agent::Codex,
        "test worktree",
        Action::Remove {
            paths: vec![repo.clone()],
        },
        vec![
            Proof::new(true, "quiet", "5d old"),
            Proof::new(true, "git", "was clean at scan time"),
        ],
        None,
        None,
    );
    let o2 = Compactor::run(
        &wt_cand,
        false,
        false,
        &Directive::default(),
        Some(&OpenFiles::empty()),
    );
    assert!(!o2.ok, "dirty git checkout should be blocked by recheck");
    assert!(o2.note.contains("guard failed"));
    assert!(exists(&repo));
}

#[test]
fn test_nudge_and_verdicts() {
    let _g = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let env = TempEnv::new("nudge");
    let disk = DiskStatus {
        total: 500_000_000_000,
        free: 100_000_000_000,
    };
    let mk = |b: i64| {
        Candidate::new(
            "agent.scratch",
            "t",
            "/x/y",
            b,
            Tier::Orphan,
            Agent::Codex,
            "w",
            Action::Remove {
                paths: vec!["/x/y".to_string()],
            },
            vec![Proof::new(true, "quiet", "")],
            None,
            None,
        )
    };
    let now = now_secs();
    assert!(Nudge::check(disk, None, &[mk(2_000_000_000)], &Directive::default(), now).is_none());
    let m = Nudge::check(disk, None, &[mk(12_000_000_000)], &Directive::default(), now);
    assert!(m.is_some());
    Nudge::sent(12_000_000_000, now);
    assert!(
        Nudge::check(disk, None, &[mk(12_000_000_000)], &Directive::default(), now + 60.0)
            .is_none()
    );

    // Notes keep_paths & declined verdicts
    let keep_dir = format!("{}/renders", env.dir);
    fs::create_dir_all(&keep_dir).unwrap();
    assert_eq!(
        Prefs::keep_paths(&format!("never touch {} please", keep_dir)).len(),
        1
    );
    assert_eq!(
        Prefs::keep_paths(&format!("clear {} whenever", keep_dir)).len(),
        0
    );

    let c = mk(1_000_000);
    Ledger::append(
        Event::new(EventKind::Declined)
            .with_rule(c.rule.clone())
            .with_path(c.path.clone())
            .with_bytes(c.bytes),
    );
    let mut ready = vec![c.clone()];
    let mut held = Vec::new();
    Verdicts::apply(&mut ready, &mut held, &Directive::default(), now_secs());
    assert!(ready.is_empty());
    assert_eq!(held.len(), 1);

    let mut bigger = c;
    bigger.bytes = 3_000_000;
    ready = vec![bigger];
    held.clear();
    Verdicts::apply(&mut ready, &mut held, &Directive::default(), now_secs());
    assert_eq!(ready.len(), 1, "grew >50%: ask again");
}

#[test]
fn test_multi_agent_discovery_and_new_rules() {
    let _g = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let env = TempEnv::with_fake_home("multiagent");
    let fake_home = format!("{}/fake_user_home", env.dir);

    // Create 5 fake workspaces for Claude, Codex, Gemini CLI, Antigravity, OpenCode
    let ws_claude = format!("{}/projects/app-claude", fake_home);
    let ws_codex = format!("{}/projects/app-codex", fake_home);
    let ws_gemini = format!("{}/projects/app-gemini", fake_home);
    let ws_agy = format!("{}/projects/app-agy", fake_home);
    let ws_oc = format!("{}/projects/app-opencode", fake_home);
    for w in [&ws_claude, &ws_codex, &ws_gemini, &ws_agy, &ws_oc] {
        fs::create_dir_all(w).unwrap();
    }

    // 1. Claude session record
    let claude_proj = format!("{}/.claude/projects/proj1", fake_home);
    fs::create_dir_all(&claude_proj).unwrap();
    fs::write(
        format!("{}/s1.jsonl", claude_proj),
        format!("{{\"cwd\":\"{}\"}}\n", ws_claude),
    )
    .unwrap();

    // 2. Codex session record
    let codex_sess = format!("{}/.codex/sessions/2026/12/07", fake_home);
    fs::create_dir_all(&codex_sess).unwrap();
    fs::write(
        format!("{}/rollout.jsonl", codex_sess),
        format!(
            "{{\"cwd\":\"{}\",\"runtime_workspace_roots\":[\"{}\"]}}\n",
            ws_codex, ws_codex
        ),
    )
    .unwrap();

    // 3. Gemini CLI project root + stale >10MB temp log (keeping chats untouched!)
    let gem_tmp = format!("{}/.gemini/tmp/hash123", fake_home);
    fs::create_dir_all(format!("{}/chats", gem_tmp)).unwrap();
    fs::create_dir_all(format!("{}/logs", gem_tmp)).unwrap();
    fs::write(format!("{}/.project_root", gem_tmp), &ws_gemini).unwrap();
    fs::write(format!("{}/chats/chat1.json", gem_tmp), "{}").unwrap();
    let gem_log = format!("{}/logs/tool_out.bin", gem_tmp);
    fs::write(&gem_log, vec![0xABu8; 12 * 1024 * 1024]).unwrap();
    set_mtime(&gem_log, now_secs() - 3.0 * 86400.0);

    // 4. Antigravity transcript + stale >10MB scratch & browser_sandbox (keeping artifact.md!)
    let agy_conv = format!("{}/.gemini/antigravity/brain/conv-1", fake_home);
    fs::create_dir_all(format!("{}/.system_generated/logs", agy_conv)).unwrap();
    fs::create_dir_all(format!("{}/scratch", agy_conv)).unwrap();
    fs::create_dir_all(format!("{}/browser_sandbox/uploads", agy_conv)).unwrap();
    let agy_tr = format!("{}/.system_generated/logs/transcript.jsonl", agy_conv);
    fs::write(
        &agy_tr,
        format!("Command Working Directory: {}\n", ws_agy),
    )
    .unwrap();
    let agy_art = format!("{}/plan.md", agy_conv);
    fs::write(&agy_art, "# Important plan").unwrap();
    let agy_scr = format!("{}/scratch/dump.bin", agy_conv);
    fs::write(&agy_scr, vec![0xCDu8; 12 * 1024 * 1024]).unwrap();
    for p in [&agy_tr, &agy_art, &agy_scr] {
        set_mtime(p, now_secs() - 3.0 * 86400.0);
    }

    // 5. OpenCode project record + >50MB stale shadow snapshot
    let oc_proj = format!("{}/.local/share/opencode/storage/project", fake_home);
    fs::create_dir_all(&oc_proj).unwrap();
    fs::write(
        format!("{}/p1.json", oc_proj),
        format!("{{\"worktree\":\"{}\"}}", ws_oc),
    )
    .unwrap();
    let oc_snap = format!("{}/.local/share/opencode/snapshot/proj1", fake_home);
    fs::create_dir_all(&oc_snap).unwrap();
    let oc_pack = format!("{}/pack.bin", oc_snap);
    fs::write(&oc_pack, vec![0xEFu8; 55 * 1024 * 1024]).unwrap();
    set_mtime(&oc_pack, now_secs() - 5.0 * 86400.0);

    let directive = Directive::default();
    let fp = Footprints::discover(60.0, 0.0, &directive);
    let discovered_paths: Vec<&str> = fp.workspaces.iter().map(|w| w.path.as_str()).collect();
    assert!(discovered_paths.contains(&ws_claude.as_str()));
    assert!(discovered_paths.contains(&ws_codex.as_str()));
    assert!(discovered_paths.contains(&ws_gemini.as_str()));
    assert!(discovered_paths.contains(&ws_agy.as_str()));
    assert!(discovered_paths.contains(&ws_oc.as_str()));

    // Scan rules and verify Gemini, Antigravity, and OpenCode exhaust are found & cleared!
    let ctx = Context::new(directive.clone(), false, Some(OpenFiles::empty()), Box::new(|_| {}));
    let mut found_rules = Vec::new();
    let mut cands = Vec::new();
    for r in all_rules() {
        let cs = r.scan(&ctx);
        for c in cs {
            assert!(c.cleared(), "rule {} candidate failed proof: {:?}", c.rule, c.proofs);
            found_rules.push(c.rule.clone());
            cands.push(c);
        }
    }
    assert!(found_rules.contains(&"gemini.scratch".to_string()));
    assert!(found_rules.contains(&"antigravity.scratch".to_string()));
    assert!(found_rules.contains(&"opencode.snapshots".to_string()));

    // Compact Antigravity scratch and verify plan.md & transcript.jsonl remain untouched!
    let agy_cand = cands
        .iter()
        .find(|c| c.rule == "antigravity.scratch")
        .unwrap();
    let out = Compactor::run(agy_cand, false, false, &directive, Some(&OpenFiles::empty()));
    assert!(out.ok);
    assert!(!exists(&agy_scr));
    assert!(exists(&agy_art), "user artifact plan.md must never be deleted!");
    assert!(exists(&agy_tr), "transcript.jsonl must never be deleted!");

    // Verify Top::eaters never produces an empty path
    let _ = env.write_file("fake_user_home/projects/app-claude/big.bin", 1024 * 1024, 10.0);
    let eaters = Top::eaters(24.0, 10, &Top::agent_roots(&fp), &mut |_| {});
    assert!(!eaters.is_empty());
    assert!(eaters.iter().all(|e| !e.path.is_empty()));
}

#[test]
fn test_cow_clone_merge_when_supported() {
    let _g = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let env = TempEnv::new("cow");
    let a = env.write_file("twins/a.bin", 2 << 20, 7200.0);
    let b = env.write_file("twins/sub/b.bin", 2 << 20, 7200.0);
    let dir = format!("{}/twins", env.dir);

    if supports_cow_clone(&dir) {
        let n = Compactor::clone_merge(&a, &[b.clone()]).unwrap();
        assert_eq!(n, 1);
        assert_eq!(sha256(&a, None), sha256(&b, None));
        if let (Some(oa), Some(ob)) = (physical_offset(&a), physical_offset(&b)) {
            assert_eq!(oa, ob);
        }
        // Modifying b must not modify a (Copy-on-Write)
        fs::OpenOptions::new()
            .write(true)
            .open(&b)
            .unwrap()
            .write_all(&[1, 2, 3])
            .unwrap();
        assert_ne!(sha256(&a, None), sha256(&b, None));
    } else {
        // On ext4 / tmpfs without FICLONE, clone_merge cleanly errors without corrupting b
        let orig_hash = sha256(&b, None);
        assert!(Compactor::clone_merge(&a, &[b.clone()]).is_err());
        assert_eq!(sha256(&b, None), orig_hash);
    }
}

#[test]
fn test_cli_end_to_end_commands() {
    let _g = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let env = TempEnv::with_fake_home("cli");
    let bin = env!("CARGO_BIN_EXE_balle");
    let balle_home = format!("{}/balle_home", env.dir);
    let fake_home = format!("{}/fake_user_home", env.dir);

    let run_cli = |args: &[&str]| -> String {
        let out = Command::new(bin)
            .args(args)
            .env("BALLE_HOME", &balle_home)
            .env("HOME", &fake_home)
            .output()
            .expect("failed to run balle binary");
        assert!(
            out.status.success(),
            "balle {:?} failed: stderr={}",
            args,
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).into_owned()
    };

    // 1. Version
    let ver = run_cli(&["--version"]);
    assert!(ver.contains("balle 0.2.0"));

    // 2. Non-interactive setup
    let setup_json = run_cli(&["setup", "--yes", "--analyst", "off", "--json"]);
    let sj = Json::parse(&setup_json).unwrap();
    assert_eq!(sj.get("analyst").and_then(|x| x.as_str()), Some("off"));

    // 3. Status JSON
    let status_json = run_cli(&["--json"]);
    let stj = Json::parse(&status_json).unwrap();
    assert!(stj.get("disk").unwrap().get("total").unwrap().as_i64().unwrap() > 0);

    // 4. Doctor JSON
    let doc_json = run_cli(&["doctor", "--json"]);
    let dj = Json::parse(&doc_json).unwrap();
    assert_eq!(dj.get("os").and_then(|x| x.as_str()), Some(std::env::consts::OS));

    // 5. Directive rules JSON
    let rules_json = run_cli(&["directive", "rules", "--json"]);
    let rj = Json::parse(&rules_json).unwrap();
    assert_eq!(rj.as_array().unwrap().len(), 16);

    // 6. Scan --fast --json
    let scan_json = run_cli(&["scan", "--fast", "--json"]);
    let scj = Json::parse(&scan_json).unwrap();
    assert!(scj.get("candidates").unwrap().as_array().is_some());

    // 7. Note + automatic path protection
    let keep_folder = format!("{}/renders", fake_home);
    fs::create_dir_all(&keep_folder).unwrap();
    let _ = run_cli(&["note", &format!("never touch {}", keep_folder)]);
    let why_json = run_cli(&["why", &keep_folder, "--json"]);
    let wj = Json::parse(&why_json).unwrap();
    let proofs = wj.get("proofs").unwrap().as_array().unwrap();
    assert!(proofs
        .iter()
        .any(|p| p.get("check").and_then(|x| x.as_str()) == Some("protected")
            && p.get("ok").and_then(|x| x.as_bool()) == Some(false)));

    // 8. 3D Cozy snapshot HTML render
    let snap_html = format!("{}/room.html", env.dir);
    let _ = run_cli(&[
        "cozy",
        "--snapshot",
        &snap_html,
        "--cols",
        "80",
        "--rows",
        "24",
        "--at",
        "1.0",
    ]);
    let html = fs::read_to_string(&snap_html).unwrap();
    assert!(html.contains("balle"));
    assert!(html.contains("<span style="));
}
