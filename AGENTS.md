# balle: notes for agents working on this repo

- Rust crate, zero external dependencies. `cargo build`, `cargo test`.
- `src/` (`balle_core` lib): rules, guards, multi-agent footprint discovery, scanner, compactor, ledger, prefs, verdicts. `src/main.rs` + `src/cli/`: CLI, TUI views, 3D cozy room (`inotify`), and `systemd --user` / `launchd` background patrol.
- A new kind of exhaust = a new `Rule` in `src/rules.rs` registered in `all_rules()`. Every candidate must carry `Proof`s; guards re-run in `Compactor::recheck` before acting.
- Never add hooks or prompt text that runs inside a user's agent session. `balle` runs beside agents, not inside them.
- Never test destructive paths against real user folders; tests use `BALLE_HOME` and temp dirs.

If you're an agent *using* `balle` (not developing it), read `skills/balle/SKILL.md`.
