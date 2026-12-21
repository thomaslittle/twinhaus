# Connect Home Assistant

Twinhaus can put the devices from your own [Home Assistant](https://www.home-assistant.io) into your 3D rooms: lights glow in the room as they do at home, and you can switch them from the twin.

> **Status: experimental.** The connection is tested against a simulated Home Assistant, not yet a real one. Expect rough edges, and please [report them](https://github.com/thomaslittle/twinhaus/issues/new?template=bug_report.yml).

## What you need

- Home Assistant running somewhere this PC can reach, such as `http://homeassistant.local:8123`.
- An account on it. A non-admin account is enough, and safer.

Twinhaus talks to Home Assistant directly. There is no Twinhaus server in between and no add-on to install.

## Connect

1. Open Twinhaus and go to the **Controls** tab.
2. Scroll to **Home Assistant**, type the address. Leave off any path: `http://homeassistant.local:8123`, not `.../lovelace`.
3. Then either:
   - choose **Sign in with Home Assistant** and approve it in your browser, or
   - paste a long-lived access token and choose **Connect with token**. To make one, open your profile in Home Assistant, then *Security*, then *Long-lived access tokens*.
4. When it says **Connected**, open the room you want, and choose **Add devices to room**.

The token is kept in Windows Credential Manager. Only the address is written to `config.json`.

## What comes in

| Home Assistant | In the room | You can |
| --- | --- | --- |
| `light` | A lamp that lights the room | Switch, dim, set colour |
| `switch`, `fan` | A smart plug | Switch |
| `climate` | A thermostat with its reading | Set temperature and mode |
| `lock` | A lock with its state | Lock |
| `sensor`, `binary_sensor` | A sensor with its reading | Read |

Sensors come in for temperature, humidity, power, energy, battery, light level, CO2, doors, windows, motion, occupancy, moisture and smoke. Other entities are left out.

## What it will not do

The AI and voice control can never unlock a lock, open a cover, change an alarm, or run a script, automation or shell command. This is a fixed list in `src/homeassistant.rs`, not a setting.

## If it does not connect

| You see | Try |
| --- | --- |
| *Enter a valid address* | Remove the path, spaces and any user name from the address |
| *Could not connect. Check the address and token* | Open the same address in a browser on this PC. If that fails, it is the network or Home Assistant |
| *Reconnecting* | Home Assistant restarted or the PC slept. It retries by itself |
| `homeassistant.local` does not resolve | Use the IP address shown in your router |

## No Home Assistant yet?

You do not need it to use Twinhaus. If you want to start, pick one of the [official installation methods](https://www.home-assistant.io/installation/):

- **A small dedicated machine** (Home Assistant Green, a Raspberry Pi or a spare mini PC) is the best choice. It keeps running when your PC sleeps and finds devices on your network without extra setup.
- **A virtual machine** on a computer that stays on, with bridged networking.
- **A container** on a Linux machine that stays on, with host networking so discovery works.

Avoid running it inside WSL on the PC you use every day. It stops when Windows sleeps or WSL restarts, its networking gets in the way of device discovery, and its data goes when the WSL distribution goes.

Whichever you choose, finish Home Assistant's own setup first and check that a light works there. Then connect Twinhaus. Turn on Home Assistant's automatic backups and keep a copy on another machine.
