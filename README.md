<div align="center">

<img src="assets/banner.svg" width="720" alt="balle, a small pixel robot, sweeping a pile of coding-agent exhaust">

Claude Code, Codex, Gemini CLI, Antigravity, and OpenCode generate a lot of artifacts, snapshots, and scratch while they work.<br>
**balle cleans up after them — natively on Linux and macOS.**

<img src="https://img.shields.io/badge/Linux-x86__64%20%7C%20aarch64-d75f00?style=flat-square" alt="Linux">
<img src="https://img.shields.io/badge/macOS-13%2B-555?style=flat-square" alt="macOS 13+">
<img src="https://img.shields.io/badge/Rust-zero%20deps-dea584?style=flat-square" alt="Rust zero deps">
<a href="LICENSE"><img src="https://img.shields.io/badge/license-MIT-blue?style=flat-square" alt="MIT"></a>

</div>

---

## Why

Coding agents leave things behind as they work: per-turn undo snapshots of whole folders, OpenCode shadow snapshot repos, half-written git packs, Antigravity scratch and browser sandboxes, Gemini CLI temp logs, scratch clones in `/tmp`, old task worktrees, stale multi-GB compiler caches, and identical copies of large files. On a busy machine that's tens of GB a week, and you find out when the disk is full.

You could ask your agent to `rm -rf` around. **balle** is safer and smarter because:

- **Native single Rust binary, zero external dependencies.** Compiles in ~3 seconds with Cargo, runs offline, uses native Linux `/proc` open-file & process inspection (no `lsof` slowdown), Linux `FICLONE` / macOS `APFS` CoW reflinks, and Linux `inotify` live file watching.
- **Knows 5 agent ecosystems.** Discovers workspaces and exhaust across **Claude Code**, **Codex**, **Gemini CLI**, **Antigravity**, and **OpenCode** from their session records and live `/proc/<pid>/cwd` processes.
- **Uses your own agent (or built-in rules).** Optionally runs a headless, read-only `claude`, `codex`, `gemini`, or `opencode` session to investigate leads against your project notes. No third-party service ever sees your paths.
- **Remembers what you want.** What you keep, what you skip, and any notes you give it carry over to every future cleanup.
- **Keeps watching quietly.** Runs a lightweight 10-minute `systemd --user` timer on Linux (`launchd` on macOS) and sends desktop alerts via `notify-send` when free space gets low or a real pile builds up.
- **Checks and re-checks before deleting.** Nothing open by a running process, modified inside the quiet window, protected, or containing uncommitted/unpushed git work (`HEAD` and all branches) is touched — and every guard re-runs immediately before deletion.

## Install

From source (needs Rust / `cargo`):

```bash
git clone <repo-url> balle
cd balle
./install.sh
```

Installs `balle` to `~/.local/bin`, adds `~/.local/bin` to your shell `PATH` (`bash`, `zsh`, or `fish`), installs the `balle` skill into your detected agent skill folders (`~/.agents/skills/balle`, `~/.gemini/skills/balle`, `~/.claude/skills/balle`, `~/.codex/skills/balle`, `~/.config/opencode/skills/balle`), and runs interactive setup.

## Use

```bash
balle review
```

One item at a time: what it is, how big, and why it's safe to delete. **c** to clean, **n** to skip, **x** to protect forever.

Or just ask your agent: *"use balle to clean up."*

## Background patrol (Linux & macOS)

```bash
balle install
```

On Linux, `balle` installs and enables a low-priority `systemd --user` timer (`~/.config/systemd/user/balle-watch.timer`, with `crontab` fallback on non-systemd environments) that checks every 10 minutes at idle I/O priority and pings you via `notify-send` (`org.freedesktop.Notifications`) when a pile builds up or free space drops below your floor. It never deletes anything unattended.

## Tell it what to keep

```bash
balle note "keep everything in ~/Documents/renders"
balle note --file ~/notes/projects.md
balle note --edit
```

Or put a `BALLE.md` in any project folder.

## Commands

| Command | Description |
|---|---|
| `balle` | disk status, burn-rate forecast, and patrol state |
| `balle scan` | find coding-agent exhaust (`--fast` rules-only, `--deep` CoW twins + stale output) |
| `balle review` | step through ready items one card at a time |
| `balle clean` | clean safe items (`balle clean <id>…` or `balle clean --ready --yes`) |
| `balle why <path>` | inspect all guard proofs for any file or directory |
| `balle top` | see what agents wrote in the last 24h (`--hours N`) |
| `balle note` | save rules in plain words or link project markdown files |
| `balle directive` | inspect or configure engine, quiet window, protected paths, and rules |
| `balle rescue` | inspect or restore items from the cross-mount holding bay |
| `balle report` | see total space reclaimed by agent and rule |
| `balle cozy` | 3D moonlit terminal room watching live agent writes (`inotify`) |
| `balle live` | compact live terminal monitor |
| `balle theme` | switch color themes (`standard`, `noir`, `cyberpunk`, `martian`, `contrast`) |
| `balle doctor` | verify OS guards, CoW reflink support, notifications, patrol, and detected agents |

<img src="assets/themes.svg" width="660" alt="Five themes: standard, noir, cyberpunk, martian, contrast">

<details>
<summary><b>For agents</b></summary>

1. `./install.sh --no-setup`
2. Ask the user: may `balle` use an installed CLI agent for analysis (`claude` / `codex` / `gemini` / `opencode` / `off`)? Any folders to never touch? Background patrol (`yes` / `no`)?
3. `balle setup --yes --analyst <claude|codex|gemini|opencode|off> [--protect a,b] [--patrol]`
4. `balle scan --fast --json`, show the user a short table, and clean only what they approve:
   `balle clean <id> …`. Never `rm` it yourself.

Then follow [`skills/balle/SKILL.md`](skills/balle/SKILL.md).

</details>

<details>
<summary><b>Privacy</b></summary>

Runs locally, zero telemetry, zero external crate dependencies. If you enable headless agent analysis, only your own local agent CLI sees file paths and sizes under your account. Every action is logged in `~/.balle/ledger.jsonl`.

</details>

<details>
<summary><b>Uninstall</b></summary>

```bash
./install.sh --uninstall
```

Stops the background patrol and removes `~/.local/bin/balle` and installed skill files while leaving `~/.balle` notes and ledger intact.

</details>

---

<div align="center"><sub>MIT</sub></div>
