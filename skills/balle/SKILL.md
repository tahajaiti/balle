---
name: balle
description: >
  Disk space and coding-agent exhaust cleanup on Linux and macOS with the `balle` CLI.
  Use when the user says the disk/storage is full or low, asks "how are we on storage",
  "what's eating my disk", "free up space", "clean up", hits ENOSPC / "No space left on
  device", or mentions balle. Finds only what coding agents (Claude Code, Codex, Gemini CLI,
  Antigravity, OpenCode) left behind, proves it's safe, and cleans it up.
---

# balle

`balle` cleans up after coding agents, and only after them. It learns where Claude Code, Codex,
Gemini CLI, Antigravity, and OpenCode have worked from their session records and live `/proc`
processes, finds exhaust there (dead git packs, unreachable loose git objects, Codex undo-store
objects, OpenCode shadow snapshot repos, Antigravity `scratch/` and `browser_sandbox/`, Gemini CLI
temp logs, task worktrees, `/tmp` scratch, stale compiler caches, old tool versions, identical CoW
reflinkable files), and runs **guards** before touching anything. Optionally a headless read-only
agent (`claude -p`, `codex exec`, `gemini -p`, or `opencode run`) reviews candidates and can veto
them. It ignores anything an agent didn't make.

| guard | meaning |
|---|---|
| agent | provably agent output (workspace an agent ran in, agent home, or transcript-referenced scratch) |
| quiet | nothing *anywhere inside* written in the quiet window (default 24h) |
| idle | no process has a file inside open or is sitting in it (fast native `/proc` scan on Linux, `lsof` on macOS) |
| unprotected | not on the user's protect list (plus `~/.ssh`, `~/.gnupg`, keyrings, cloud creds, mail/browser stores) |
| git | any checkout inside has no uncommitted or unpushed work (`HEAD` and all branches) |
| writable | not deliberately write-protected |
| writer | no git pack/gc process running (for git exhaust) |

## Rules for you

1. **Never `rm` to free space yourself.** Go through `balle` so every removal is guarded,
   re-checked right before acting, and logged in `~/.balle/ledger.jsonl`.
2. **Never clean without the user's yes**, unless they explicitly asked you to clean in this
   conversation. Show them what you'd do first.
3. **Lead with numbers and proof, not guesses.** Quote the measured sizes and the
   guard results. If something is unknown, run `balle why <path> --json` instead of saying "probably".
4. **Respect the directive.** Don't edit `~/.balle/directive.json` by hand, don't add
   `--force`, and don't turn on rules the user has off (e.g. `agent.transcripts`) unless asked.

## Commands (all take `--json`)

```bash
balle --json                 # disk free, burn rate, hours to full
balle doctor --json          # OS, CoW reflink support (FICLONE/APFS), patrol status, detected agents
balle scan --json            # candidates + heldBack + advisories + review (the analyst's verdicts)
balle scan --fast --json     # rules only (skip spawning another analyst; use this if YOU are the agent)
balle scan --deep --json     # + identical-file twins (FICLONE / APFS clone-merge) + stale work folders
balle top --hours 24 --json  # what has been written recently, by folder: "what's eating it"
balle why <path> --json      # guard results for any path, and which rule (if any) claims it
balle clean <id> <id>        # clean specific candidates from the last scan (asks for no input)
balle clean --ready --yes    # everything safe (lossless/regenerable/orphan) from the last scan
balle clean <id> --dry-run   # show exactly what would happen
balle rescue --json          # inspect items in the holding bay (`balle rescue <id>` restores)
balle report --json          # what's been reclaimed, by agent and rule
```

## Typical flow

1. `balle --json`: report free space and time-to-full in one line.
2. `balle scan --fast --json` (you are already an agent; don't spawn another one to review), then show the user a short table: id, size, tier, what it is, and the
   one proof that matters most (usually `quiet`). Group by tier:
   - `lossless` / `regenerable` / `orphan`: safe exhaust
   - `judgment`: might be work; always ask item by item
3. Mention `advisories` (leaks to fix at the source) in one line each.
4. On "yes": `balle clean <ids>`, then report measured freed bytes and new free space.
5. Learn their context: when the user says why they want something kept or gone ("never touch
   final renders", "always clear /tmp venvs"), save it with `balle note "<their rule>"`. A note
   that names a path and says keep/never/don't also protects that path outright. If they have
   a doc about their projects, link it: `balle note --file <path.md>`. Notes for one project go in
   `BALLE.md` at that project's root. `balle`'s engine treats all of this as outranking its rules on
   every scan, and the background patrol keeps following those calls. `balle note` lists it.
6. If space is still short, `balle top` shows where new bytes are coming from. Propose, don't delete.

Tiers: `lossless` (nothing lost: CoW `FICLONE` reflinks / APFS clones), `regenerable` (rebuilds on demand),
`orphan` (nothing references it), `judgment` (the user decides).
