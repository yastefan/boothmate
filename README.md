# Boothmate

A portable companion for grandMA3. Boothmate makes a cheap MIDI controller feel like part of the console, with real feedback, and lets the lights follow the DJ: it reads beat, tempo and song structure from Pioneer CDJs. It runs without installation, from the same USB stick as your show files, on macOS and Windows.

![Boothmate's Live view: tempo master, beat, phrase countdown and waveform timeline](docs/images/live.png)

## Why

Many clubs run their lights on grandMA3, but the front of house is small, shared with sound, and often staffed by whoever is on that night. A full console or command wing costs a lot and takes space, just to busk along with the DJ. grandMA3 onPC on a laptop, with a DMX-key or a node for the output, runs the same show. What it lacks is something to put your hands on.

A MIDI controller is the obvious answer, and in grandMA3 it is a chore. The built-in MIDI remotes only receive: pads don't show what is running, motor faders don't follow a page change, and every control is a line in a remote table. Boothmate takes that over:

- **Learn instead of tables:** move a control, click an executor, done.
- **Real feedback:** pads light in the executor's appearance colour (bright = running, dim = assigned), motor faders and LED rings follow grandMA3, also after a page change.
- **grandMA3 keys on the controller:** press Store or Edit in grandMA3 and the mapped buttons blink to pick the executor.
- **Any controller:** profiles for APC mini mk2 and Mackie Control devices, simple feedback for everything else, presets to move mappings between controllers.

The other half of a club show is the music. The CDJs already know the tempo, the beat and, from the rekordbox analysis, where the chorus starts. Boothmate listens to the Pro DJ Link network, read-only, and hands it to grandMA3: speed masters follow the tempo master, executors fire on beats, bars or phrases, and the playhead can drive a timecode show.

![Typical club setup: CDJs and DJM on a DJ Link switch, a laptop with grandMA3 onPC and Boothmate at front of house, a MIDI controller on USB, DMX to the lights](docs/images/club-setup.svg)

Boothmate talks to grandMA3 over OSC and a small Lua plugin, both on the same computer. Nothing is installed, and a module that is switched off (MIDI, DJ Link) uses no resources at all.

## Getting started

1. Download `Boothmate-mac.zip` or `Boothmate-win.zip` from the [releases](https://github.com/yastefan/boothmate/releases) and unpack the `Boothmate` folder, for example next to your show files on a USB stick.
2. Start `Boothmate.app` (macOS) or `boothmate-win.exe` (Windows). It opens its own window and puts an icon in the menu bar or tray. macOS blocks the first start of an unsigned app: right-click > Open, or see the [guide](docs/guide.md#notes).
3. In the **grandMA3** tab, press **Copy plugin**, import it in grandMA3's Plugin pool and start it with `Plugin "boothmate"`.
4. Press **Set up in grandMA3**. The plugin adds the two OSC lines Boothmate needs and makes the show start the plugin on load. Save the show.
5. Plug in a controller, press **Learn** in **MIDI & Mapping**, move a control and click an executor. For CDJs, connect the computer to the DJ Link switch and switch **DJ Link** on in the **CDJs** tab.

No hardware at hand? The **Virtual controller** (MIDI & Mapping) and the **Simulator** (CDJs) let you try everything at home.

The [guide](docs/guide.md) has the details: manual OSC setup, button modes and LED values, tempo link and beat actions, Art-Net timecode, recording and replaying DJ Link traffic, start at login, and running Boothmate on a separate machine. Before a first night with real players, see the [club checklist](docs/club-checklist.md).

## Screenshots

| Status | MIDI & Mapping | CDJs |
| --- | --- | --- |
| [![Status tab](docs/images/status.png)](docs/images/status.png) | [![MIDI & Mapping tab](docs/images/mapping.png)](docs/images/mapping.png) | [![CDJs tab](docs/images/cdjs.png)](docs/images/cdjs.png) |
| Every connection at a glance, and what to do when one is not green. | Executors laid out as in grandMA3, controllers on the left. | Players, tracks and phrases, and the tempo link to grandMA3. |

The screenshots use the built-in CDJ simulator and a fake grandMA3 (`tools/fake-ma3.lua`).

## Building

```sh
cargo build --release
cargo run -- --verbose            # uses ma-profiles/ in the current folder
lua5.4 tools/fake-ma3.lua         # fake grandMA3 (needs LuaSocket + dkjson), no console needed
```

On macOS, `scripts/try.sh <pr>` runs the CI build of a pull request or branch without Rust. See [docs/architecture.md](docs/architecture.md) for how it fits together.

## Credits

Pro DJ Link support is written from the protocol analysis by [Deep Symmetry](https://djl-analysis.deepsymmetry.org/). Thanks to the authors of [alphatheta-connect](https://github.com/chrisle/alphatheta-connect), [rekordcrate](https://github.com/Holzhaus/rekordcrate) and [pam-osc](https://github.com/xxpasixx/pam-osc) for their work.

grandMA3 is a trademark of MA Lighting. Pioneer DJ, CDJ and rekordbox are trademarks of AlphaTheta. Boothmate is not affiliated with either company.

## License

[GPL-3.0-or-later](LICENSE)
