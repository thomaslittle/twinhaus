<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/brand/twinhaus-lockup-dark.svg">
    <img src="assets/brand/twinhaus-lockup-light.svg" height="84" alt="Twinhaus">
  </picture>
</p>

<h3 align="center">Your place, in miniature.</h3>

<p align="center">A 3D model of your home, so you can try the sofa on the other wall before you lift it.<br>Free and open source, for Windows.</p>

<p align="center">
  <a href="https://github.com/thomaslittle/twinhaus/releases">Download</a> ·
  <a href="docs/user-guide.md">User guide</a> ·
  <a href="docs/home-assistant.md">Connect your home</a> ·
  <a href="CONTRIBUTING.md">Contribute</a>
</p>

[![The Twinhaus demo home, five furnished rooms seen from above, turning from morning to night](docs/media/twinhaus.webp)](docs/media/twinhaus-1080p.mp4)

<p align="center"><sub>This is the app itself, not a mock-up. <a href="docs/media/twinhaus-1080p.mp4">Watch in 1080p</a></sub></p>

## Look around first

Press **Look around** when it opens. You'll be standing over a furnished five-room house, and you can push the sofa somewhere better or see how the library looks at 9 pm. It works without an account, and nothing has to be connected.

<table>
  <tr>
    <td width="50%"><a href="docs/media/studio-day.jpg"><img src="docs/media/studio-day.jpg" alt="The garden studio by day"></a></td>
    <td width="50%"><a href="docs/media/studio-night.jpg"><img src="docs/media/studio-night.jpg" alt="The garden studio at night, lit by its own lamps"></a></td>
  </tr>
</table>

## Then make it yours

![The app: a chat on the right, and the room it just gave a pitched roof on the left](docs/media/app-studio.jpg)

<p align="center"><sub>A scripted turn from the test suite, not a live AI reply. The edits to the room are real.</sub></p>

Drag the furniture yourself, or type something like "put the bed under the window and find room for a reading chair" and Claude Code or Codex will move it for you, using the account you already have. If it was better before, press Undo.

If you have a floor plan, drop it in and the rooms come out at their real size. [DXF, SVG, IFC, RoomPlan and Sweet Home 3D files](docs/floor-plans.md) all work.

Philips Hue lights work both ways. Dim the lamp next to you and the little one dims too. Your monitors and an Android TV can show their live picture in the model, mostly for fun.

## What's finished and what isn't

| | |
| --- | --- |
| 3D home, editing by hand, floor plan import | Ready |
| Building with Claude Code or Codex | Ready, once one of them is installed and signed in |
| Philips Hue, live monitors, Android TV | Ready, and optional |
| [Home Assistant](docs/home-assistant.md) | Early. It passes against a simulated Home Assistant. It hasn't been proven on a real one yet |
| [Hey Twin](docs/hey-twin.md), voice control | Early, and hidden until you install its speech models. It still misses its own name when you say it quickly |
| macOS and Linux | Not yet, sorry |

## Quick start

**Requirements:** Windows 10 or 11 and a DirectX 12 graphics card.

Download the portable build from [Releases](https://github.com/thomaslittle/twinhaus/releases), unzip it and run `twinhaus.exe`. The app isn't code signed yet, so Windows will probably warn you the first time.

Or build it with [Rust](https://rustup.rs) stable:

```powershell
git clone https://github.com/thomaslittle/twinhaus
cd twinhaus
cargo run --release
```

The first build takes a few minutes and downloads a speech runtime. Good moment for a coffee.

## Where your home is kept

On your PC, in a folder you can copy. Twinhaus has no account and doesn't track you. If you ask an AI to change something, your message goes to that AI's provider, the same as when you use it anywhere else. [Security and privacy](SECURITY.md) lists every connection the app makes.

## Use it from your own agent

With Twinhaus open:

```powershell
claude mcp add twinhaus -- "C:\path\to\twinhaus.exe" mcp
```

`twinhaus mcp` is a stdio bridge to the running app's loopback server. The studio's AI menu also has **Copy MCP command** and **Install skill**, which copies the [builder skill](skills/twinhaus/SKILL.md) into `~/.claude/skills`.

## Documentation

| Guide | What's in it |
| --- | --- |
| [User guide](docs/user-guide.md) | Every feature: the studio, editing, pictures, import, house view, live devices, keys |
| [Home Assistant](docs/home-assistant.md) | Connect your own home, or start from nothing |
| [Hey Twin](docs/hey-twin.md) | Voice control: what is proven, and the roadmap |
| [Agent tools](docs/agent-tools.md) | The MCP tools, every op, and how to add new ones |
| [Architecture](docs/architecture.md) | Module map, data flow, the renderer and the home document |
| [Floor plans](docs/floor-plans.md) | Supported formats and how to add a reader |
| [Testing](docs/testing.md) | Unit tests, the in-app end-to-end suite, and the screenshot harness |
| [Configuration](docs/configuration.md) | Data folder, `config.json` keys and environment variables |
| [Security and privacy](SECURITY.md) | What runs locally, what the MCP server exposes, how to report issues |

## Contributing

Yes please. Start with [CONTRIBUTING.md](CONTRIBUTING.md). Coding agents should read [AGENTS.md](AGENTS.md) first.

[Report a bug](https://github.com/thomaslittle/twinhaus/issues/new?template=bug_report.yml), [ask for a feature](https://github.com/thomaslittle/twinhaus/issues/new?template=feature_request.yml), or post a picture of your place in [Discussions](https://github.com/thomaslittle/twinhaus/discussions). New furniture and new floor plan formats are good first things to add.

## Acknowledgements

- [GPUI Fast](https://github.com/longbridge/gpui-fast), Zed's GPUI with rendering and layout optimizations, for the window and interface
- [wgpu](https://github.com/gfx-rs/wgpu) for the renderer, and [gpui-motion](https://github.com/1bye/gpui-motion) for springs
- [OriginLM](https://github.com/thomaslittle/originlm) for running your local AI agents in-process
- [Geist](https://github.com/vercel/geist-font) (SIL OFL 1.1, licence in `assets/fonts`)
- [IBM Plex Sans](https://github.com/IBM/plex) (SIL OFL 1.1, licence in `assets/fonts/OFL-IBMPlex.txt`)
- [sherpa-onnx](https://github.com/k2-fsa/sherpa-onnx) (Apache 2.0) and [ONNX Runtime](https://github.com/microsoft/onnxruntime) (MIT) for local speech
- The demo home is invented. Its rooms, textures and the brand mark are original work, generated by `assets/blender/build_scene.py` and `assets/demo_home.json`

Philips Hue is a trademark of Signify. Twinhaus is not affiliated with Signify, Home Assistant, Anthropic, OpenAI or Google.

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or [MIT license](LICENSE-MIT) at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in Twinhaus by you, as defined in the Apache-2.0 license, shall be dual licensed as above, without any additional terms or conditions.
