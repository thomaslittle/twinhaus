# Contributing to Twinhaus

Thanks for helping. Bug reports, ideas, docs fixes, new prefab kinds, floor plan formats and device integrations are all welcome. Using an AI agent to help is fine too: point it at [AGENTS.md](AGENTS.md).

## Ways to contribute

- **Report a bug** with the [bug report form](https://github.com/thomaslittle/twinhaus/issues/new?template=bug_report.yml). Include your Windows version, GPU and steps to reproduce. A log helps: run with `$env:RUST_LOG="twinhaus=debug"`.
- **Request a feature** with the [feature request form](https://github.com/thomaslittle/twinhaus/issues/new?template=feature_request.yml). Describe the problem first, then the solution you imagine.
- **Ask a question or share a build** in [Discussions](https://github.com/thomaslittle/twinhaus/discussions).
- **Pick up an issue.** Issues labelled [`good first issue`](https://github.com/thomaslittle/twinhaus/labels/good%20first%20issue) are scoped and well described. Comment to claim one so work isn't duplicated.

For anything large (a new subsystem, a new dependency, a change to the home document format), open an issue or discussion before writing code so we can agree on the shape.

## Development setup

1. Windows 10 or 11 with a DirectX 12 GPU.
2. [Rust](https://rustup.rs) stable. `rust-toolchain.toml` selects it and adds rustfmt and clippy.
3. Clone and run:

   ```powershell
   git clone https://github.com/thomaslittle/twinhaus
   cd twinhaus
   cargo run --release
   ```

4. Optional: `python tools/mock_bridge.py` gives you five fake Hue lights. See [docs/configuration.md](docs/configuration.md).

The app crate is compiled at `opt-level = 3` even in debug builds so the viewport stays smooth; dependencies stay at the debug profile so rebuilds are quick.

## Making a change

1. Fork, then branch from `main`: `feat/palette-recent-rooms`, `fix/loft-ladder-clipping`, `docs/floor-plan-units`.
2. Keep each pull request to one logical change. Several small PRs beat one large one.
3. Add or update tests (see below).
4. Update the docs your change affects: the user guide for features, `SKILL.md` and `src/mcp.rs` for agent-facing changes, `docs/configuration.md` for settings.
5. Add a line under **Unreleased** in [CHANGELOG.md](CHANGELOG.md).

### Checks

```powershell
cargo fmt --all
cargo clippy --all-targets -- -D warnings
cargo test
cargo build --release; ./tools/e2e.ps1
```

CI runs formatting, clippy and unit tests on Windows. The e2e suite needs a GPU, so run it locally and include the `E2E DONE pass=N fail=0` line in your PR. For UI changes, attach a before and after captured with `tools/screenshot.ps1`.

### Tests

- **Logic** (ops, parsers, geometry, history) gets a unit test in `src/tests.rs` or a `#[cfg(test)]` module next to the code.
- **Anything a user can click, drag or type** gets a check in `src/e2e.rs` that drives the real input path. See [docs/testing.md](docs/testing.md).
- **Floor plan readers** get fixtures in `tests/fixtures/plans/`, including a broken file.

Tests must never inject OS input, touch real user data, contact real devices or call a real AI. The harness enforces most of this; see [AGENTS.md](AGENTS.md#hard-rules).

## Style

- `rustfmt` with the repo's `rustfmt.toml` (140 columns). Clippy clean with `-D warnings`.
- Prefer clear names and small functions over comments. When you do comment, explain why.
- Every module starts with a `//!` line saying what it owns.
- No new `unsafe` without a `// SAFETY:` comment.
- Dependencies must be free and open source with licences compatible with MIT OR Apache-2.0. Say why in the PR when you add one.

### UI copy

Twinhaus speaks plainly and calmly.

- Sentence case for labels and buttons ("Choose a picture", not "Choose A Picture").
- Say what happened and offer a way back: "Deleted the twin bed · Undo".
- No exclamation marks, no jargon in user-facing text, and **no em dashes** (a test enforces this).

## Commit messages

Use [Conventional Commits](https://www.conventionalcommits.org):

```
feat(palette): show recent rooms first
fix(floorplan): read DXF arcs drawn clockwise
docs: explain the e2e harness steps
```

Types: `feat`, `fix`, `perf`, `refactor`, `test`, `docs`, `build`, `ci`, `chore`. Scope is optional and usually a module name.

## Pull request review

A maintainer will review within a few days. Expect questions; they're about the code, not you. Once approved, the PR is squash-merged with its title as the commit message.

## Licensing

Twinhaus is dual licensed under [MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE). Unless you say otherwise, any contribution you intentionally submit for inclusion is dual licensed the same way, without additional terms or conditions.

## Code of conduct

Everyone taking part is expected to follow the [Code of Conduct](CODE_OF_CONDUCT.md).
