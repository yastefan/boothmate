# Boothmate

A portable companion for grandMA3. Boothmate connects MIDI controllers to grandMA3 with feedback, so buttons light up and motor faders move with the console, and reads tempo, beats, phrases and waveforms from Pioneer CDJs. It runs without installation, from the same USB stick as your show files, on macOS and Windows. It also runs headless on Linux, for example on a Raspberry Pi next to the console: you then use it from a laptop or tablet in the browser.

![Boothmate's Live view: tempo master, beat, phrase countdown and waveform timeline, with a second player on the side](docs/images/live.png)

## Why

At a concert the console is usually already there, and you want to add a MIDI controller: a few more faders, or a second place to work. In a club the front of house is often packed: people, glasses, bottles. A command wing next to a spilled drink is expensive, a MIDI controller is quickly replaced. And where no console fits, a laptop with grandMA3 onPC and a small controller usually still does.

Connecting a MIDI controller to grandMA3 is a chore, though. The built-in MIDI remotes only receive: pads don't show what is running, motor faders stay put on a page change, and every control is a line in a remote table. Boothmate takes that over:

- **Learn instead of tables:** press Learn, move a control, click an executor, done.
- **Real feedback:** LED buttons light in the executor's appearance colour, bright when it runs, dim when it is only assigned, so the controller shows what is on. Motor faders move to the value in grandMA3, also after a page change, and LED rings on encoders show the current value.
- **grandMA3 keys on the controller:** press Store or Edit in grandMA3 and the mapped buttons blink to pick the executor.
- **Any controller:** profiles for the Akai APC mini mk2 and Mackie Control devices such as the Behringer X-Touch, simple LED and fader feedback for everything else, presets to move mappings between controllers.

A detail for nerds: the two directions don't speak the same language. Boothmate sends a key press to the executor, `/Page1/Key201`. grandMA3 reports back over OSC not the executor but the object behind it, for example sequence 2 at `/14.14.1.7.2`. Which sequence sits on which executor comes from the Boothmate plugin. From that, Boothmate builds the mapping and keeps it current on every page change, which is how it knows which button to light and which motor fader to move.

In a club with CDJs there is more. The tempo is usually tapped by hand, and over a long night the tapping sometimes falls short. And from front of house you can't see what comes next in the track. The CDJs already know the tempo, the beat and, from the rekordbox analysis, where the chorus starts. Boothmate listens to the Pro DJ Link network, read-only, and hands it to grandMA3: speed masters follow the tempo master, executors fire on beats, bars or phrases, and the playhead can drive a timecode show. With Ableton Link on, Resolume, Ableton Live and other Link apps follow the CDJs too, and without CDJs the speed masters can follow Link instead. The waveform of the playing tracks, with beat grid and phrases, shows when the break or the drop comes, so the full strobe doesn't go out on a fake drop.

All of that also fits in one line: the **Live bar** is a slim window that stays on top of grandMA3 onPC, with the tempo master, BPM, beats, the next phrase and the waveform, and below it song, artist and the whole track. Drag it wherever it doesn't cover anything; with **Open Live Bar at Start** it is there after power-on.

![The Live bar on top of grandMA3: player 1 at 128 BPM, chorus in 63 beats, waveform, and the whole track of "Night Vision (Meow Mix)" by Freud & Kitty](docs/images/live-bar.png)

![Setup: two CDJs and a DJM on a switch, one Ethernet cable to a laptop at front of house running Boothmate and grandMA3 onPC with the Boothmate plugin, a MIDI controller on USB](docs/images/club-setup.svg)

Boothmate talks to grandMA3 on the same computer, over two channels:

- **OSC** for everything fast: keys and faders go to grandMA3, key presses and fader values come back as feedback.
- **The Boothmate plugin** in grandMA3 for what OSC doesn't provide: which executor holds what, appearance colours, names and page changes, and in the other direction the tempo for the speed masters.

Nothing is installed, and a module that is switched off (MIDI, DJ Link) uses no resources at all.

A longer write-up in German is on [freudundlight.de](https://www.freudundlight.de/Boothmate/).

## Getting started

1. Download the latest release for [macOS](https://github.com/yastefan/boothmate/releases/latest/download/Boothmate-mac.zip) or [Windows](https://github.com/yastefan/boothmate/releases/latest/download/Boothmate-win.zip) ([Linux and Raspberry Pi](docs/guide.md#linux-and-raspberry-pi): `Boothmate-linux-arm64.tar.gz` for a Pi; older versions and changes: [releases](https://github.com/yastefan/boothmate/releases)) and unpack the `Boothmate` folder, for example next to your show files on a USB stick.
2. Start `Boothmate.app` (macOS) or `boothmate-win.exe` (Windows). It opens its own window and puts an icon in the menu bar or tray. macOS blocks the first start of an unsigned app: right-click > Open, or see the [guide](docs/guide.md#notes).
3. In the **grandMA3** tab, open **Install by hand** in the Plugin card, copy the plugin, import it in grandMA3's Plugin pool and start it with `Plugin "boothmate"`. Later updates are one click (**Update plugin**).
4. Press **Set up in grandMA3**. The plugin adds the two OSC lines Boothmate needs and makes the show start the plugin on load. Save the show.
5. Plug in a controller, press **Learn** in **MIDI & Mapping**, move a control and click an executor. For CDJs, connect the computer to the DJ Link switch and switch **DJ Link** on in the **CDJs** tab.

No hardware at hand? The **Virtual controller** (MIDI & Mapping) and the **Simulator** (CDJs) let you try everything at home.

The [guide](docs/guide.md) has the details: manual OSC setup, button modes and LED values, tempo link and beat actions, the phrase autopilot, Art-Net timecode, recording and replaying DJ Link traffic, start at login, and running Boothmate on a separate machine. Before a first night with real players, see the [club checklist](docs/club-checklist.md).

## Screenshots

| Status | MIDI & Mapping | CDJs |
| --- | --- | --- |
| [![Status tab](docs/images/status.png)](docs/images/status.png) | [![MIDI & Mapping tab](docs/images/mapping.png)](docs/images/mapping.png) | [![CDJs tab](docs/images/cdjs.png)](docs/images/cdjs.png) |
| Every connection at a glance, and what to do when one is not green. | Executors laid out as in grandMA3, controllers on the left. | Players, tracks and phrases, Ableton Link, and the tempo link to grandMA3. |

The screenshots use the built-in CDJ simulator, playing "Night Vision (Meow Mix)" by Freud & Kitty and "Meow Meow Meow (Original Mix)" by Simulated Cat, and a fake grandMA3 (`tools/fake-ma3.lua`).

## Building

```sh
cargo build --release
cargo run -- --verbose            # uses ma-profiles/ in the current folder
lua5.4 tools/fake-ma3.lua         # fake grandMA3 (needs LuaSocket + dkjson), no console needed
```

On macOS, `scripts/try.sh <pr>` runs the CI build of a pull request or branch without Rust. See [docs/architecture.md](docs/architecture.md) for how it fits together.

## Credits

Pro DJ Link support is written from the protocol analysis by [Deep Symmetry](https://djl-analysis.deepsymmetry.org/). Ableton Link support is based on [ablink](https://github.com/akx/ablink) and tested against the official [Ableton Link](https://github.com/Ableton/link) library. Thanks to the authors of [alphatheta-connect](https://github.com/chrisle/alphatheta-connect), [rekordcrate](https://github.com/Holzhaus/rekordcrate) and [pam-osc](https://github.com/xxpasixx/pam-osc) for their work.

grandMA3 is a trademark of MA Lighting. Pioneer DJ, CDJ and rekordbox are trademarks of AlphaTheta. Ableton and Link are trademarks of Ableton AG. Boothmate is not affiliated with any of these companies.

## License

[GPL-3.0-or-later](LICENSE)
