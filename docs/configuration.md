# Configuration

Twinhaus works with no configuration. Everything here is optional.

## Data folder

Everything lives in `%APPDATA%\Twinhaus`, or in the folder named by `TWINHAUS_DATA`.

| Path | Contents |
| --- | --- |
| `config.json` | Settings, Hue pairing, light bindings, hand-made layout changes |
| `house.json` | Every room and item. Autosaved after each change |
| `history/` | Revisions and named versions |
| `chat.json` | The studio conversation |
| `pictures/` | Copies of pictures placed in the house |
| `attachments/` | Images pasted into the chat |
| `template/` | Optional `sample_home.glb` and `scene.json` to use in place of the shipped sample room |
| `mcp.json` | The running app's MCP address and token (rewritten every launch) |
| `agent-workspace/` | An empty scratch folder the AI agent runs in |
| `originlm/` | OriginLM's state |

To see onboarding again, move `house.json` away and set `"onboarded": false` in `config.json`. Unknown keys in `config.json` are preserved.

## `config.json`

| Key | Type | Default | Meaning |
| --- | --- | --- | --- |
| `ha_url` | string | none | Home Assistant address; its token is stored in Credential Manager |
| `voice` | object | disabled | Local model paths, microphone, room and optional `wake_phrase`; see [Hey Twin](hey-twin.md) |
| `bridge_ip` | string | discovered | Hue bridge address, with an optional port (`"127.0.0.1:8080"`) |
| `username` | string | from pairing | Hue API username |
| `bindings` | object | `{}` | Which Hue light id drives which lamp |
| `onboarded` | bool | `false` | Skip the first-run screens |
| `daylight` | string | `"live"` | `"live"` follows the clock, or `"day"`, `"evening"`, `"night"` |
| `mirror_screens` | bool | `true` | Show what is on your real monitors on the 3D ones |
| `tv_ip` | string | discovered | Android TV address for adb, when the scan cannot find it |
| `remotif_url` | string | none | Shows a link to Remotif when a TV has network debugging off |
| `tv_on`, `monitors_on`, `hub_on` | bool | `true` | Screen power in the model |

## Environment variables

| Variable | Effect |
| --- | --- |
| `TWINHAUS_DATA` | Use this data folder instead of `%APPDATA%\Twinhaus` |
| `TWINHAUS_STATS` | Set to `1` to show frame times and draw counts under the Controls panel |
| `TWINHAUS_SELFTEST=1` | Run the end-to-end suite on launch (uses a temporary data folder if `TWINHAUS_DATA` is unset) |
| `TWINHAUS_E2E_QUIT=1` | Quit when the suite finishes (exit code 1 on failure) |
| `TWINHAUS_SHOW=<steps>` | Stage a state for screenshots. See [testing.md](testing.md#the-screenshot-harness) |
| `TWINHAUS_ALLOW_CAPTURE=1` | Allow screen mirroring while the harness is active |
| `TWINHAUS_ALLOW_ADB=1` | Allow adb while the harness is active |
| `TWINHAUS_MANUAL_FIXTURE=1` | Isolated interactive voice fixture, launched by `tools/manual-voice-fixture.ps1` with temporary data and loopback Home Assistant |
| `TWINHAUS_BENCH=1` | Orbit continuously and log frame times |
| `TWINHAUS_CAPTURE_DEBUG=1` | Verbose screen capture logging |
| `RUST_LOG` | Log filter, for example `twinhaus=debug` |

## Developing without hardware

```powershell
python tools/mock_bridge.py
```

Then set `"bridge_ip": "127.0.0.1:8080"` and `"username": "test"` in `config.json` (or in a `TWINHAUS_DATA` folder). The mock serves five lights and prints every change it receives.

## Migrating from HueHaus

A HueHaus-era config and single-room `home.json` are migrated on first launch by copying. The originals are never moved or deleted.
