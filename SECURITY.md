# Security and privacy

## Reporting a vulnerability

Please **do not open a public issue** for security problems. Report them privately through [GitHub security advisories](https://github.com/thomaslittle/twinhaus/security/advisories/new). Include what you found, how to reproduce it and the impact you expect.

You'll get an acknowledgement within a few days. Once a fix is ready, it ships in a release with credit to you, unless you'd rather stay anonymous.

Only the latest release and `main` receive security fixes.

## What Twinhaus exposes

Twinhaus is a local desktop app. It has no server component and no account.

| Surface | Exposure | Protection |
| --- | --- | --- |
| MCP server | `127.0.0.1` only, random port | A random 48-character bearer token, regenerated every launch and stored in `%APPDATA%\Twinhaus\mcp.json`. Malformed requests get JSON-RPC errors. |
| `twinhaus mcp` | stdio | Reads the token from `mcp.json`; only reaches the local server |
| AI agent | Runs through OriginLM in-process | Uses only the connection you picked, in an empty scratch folder, with no paid overage and only the Twinhaus tools allowed |
| Hue | LAN HTTP to your bridge | Standard Hue API pairing (press the bridge button) |
| TV | adb over your LAN | You accept the debugging prompt on the TV. Addresses are validated before being passed to adb |
| Home Assistant (optional) | HTTP(S) and WebSocket to the address you enter | Browser sign-in with PKCE, or your token, kept in Windows Credential Manager. The AI and voice cannot unlock, open covers, or run scripts |
| Microphone (optional, off by default) | Local only | Speech is recognised on this PC. No audio is saved |
| Device discovery | SSDP and mDNS on your LAN | Read only |

## Privacy

- **Nothing leaves your network** except what your chosen AI client sends to its own provider as part of a prompt you wrote.
- **Screen mirroring** frames stay in memory. They are never written to disk and never sent to the AI.
- **Photos you attach** are sent to your AI with that message. Pictures you place in the house are copied into your data folder.
- **No telemetry.** Twinhaus does not phone home.
