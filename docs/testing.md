# Testing

Twinhaus uses a layered test pyramid. Fast tests carry most of the weight;
only behaviour that truly needs a window or a GPU runs in the heavier layers.

| Share | Layer | Runs in | Command |
| --- | --- | --- | --- |
| ~60% | Logic and document tests | `cargo test`, both CI OSes | `cargo test` |
| ~30% | In-process GPUI view tests | `cargo test`, both CI OSes | `cargo test view_tests` |
| ~8% | Golden frames (Linux, mesa) | optional, not wired yet | see below |
| ~2% | Self-driving app smoke | local or opt-in nightly | `./tools/e2e.ps1` |

Everything except the smoke layer runs without a window server, a GPU, a
network or an AI account. No layer injects OS mouse or keyboard input.

## Logic tests

```powershell
cargo test
cargo test -- --ignored        # the one capture test that reads the real screen
```

There are 88 `#[test]` functions: 42 in `src/tests.rs`, 44 in module
tests next to the code, and 2 in `src/view_tests.rs`. They cover home ops and
their error messages, roofs and room shells, every prefab kind with odd
parameters, custom parts, pictures, wall moves, monitor arrangement, history
and undo, house import and export, every floor plan fixture in
`tests/fixtures/plans/`, PDF rendering, MCP dispatch, the adb and EDID
parsers, daylight, the palette's fuzzy ranking and the chat text helpers.

One capture test is `#[ignore]`d because it reads the real screen. Run it by
hand with `cargo test -- --ignored` if you are working on capture. The five
screen capture tests and the PDF rendering test are Windows-only, so the Linux
job runs 82 of the 88.

## In-process GPUI view tests

```powershell
cargo test view_tests
cargo nextest run view_tests
```

`src/view_tests.rs` uses GPUI's own test platform: `TestAppContext`,
`VisualTestContext` and `#[gpui::test]`. A test builds a real element tree
with the shared desktop widgets (`text_input::TextInput`, `ui::button`), types
with `simulate_input`, clicks with `debug_bounds` plus `simulate_click`, and
advances timers with `executor().advance_clock` instead of sleeping. No window
is opened on the desktop and no GPU is created.

The current smoke covers the studio composer and its send and clear buttons.
Add a view test when you change shared controls, focus handling, input or
layout. Keep app services (Hue, adb, MCP, the AI agent) out of these tests:
pass the state a widget needs instead of building `Twinhaus`.

`test-support` comes from the `gpui` dev-dependency. It is only compiled for
tests, so the release binary does not pay for it.

## Slow tests and nextest

`.config/nextest.toml` sets a 60 second slow timeout (90 seconds in the CI
profile) and terminates a test after two slow periods. A test that sits that
long is usually waiting on a timer, an event loop or the network rather than
doing work, so the timeout turns a hang into a named failure. CI runs
`cargo nextest run --locked --profile ci`.

```powershell
cargo nextest run
cargo nextest run --profile ci
```

`cargo test` still works and is the fallback when nextest is not installed.

## The end-to-end suite

The e2e suite (`src/e2e.rs`) runs **inside the real app**, driving it through
the same code paths a user does: viewport picking and dragging through the real
input handler, keyboard shortcuts, the studio composer, agent tool calls, the
MCP server over real HTTP, house view, the palette, editing, pictures and
floor plan import. It has 11 phases and over 230 checks.

```powershell
cargo build --release
./tools/e2e.ps1               # a returning user
./tools/e2e.ps1 -Onboarding   # a clean install
./tools/e2e.ps1 -Timeout 180 -Report e2e.json
```

The script starts Twinhaus with `TWINHAUS_SELFTEST=1` in a throwaway data
folder, waits for it to quit and prints the summary. Each check logs `E2E PASS`
or `E2E FAIL` with details, and the result is written to `e2e.json`. The
process exits non-zero on any failure.

This layer is **not part of pull request CI**. It needs a GPU,
DirectComposition and a desktop session, and it takes up to four minutes, so it
is a local pre-merge check for UI and renderer work, plus an opt-in nightly
smoke on a GPU runner. The nightly workflow is
`.github/workflows/smoke.yml`; set the repository variable
`TWINHAUS_SMOKE_RUNNER` to a self-hosted Windows runner label to enable it.
Without the variable the job is skipped.

What the suite never does:

- inject OS mouse or keyboard input (it can run while you use the PC)
- touch your real `%APPDATA%\Twinhaus` data or a running Twinhaus
- capture your screens or contact a TV (blocked unless `TWINHAUS_ALLOW_CAPTURE` or `TWINHAUS_ALLOW_ADB` is set)
- send a prompt to a real AI (the model-switch phase talks only to its own loopback provider)

Untrusted or hardware-bound flows stay out of CI: there is no SendInput test,
no adb test, no screen capture soak and no long Python run. Use
`tools/mock_bridge.py` for Hue and the harness steps below for UI states.

### Adding an e2e check

Checks are grouped into phases (functions like `editing` or `house_view`) that
receive the app and a `Report`:

```rust
fn my_feature(app: &mut Twinhaus, r: &mut Report, cx: &mut Context<Twinhaus>) {
    r.section = "my_feature";
    app.reset_sample(cx);
    // Drive the app the way a user would, then assert on state.
    app.handle_key("v", false, false, cx);
    r.check("v-opens-house-view", app.house_view.is_some(), "");
}
```

Call the phase from the sequence in `e2e::spawn`. Prefer driving real input
(`app.feed(ViewInput::...)`, `handle_key`) over calling internals, so the check
covers what a user actually does.

## Golden frames

There is no golden-frame suite yet. When one is added, render a small,
deterministic view on Linux with mesa's software Vulkan/GL path, compare a
handful of frames with a tolerance, and keep it on the nightly workflow rather
than the pull request path. Good candidates are the panel chrome, the palette
and one room state; avoid live monitors, video and time-of-day animations.

### The model-switch check

`model-switch` is the one phase that talks to a provider, and the provider is a script on loopback run by the suite itself (`src/e2e_ai.rs`). It proves that changing model mid-conversation carries the first model's turns to the second through OriginLM's real HTTP adapter, not through a UI fake.

The phase starts a `tiny_http` server on `127.0.0.1:0` that answers Ollama's `/api/tags`, `/api/show` and `/api/chat` for two models, `e2e-model-a` and `e2e-model-b`, and records every chat body. It then points the in-process OriginLM runtime at that endpoint with `StartOptions.endpoints` (an empty test home, so no installed client is discovered) and uses the app's own paths: the composer, `Cmd::Connect`, `sessions.create`, a turn, `sessions.switchModel` and a second turn. The assertions read the recorded bodies: model B must receive the app instructions, the prior user turn and the prior assistant reply as role-tagged messages, plus the new user turn, and never a single `[OriginLM conversation handoff]` block.

The suite only leaves the real providers alone when `TWINHAUS_SELFTEST=1` and either the phase called `e2e_ai::start()` or `TWINHAUS_E2E_AI=<base-url>` was set. A normal launch never loads any of it, and no prompt reaches a real AI.

```powershell
cargo build --release
./tools/e2e.ps1
```

The phase is part of the normal run, so there is nothing extra to start. It needs a GPU like the rest of the suite, runs in the app's own window in a throwaway data folder, injects no OS input, never takes focus, and sends no network request outside `127.0.0.1`. Look for `E2E PASS model-switch/...` in the log; `./tools/e2e.ps1` prints failures and the summary, and the log keeps the passes.

To check the scripted provider without opening a window, run its unit test: `cargo test scripted_provider`. It covers the same `/api/tags`, `/api/show` and `/api/chat` shapes OriginLM uses.

## The screenshot harness

`TWINHAUS_SHOW` stages an app state on launch, which is how the images in
`docs/images` are made and how visual changes are reviewed. The stills and film
of the demo home come from `tools/demo-media.ps1`, which renders off-screen.

```powershell
python tools/mock_bridge.py      # optional: five fake Hue lights
./tools/screenshot.ps1 -Bridge 127.0.0.1:8080 -Show "faketurn" -Wait 16 -Out studio.png
```

`tools/screenshot.ps1` runs an isolated instance, resizes it without taking
focus and captures only that window. Steps are separated by `|`:

| Step | Effect |
| --- | --- |
| `select=<id>`, `hover=<id>`, `focus=<id>` | Select, hover or focus an object |
| `ctx=<id>` | Open the right-click menu on an object |
| `grid`, `walls`, `help` | Layout mode, walls on, the shortcut card |
| `yaw=`, `pitch=`, `dist=` | Camera |
| `scene=<0-4>`, `daylight=live\|day\|evening\|night` | Lighting |
| `tab=studio\|controls`, `screen=welcome\|discover\|create` | Panels and onboarding |
| `prompt=<text>`, `submit` | Type into the composer (use `_` for spaces) |
| `faketurn[=<text>]` | A complete scripted agent turn with animations, no AI involved |
| `chat-selection=user\|code` | After a scripted turn, select all text in the last user message or assistant code block for production selection-paint comparisons |
| `ops=<json>` | Run a `home_apply` batch |
| `undo`, `redo` | Undo or redo the latest agent batch |
| `nobridge` | Act like a PC with no smart lights |
| `demo` | Open the demo home, seen whole |
| `hero=<set>` | Render a set of fixed cameras off-screen at 1920x1080 and quit (see `tools/hero.ps1`, `tools/demo-media.ps1` and `src/hero.rs`) |
| `film=<set>` | Render a set of camera moves off-screen as numbered frames and quit |
| `palette=<query>` | Open Ctrl+K with a query |
| `house`, `preset=<kind>`, `addroom=<name>`, `openroom=<name>` | Rooms and house view |
| `sheet=rooms\|history`, `saveversion=<name>` | Sheets |
| `picture=<path>`, `plan=<path>` | Hang a picture, import a plan |
| `tvon=<ms>`, `tvoff`, `tvstate=<state>`, `pattern` | TV and live-screen test patterns |
| `toast=<text>`, `noai` | A toast, or pretend no AI is signed in |

## CI

`CI` runs on every push to `main` and every pull request:

| Job | OS | What it runs |
| --- | --- | --- |
| Format | Ubuntu | `cargo fmt --all --check` |
| Clippy and tests | Windows | clippy, nextest, release build, package |
| Tests (Linux) | Ubuntu | clippy, nextest |

The Linux job installs the GPUI build dependencies (Wayland, X11, xkbcommon,
fontconfig, freetype) and then runs the same logic and view tests. It does not
open a window.

`Desktop smoke` is separate: nightly and manual only, and skipped unless
`TWINHAUS_SMOKE_RUNNER` is set.

## Before you open a pull request

```powershell
cargo fmt --all
cargo clippy --all-targets -- -D warnings
cargo test
cargo build --release; ./tools/e2e.ps1   # UI, input or renderer changes
```

CI runs fmt, clippy and the unit plus view tests on Windows and Linux. Run the
e2e suite locally when you touched the viewport, panels, input handling or the
renderer, and paste the summary line in your PR.

## Voice and Home Assistant controls

Build the release with `--features kit-replay` to include in-process pointer
and text checks in `tools/e2e.ps1`. They exercise the microphone and room
pickers, wake enable and mute, direct command start, finish and cancel, masked
token entry and invalid-address handling. The harness substitutes a fixture
microphone and never opens audio capture or a browser. The agent safety check
rejects an unlock through `home_apply`.

For a hands-on check with a real microphone and a scripted Home Assistant, see
[Hey Twin](hey-twin.md#testing-without-a-home).
