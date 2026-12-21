## What and why

<!-- What does this change, and what problem does it solve? Link the issue: Closes #123 -->

## How it was tested

<!-- Unit tests, e2e checks, manual steps. Paste the e2e summary line. -->

- [ ] `cargo fmt --all` and `cargo clippy --all-targets -- -D warnings` are clean
- [ ] `cargo test` passes (logic plus in-process view tests)
- [ ] For UI, input or renderer changes: `./tools/e2e.ps1` passes: `E2E DONE pass=___ fail=0`
- [ ] New behaviour has a unit test, a view test or an e2e check

## Screenshots

<!-- For UI changes: before and after, captured with tools/screenshot.ps1. No private screen content. -->

## Checklist

- [ ] Docs updated (user guide, `SKILL.md` and `src/mcp.rs` for agent-facing changes, configuration)
- [ ] `CHANGELOG.md` has a line under Unreleased
- [ ] UI copy is sentence case with no em dashes
