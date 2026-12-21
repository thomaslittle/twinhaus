# AGENTS.md

Guidance for AI coding agents (Claude Code, Codex, Cursor and others) working in this repository. Humans should read [CONTRIBUTING.md](CONTRIBUTING.md); everything here applies to you too.

## What this is

Twinhaus is a native Windows app in Rust: a 3D digital twin of a home that the user's own AI agent builds and edits through MCP tools. Start with [docs/architecture.md](docs/architecture.md) for the module map and data flow.

## Commands

```powershell
cargo build --release                       # the app (target/release/twinhaus.exe)
cargo test                                  # unit tests, fast, no GPU needed
cargo fmt --all                             # 140-column rustfmt (rustfmt.toml)
cargo clippy --all-targets -- -D warnings   # must be clean
./tools/e2e.ps1                             # in-app end-to-end suite (needs a release build and a GPU)
./tools/screenshot.ps1 -Show "<steps>"      # capture a staged state to look at your UI change
```

All four of fmt, clippy, test and e2e must pass before you call a change done. Report the e2e summary line (`E2E DONE pass=N fail=0`).

## Hard rules

1. **Never inject OS input.** Do not send synthetic mouse or keyboard events to the desktop, and do not focus or move other windows. The user may be working on the machine. Test through the in-app harness (`TWINHAUS_SELFTEST`, `TWINHAUS_SHOW`) and `tools/screenshot.ps1`, which never takes focus.
2. **Never touch the user's real data or running app.** Test with a throwaway `TWINHAUS_DATA` folder (the tools scripts do this). Do not kill a running `twinhaus.exe` you did not start. If a release build is locked by a running instance, build into another target dir: `$env:CARGO_TARGET_DIR="target-dev"`.
3. **Never contact real devices from tests.** No adb commands or key events to TVs, no screen captures, no Hue writes to a real bridge. The harness blocks capture and adb unless `TWINHAUS_ALLOW_*` is set; do not set it in automated runs. Use `tools/mock_bridge.py` for Hue.
4. **Never send prompts to a real AI from tests.** `e2e::running()` guards dispatch. Use the `faketurn` harness step to exercise the agent UI.
5. **No em dashes (U+2014) in UI copy, tool descriptions, the skill or the docs.** A unit test enforces this for UI and tool text. Use a colon, a comma, parentheses or two sentences.
6. **Free and open-source dependencies only**, with licences compatible with MIT OR Apache-2.0.
7. **Nothing from a real home goes in this repository.** No floor plans, room photos, device lists or addresses, and no scenes modelled on them. The sample and demo rooms are invented; keep them that way.
8. **Don't commit screenshots that show real screen content, LAN addresses, device names or account details.** Stage states with the harness and the mock bridge instead.

## Conventions

- **Everything is an op.** Changes to a room go through `home::apply()` or `Twinhaus::run_ops()`, never by editing the scene or layout directly. Hand edits use `user_ops()` so they get a history revision and an Undo toast.
- **One revision per user-visible change.** Agent batches and imports record a baseline and then one revision.
- **Agent-facing text is a budget.** The `home_apply` description in `src/mcp.rs` and `skills/twinhaus/SKILL.md` are sent to models on the user's own plan. Keep them short and exact, and update both when you add or change an op or kind.
- **Units are feet and degrees** everywhere in the home document and tools.
- **UI copy is calm and plain.** Sentence case, short, no exclamation marks, no jargon. Say what happened ("Deleted the twin bed") and offer Undo.
- **Comments explain why**, not what. Module docs (`//!`) say what a file owns.
- **Tests come with changes.** Logic gets a unit test in `src/tests.rs` (or a module test). Anything a user can click or type gets an e2e check in `src/e2e.rs` that drives real input paths (`app.feed(ViewInput::...)`, `handle_key`).

## Where things go

| You are adding | Touch |
| --- | --- |
| A prefab kind | `src/prefabs.rs` (`CATALOG`, `build`, `pretty`), `skills/twinhaus/SKILL.md` |
| An agent op | `src/home.rs` or `Twinhaus::run_ops` in `src/studio.rs`, `src/mcp.rs`, `SKILL.md`, tests |
| A floor plan format | `src/floorplan/` (see [docs/floor-plans.md](docs/floor-plans.md)), a fixture in `tests/fixtures/plans/` |
| A keyboard shortcut | `handle_key` in `src/app.rs`, the help card in `src/app.rs`, `docs/user-guide.md` |
| The demo home | `assets/demo_home.json`, `src/demo.rs` |
| A palette action | `src/palette.rs` |
| A right-click action | `MenuAction` in `src/edit_ui.rs` |
| A harness step | `src/selftest.rs`, the table in `docs/testing.md` |
| A config key | `Config` in `src/app.rs`, `docs/configuration.md` |

## Gotchas

- `wgpu` is pinned to the exact version GPUI Fast's DirectComposition path uses. Do not bump it on its own.
- The viewport is a DirectComposition visual over the GPUI window. Overlays that need clicks over the 3D view must also update the viewport input mask (see `update_mask` in `src/app.rs`).
- The renderer keeps live textures (monitors, TV, pictures) across scene rebuilds by key. If a material stops showing a picture, check `rebind_live` and the texture key.
- On Windows with PowerShell 7, `$env:X = ""` leaves an empty variable rather than removing it. Code that checks harness flags treats empty as unset; use `Remove-Item Env:X` in scripts.
