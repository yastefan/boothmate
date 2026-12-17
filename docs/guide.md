# Boothmate guide

The details behind the [README](../README.md): setup, MIDI controllers, CDJs and everything else.

## Setup

1. Download `Boothmate-mac.zip` or `Boothmate-win.zip` from the [build runs](https://github.com/yastefan/boothmate/actions/workflows/build.yml) or releases and unpack the `Boothmate` folder, for example next to your show files on a USB stick.
2. Start `Boothmate.app` (macOS) or `boothmate-win.exe` (Windows). Boothmate opens in its own window and puts an icon in the menu bar (macOS) or tray (Windows). Closing the window keeps Boothmate running; the icon's menu shows the window again, opens it in a browser, quits, and switches **Start at Login** (Windows: **Start with Windows**) on or off. Starting Boothmate a second time brings the running one to the front. The Status tab shows the address for a browser or tablet (default <http://127.0.0.1:8088/>, see `web.listen`). Without a window: `--no-window` or `web.window = false` in `boothmate.toml`.
3. Import the plugin into your show and start it with `Plugin "boothmate"`. The Plugin card in the grandMA3 tab shows which plugin version grandMA3 runs and which one this Boothmate comes with. The first time, open **Install by hand** there: **Copy** puts the plugin into the grandMA3 library of this computer (onPC) or of the stick Boothmate runs from, so the Plugin pool's Import finds it (or import `lua/boothmate.xml` from the Boothmate folder). After that, when a newer Boothmate brings a newer plugin, the card offers **Update plugin**: the running plugin (0.4.0 or later) replaces itself, which runs `ReloadAllPlugins`; save the show afterwards.
4. Press **Set up in grandMA3** in the grandMA3 tab (plugin 0.3.0 or later). The plugin adds or fixes the two OSC lines and, if timecode is on, the Art-Net timecode input; it never removes anything. From plugin 0.5.0 on it also makes the show start the plugin when it is loaded: a macro *Boothmate autostart* (`Plugin "boothmate"`) and a DMX remote of the same name that fires it at DMX value 0 (address 99.512) on show load. Save the show afterwards. Switch this off with `plugin.autostart = false` in `boothmate.toml`. By hand: in Menu > In & Out > OSC add two OSC lines, both UDP with destination `127.0.0.1`, with **Enable Output** and **Enable Input** on: port `9001` with **Send = Yes** (feedback to Boothmate) and port `8000` with **Receive = Yes** (keys and faders from Boothmate).

The window opens on **Status**: a signal flow with the inputs on the left (DJ Link, MIDI, Ableton Link), Boothmate in the middle (tempo, timecode, page) and grandMA3 on the right (plugin, OSC out, OSC in). Every box and line turns orange or red when something is wrong and says what to do; a click opens the matching tab. Below it: the players and the recent events. **Live** shows the tempo master large, for a tablet or second screen. Its **Live bar (always on top)** button, also in the tray menu, opens a slim window that stays on top of grandMA3 onPC: tempo master, BPM, beats, next phrase and the waveform in one line (∿ switches the waveform off), and a second line with song, artist and the whole track (▭ switches it off). Drag it anywhere to move it, its right edge to make it wider (the height follows the lines; without the waveform it is just as wide as its content); the dot shows the health and opens Boothmate. It remembers its place. **Open Live Bar at Start** in the tray menu opens it whenever Boothmate starts: together with **Start at Login**, a club computer shows it after power-on without anyone touching it. The other tabs hold the details: CDJs, MIDI & Mapping, grandMA3 and Log; Live is the last tab.

MIDI and DJ Link can each be switched on and off in their tab (saved in `boothmate.toml`). DJ Link starts switched off: switch it on in the CDJs & Link tab once, it stays on. Off means off: no thread, no sockets, no timers. Mappings and tempo rules stay.

## MIDI controllers

Plug in the controller, then press **Learn** in the MIDI & Mapping tab, move a control, and click an executor (or press its key in grandMA3). Repeat for more controls, then stop learning. Buttons light up in the executor's appearance colour (bright = running, dim = assigned), motor faders and LED rings follow the fader. Mappings follow the current page unless you set a fixed page; they are saved in `midi.toml`. In the mapping list you can set the LED values (on / dim / off) per button, the button mode (**momentary**, **latch** for hardware toggle buttons, **trigger** for pads that only send "on"), and where feedback goes if your controller expects it on another channel or note. The controller tree on the left (controller, then its buttons, faders and encoders) lets you switch controllers off, set their LED colours and grandMA3 keys, and save a controller's mappings as a preset (`presets/`) to load onto the same or another controller. Loading a preset asks for the first executor, so a preset made for 101–105 also works on 106–110 or 201–205; **Move to…** in the mapping list does the same for selected mappings, like Move in grandMA3. Click an executor to mark its mappings in the list. Controllers plugged in while Boothmate runs are found within a few seconds and get all their LEDs; if one does not react, **Reconnect** above the controller tree reopens all controllers and sends everything again.

Controllers with a profile in `devices/` get full feedback: Akai APC mini mk2 and Mackie Control devices (Behringer X-Touch in MC mode, iCON, ...). Other controllers work too, with simple LED and fader feedback. No controller at hand? Switch on the **Virtual controller** in the MIDI & Mapping tab: two blocks of five strips, each with an encoder, a motor fader and an RGB button. On macOS, Boothmate also offers a virtual MIDI port "Boothmate" for software controllers.

## CDJs (Pro DJ Link)

Connect the computer to the DJ Link network (the switch, or a LAN port of the mixer). Boothmate finds players and mixers by itself and shows them in the CDJs & Link tab: BPM, pitch, beat in bar, bar and 4/8-bar position, play state, tempo master, on-air and the loaded track. For the loaded track it also fetches title, artist, key, beat grid, waveform, cues and rekordbox phrases from the player and shows them as a timeline (CDJs & Link tab and Live). It only reads: it never browses media, loads tracks or controls a player.

To get play state and beat numbers, Boothmate announces itself as a silent virtual player with device number 7 (`cdj.player` in `boothmate.toml`), so it never takes a player's number. Without this (`cdj.status = false`), it still reads BPM and beats. rekordbox on the same computer blocks the status port. No CDJs at hand? Press **Simulator** in the CDJs & Link tab.

**Tempo to grandMA3** (in the CDJs & Link tab): link speed masters to the CDJs. Speed master 3.1 then follows the tempo master's BPM exactly, also when the master moves to another player, optionally at half or double time and with a phaser sync at the start of each phrase. Beat actions press an executor on every beat, bar, 4 bars, phrase, track change or master change. Needs the plugin (version 0.2.0 or later: re-import `lua/boothmate.xml`). Saved in `tempo.toml`.

**Ableton Link** (CDJs & Link tab): switch on **Ableton Link** and Boothmate joins the Link session of Ableton Live, Resolume, Traktor, rekordbox and other Link apps on the same network. With **CDJs → Link** (on by default) the tempo master's tempo and bars go into the session, so these apps follow the CDJs, also through master changes and pitch moves. The CDJs win: if another app changes the tempo, it snaps back. **Start/Stop** also starts and stops the session with the tempo master (for apps with Start/Stop Sync on). The other way round, choose **Ableton Link** under *Follows* (speed masters) or *Beats of* (beat actions) in Tempo to grandMA3: speed masters then follow the Link tempo, for example in sets without Pioneer gear, with phaser sync per phrase as for the CDJs. **CDJs, else Link** combines both: while the tempo master plays, the CDJs win; when it stops or sends no beat for 2 seconds, Boothmate follows Link (for example the DJ after the CDJ set plays from Ableton or Traktor), and on the first CDJ beat it is back on the CDJs. The row shows which source is followed right now. Link needs no DJ Link and runs on every network interface; settings are in `boothmate.toml` under `[link]`.

**Timecode (experimental):** the **Timecode** button in the CDJs & Link tab sends the playhead of the CDJs as Art-Net timecode (ArtTimeCode) to grandMA3: stream 0 follows the tempo master, stream n player n, only while playing. In grandMA3, set a timecode slot to Art-Net input and point a timecode show at that slot. CDJ-3000s send their exact position; older players are placed on the track's beat grid, or estimated from the beat number when there is no track data (shown with `~`). Target and frame rate are in `boothmate.toml` under `[timecode]`.

**Record** in the CDJs & Link tab saves the DJ Link traffic to `logs/djlink-*.pcap`. `boothmate --replay <file>` plays such a recording back as if the players were there, and `boothmate --check <file>` shows what Boothmate understood. Before a first test with real players, see [docs/club-checklist.md](club-checklist.md).

## Autopilot

The **Autopilot** tab keeps the lighting moving with the music while nobody is at the desk. The rekordbox phrases of the tempo master (or a fixed player) give an energy level: 1 Calm (intro, outro), 2 Groove (verse, down), 3 Build (up, bridge), 4 Peak (chorus). The map per rekordbox mood can be changed under the track overview. Without phrases (**Fixed bars**, or a track without analysis) the autopilot works in blocks of 32 bars at one level.

In grandMA3, every look is a sequence named `AP …` (the prefix can be changed): cue 1 Calm, 2 Groove, 3 Build, 4 Peak, and optionally cue 3.5 as a pre-roll that builds up over the last bars before a peak (and from a fill-in). A missing cue uses the next lower one. **New look…** creates such a sequence with empty, named cues (the programmer must be empty) on the first free sequence number from 101. Each cue gets an appearance in the Boothmate level colour (`AP Calm` … `AP Peak`, created once and reused), and the executor shows the colour of the running cue. A level change is a `Goto` in the running look; every n phrases, and on a track change, the next look takes over. An optional palette sequence (`AP Palette`, one cue per colour palette) changes the colours with each track, so the looks themselves carry no colour. To keep one palette, click it in the Autopilot tab or call its cue in grandMA3: it stays over track changes until you click **Per track again** or switch the palette sequence off in grandMA3. Looks work the same way: **Use this look** (or starting a look in grandMA3) switches to it at the current level and keeps it, while the levels still follow the music; **Rotate again**, or switching the look off in grandMA3, lets the autopilot pick again. The fade times are sent with each command.

Manual input wins: a mapped MIDI control, or a sequence changed in grandMA3 that is not an autopilot sequence, pauses the autopilot until the next phrase (or after 8 bars, or until resumed by hand). The big switch, or a learned MIDI key (lit while running, dim while paused), switches it on and off and resumes a pause. A jump or loop on the player re-locks to the new position with the look-rotation fade. Needs plugin 0.7.1. Saved in `autopilot.toml`.

## Notes

grandMA3 itself binds the OSC line's port. Boothmate shares it on `127.0.0.1` (address reuse); if it cannot, the web page shows the error and Boothmate keeps retrying. In that case switch Enable Output off, wait until Boothmate listens, and switch it on again.

The window uses the system web view: WebKit on macOS, Microsoft Edge WebView2 on Windows (part of Windows 10 and 11). On macOS the menu has **View > Open in Browser** and **Reload** (Cmd+R).

Start at login runs this copy of Boothmate, with its data folder, in the background (`--background`: icon only, no window). It is a LaunchAgent in `~/Library/LaunchAgents` on macOS and an entry under `HKCU\Software\Microsoft\Windows\CurrentVersion\Run` on Windows. Boothmate on a USB stick only starts when the stick is plugged in at login; after moving the folder, switch it off and on again.

On macOS, Boothmate is not signed with an Apple developer ID, so macOS blocks the first start. Allow it once: right-click `Boothmate.app` > Open (on macOS 15 and later: try to open it, then System Settings > Privacy & Security > Open Anyway). Or, before the first start, remove the download flag from the whole folder: `xattr -dr com.apple.quarantine Boothmate`. The data folder is the folder that holds `Boothmate.app`; for command line options run `Boothmate.app/Contents/MacOS/boothmate-mac`.

Boothmate on another machine than grandMA3 (for example a Raspberry Pi): in the **grandMA3** tab, **Network** card, pick **Another computer**, enter the console's IP and save. Boothmate then listens for OSC on the network, sends to the console, and uses the access token for the plugin. Start the plugin once with the command the card shows (`Plugin "boothmate" "bind=0.0.0.0 token=..."`), then press **Set up in grandMA3**: it points the OSC lines at Boothmate's address and puts that command into the autostart macro.

**From the network** in the same card opens the web UI to tablets and laptops. Other devices ask for the access token once (or open `http://<address>:8088/?token=<token>`); this computer never does. The settings are saved in `boothmate.toml` (`web.listen`, `web.token`, `plugin.host`, `plugin.token`, `osc.listen`, `osc.send`) and apply after a restart; on Linux without a window the card restarts Boothmate itself.

Updates: the Status tab says when a newer Boothmate is on GitHub, with a download link for this platform (the footer, in the Boothmate window the status bar, shows it on every tab). The web UI asks the GitHub Releases API directly, at most every 6 hours; nothing is downloaded or replaced by itself. To update, unpack the new release and copy it into your Boothmate folder, replacing the old files: `boothmate.toml`, `midi.toml`, `tempo.toml` and `presets/` are not in the release and stay. In the macOS Finder, hold Option while dropping to **Merge** folders if you added your own files to `ma-profiles/` or `devices/`. Then update the grandMA3 plugin in the **grandMA3** tab. **Don't check** (or `updates.check = false` in `boothmate.toml`) switches the check off.

```
Boothmate/
  Boothmate.app, boothmate-win.exe, boothmate (Linux)
  boothmate.toml        settings, created on first start
  midi.toml             MIDI mappings
  presets/              MIDI mapping presets
  tempo.toml            tempo link (speed masters, beat actions)
  ma-profiles/          grandMA3 version profiles (OSC addresses)
  devices/              MIDI controller profiles
  lua/                  grandMA3 plugin
  logs/                 log of the last two runs, DJ Link recordings
```

## Linux and Raspberry Pi

Boothmate runs on Linux without a window: open the web UI from a laptop or tablet. Releases have `Boothmate-linux-arm64.tar.gz` for a Raspberry Pi 3, 4 or 5 with the 64-bit Raspberry Pi OS (12 or later), and `Boothmate-linux-x86_64.tar.gz` for a PC. Both need glibc 2.35 or later (Debian 12, Ubuntu 22.04).

```sh
curl -LO https://github.com/yastefan/boothmate/releases/latest/download/Boothmate-linux-arm64.tar.gz
tar xzf Boothmate-linux-arm64.tar.gz && cd Boothmate
./boothmate --no-window          # try it; Ctrl+C stops it
./install-service.sh             # start at boot (systemd); ./install-service.sh remove undoes it
```

On Linux the web UI is reachable from the network from the first start: open `http://<pi address>:8088/` on a laptop or tablet and enter the access token. Boothmate prints both when it starts (`journalctl -u boothmate` for the service), and the token is in `boothmate.toml` (`web.token`). grandMA3 runs on another computer then: set it up in the **Network** card (see Notes above). MIDI controllers work over USB (ALSA); the service adds the user to the `audio` group. For DJ Link, connect the Pi's Ethernet port to the DJ Link switch.

## Trying a branch (macOS)

`scripts/try.sh` downloads the CI build of `main`, a branch or a pull request and starts it, no Rust needed (only the gh CLI): `scripts/try.sh 2` runs pull request #2. Put your `boothmate.toml` in `~/Boothmate-try` to keep your settings.
