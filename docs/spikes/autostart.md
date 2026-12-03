# Spike: start the plugin with the show (onPC 2.5.1.1, 3 Dec 2026)

grandMA3 has no startup macro and no show-load hook for plugins. Code at the top level of a
plugin runs when it is loaded, but `Cmd()` does not work there ("you cannot start the engine
while it is being assembled", MA forum). onPC knows the start parameter `RUNPLUGIN=` (since 1.1),
which does not help on a console or when a show is loaded. The common workaround (MA forum
threads 7767, 8178, 69603) is a DMX remote that triggers at value 0 on an address without DMX and
fires a macro.

## Found in onPC 2.5.1.1 (show MCP-Test)

- `ShowData().Remotes` (14.17) has `DCRemotes`, `MIDIRemotes`, `DmxRemotes` (14.17.3, class
  DmxRemotes; properties Enabled, FeedbackInput; off in a new show).
- Created with commands, each answered OK:
  `CD Remote "DmxRemotes"`, `Store "Boothmate autostart"`,
  `Set "Boothmate autostart" Property "Address" "99.512" "TriggerOn" 0 "TriggerOff" 0 "Key" "Go+"`,
  `Assign Macro 1 At "Boothmate autostart"`, `CD Root`.
- Read back (class DmxRemote, 14.17.3.1): Target = the macro, Key Go+, Address 99.512,
  TriggerOn/TriggerOff 000000, InFrom 0, InTo FFFFFF, Resolution 8bit, Enabled Yes,
  **TriggerOnSessionChange** (enum, "Yes"; empty by default).
- Switching `DmxRemotes.Enabled` from No to Yes fires the remote: the plugin listened ~3 s later.
- With TriggerOnSessionChange empty, `LoadShow` of the saved show did **not** start the plugin
  (port 9002 polled for 2 min).

- **TriggerOnSessionChange = Yes** (an enum with the one value "Yes"; empty = off): `LoadShow` of
  the saved show started the plugin about 1 s later, twice in a row. Set with
  `CD Remote "DmxRemotes"`, `Set "Boothmate autostart" Property "TriggerOnSessionChange" "Yes"`,
  `CD Root`. Set() from Lua worked over the gma3-mcp bridge too, but in one run of Boothmate's
  setup it stayed empty, so the plugin uses the command line and reads it back.
- From the plugin itself nothing works at load time: top-level code runs on import and on
  `LoadShow` (it can write files), but `Cmd()` returns "Failed", `CmdIndirect()` is accepted and
  never executed, and `Timer()` is accepted and never fires (3 s and 10 s).

## Open

- onPC start (not only `LoadShow`) with TriggerOnSessionChange; a real console.
- Multi-user sessions: the forum reports "Not Allowed" on some stations and no trigger when a
  non-master station loads the show (69603).
