-- Boothmate plugin for grandMA3.
--
-- Reports what OSC output does not carry: the executors of the current page with their assigned
-- objects, names, appearance colours and start state, and the grandMA3 version. Boothmate
-- connects to this plugin over TCP. The plugin changes only these things, and only when Boothmate
-- asks: the tempo of speed masters (Master 3.x) for the tempo link; the OSC lines, the Art-Net
-- timecode input and the autostart macro and DMX remote when the user presses "Set up in
-- grandMA3"; the plugin itself when the user presses "Update plugin in grandMA3"; and, for the
-- autopilot, Goto and Off on sequences whose name starts with the autopilot prefix (or is the
-- palette name) and new, empty sequences of that kind when the user asks for one. No other
-- commands are accepted.
--
-- Start:  Plugin "boothmate"                       listen on 127.0.0.1:9002
--         Plugin "boothmate" "bind=0.0.0.0 token=x" listen on the network, Boothmate must send token x
--         Plugin "boothmate" "port=9010"           other port
--         Plugin "boothmate" "stop" | "status"
--
-- Protocol: one JSON object per line.
--   Boothmate -> plugin  {"op":"hello","token":"..."}  {"op":"resync"}
--                        {"op":"speed","master":1,"bpm":128.0}  speed master 3.1 to an exact BPM
--                        {"op":"phase","master":1}              re-sync its phasers (FastSync)
--                        {"op":"modifier","enabled":true,"keywords":["Store","Edit"]}
--                                                               watch the command line for them
--                        {"op":"modifier_exec","page":1,"exec":201}
--                                                               Esc, then "<command line> Page 1.201"
--                        {"op":"setup"}                         report OSC lines and Art-Net timecode input
--                        {"op":"setup_apply","osc":[{port,dest,send,receive,name,prefix}],
--                         "artnet_tc":{stream,slot},"autostart":true}
--                                                               add or fix them, then report
--                        {"op":"update","version":"0.4.0","xml":"...","lua":"..."}
--                                                               replace this plugin (see selfUpdate)
--                        {"op":"ap_scan","prefix":"AP ","palette":"AP Palette"}
--                                                               report look and palette sequences
--                        {"op":"ap_go","seq":211,"cue":3.5,"fade":2}   Goto that cue with that fade
--                        {"op":"ap_off","seq":211,"fade":2}             Off with that fade
--                        {"op":"ap_create","name":"AP Sweep","palette":false}
--                                                               new sequence with empty cues 1-4 (+3.5)
--   plugin -> Boothmate  {"ev":"hello","plugin":"0.1.0","ma":"2.5.1.1"}
--                        {"ev":"page","page":1,"executors":[{no,class,obj,name,addr,color,active,fader,cue}]}
--                        {"ev":"setup","osc":{input,output,lines:[...]},"artnet":{input,timecode:[...]},
--                         "autostart":{ok,command,macro,macro_command,remote,...},"changes":["..."]}
--                        {"ev":"update","state":"restarting"|"failed","version":"...","msg":"..."}
--                        {"ev":"modifier","on":true,"keyword":"Store","text":"Store "}
--                                                               keyword absent = nothing armed
--                        {"ev":"ap_scan","looks":[{seq,name,cues}],"palette":{seq,name,cues,names}}
--                        {"ev":"ap_created","seq":212} or {"ev":"ap_created","msg":"why not"}
--                        {"ev":"error","msg":"..."}
--
-- Change detection: HookObjectChange on every assigned object, its appearance and the pools
-- (labels, appearances, assignments); the current page is compared every frame (one local call).

local pluginName  = select(1, ...)
local componentName = select(2, ...)
local signalTable = select(3, ...)
local myHandle    = select(4, ...)

local socket = require("socket")
local json   = require("json")

local VERSION = "0.7.1"
local DEFAULT_PORT = 9002
local SNAPSHOT_MIN_INTERVAL = 0.1 -- seconds between page snapshots
local EXEC_ROWS = { 1, 2, 3, 4 }   -- executor numbers <row>01 .. <row>99
local EXEC_COLS = 99
local MAX_LINE = 1024 * 1024        -- an update message carries the whole plugin
-- Seconds after the start at which the page is read and sent again in full. Started with the
-- show (autostart), the plugin can run before grandMA3 has finished loading it.
local SETTLE_SNAPSHOTS = { 2, 5 }

_G.__boothmate = _G.__boothmate or { running = false }
local S = _G.__boothmate

local function log(fmt, ...)
  local msg = "[boothmate] " .. string.format(fmt, ...)
  pcall(Printf, msg)
end

local function field(h, k)
  if h == nil then return nil end
  local ok, v = pcall(function() return h[k] end)
  if ok then return v end
  return nil
end

local function call(h, m, ...)
  if h == nil then return nil end
  local args = { ... }
  local ok, v = pcall(function() return h[m](h, table.unpack(args)) end)
  if ok then return v end
  return nil
end

-- A property in its display role ("FF0000FF" for BackRGBA on 2.5.1).
local function display(h, prop)
  local ok, v = pcall(function() return h:Get(prop, Enums.Roles.Display) end)
  if ok and v ~= nil then return tostring(v) end
  ok, v = pcall(function() return h:Get(prop) end)
  if ok and v ~= nil then return tostring(v) end
  return nil
end

-- "RRGGBBAA" hex or "r,g,b[,a]" (0..1 or 0..255) -> "#rrggbb".
local function color(text)
  if text == nil then return nil end
  local s = tostring(text):gsub("^%s+", ""):gsub("%s+$", ""):gsub("^#", "")
  if s:match("^%x%x%x%x%x%x") and (#s == 6 or #s == 8) then return "#" .. s:sub(1, 6):lower() end
  local n = {}
  for v in s:gmatch("[^,]+") do n[#n + 1] = tonumber(v) end
  if #n < 3 then return nil end
  local scale = (n[1] > 1 or n[2] > 1 or n[3] > 1) and 1 or 255
  local function c(x) return math.max(0, math.min(255, math.floor(x * scale + 0.5))) end
  return string.format("#%02x%02x%02x", c(n[1]), c(n[2]), c(n[3]))
end

-- The colour of an appearance. A colour picked in grandMA3 2.5 is stored in Color (and
-- ImageRGBA); BackRGBA is "None" or fully transparent then. Use the background only when it is set.
local function appearanceColor(app)
  local back = display(app, "BackRGBA")
  if back ~= nil and not tostring(back):match("^#?%x%x%x%x%x%x00$") then
    local c = color(back)
    if c then return c end
  end
  return color(display(app, "Color")) or color(display(app, "ImageRGBA"))
end

local function kids(h)
  local out = {}
  if h == nil then return out end
  local list = call(h, "Children")
  if type(list) == "table" then
    for _, c in ipairs(list) do out[#out + 1] = c end
    return out
  end
  local n = tonumber(call(h, "Count")) or 0
  for i = 1, n do
    local ok, c = pcall(function() return h[i] end)
    if ok and c ~= nil then out[#out + 1] = c end
  end
  return out
end

local function pageNumber(page)
  return tonumber(field(page, "no")) or tonumber(call(page, "Index"))
end

local function currentCue(obj)
  local cue = call(obj, "CurrentChild")
  if cue == nil then return nil end
  local no, name = field(cue, "no"), field(cue, "name")
  if no == nil and name == nil then return nil end
  -- Cue numbers are stored times 1000 on some versions.
  local n = tonumber(no)
  if n and n >= 1000 and n % 1000 == 0 then n = n / 1000 end
  local num = n and (n % 1 == 0 and string.format("%d", n) or tostring(n)) or ""
  return (num .. " " .. (name or "")):gsub("%s+$", "")
end

---------------------------------------------------------------------------------------------
-- Hooks
---------------------------------------------------------------------------------------------

local function unhookAll()
  for _, id in ipairs(S.hooks or {}) do pcall(Unhook, id) end
  S.hooks = {}
  S.hooked = {}
end

local function hook(obj)
  if obj == nil then return end
  local key = tostring(call(obj, "Addr") or obj)
  if S.hooked[key] then return end
  S.hooked[key] = true
  -- One hook per callback function, so every hook gets its own closure.
  local ok, id = pcall(HookObjectChange, function() S.dirty = true end, obj, S.pluginObject)
  if ok and id ~= nil and id ~= -1 then S.hooks[#S.hooks + 1] = id end
end

---------------------------------------------------------------------------------------------
-- Snapshot
---------------------------------------------------------------------------------------------

-- IsRunningPlayback replaces HasActivePlayback (deprecated, and every call writes a warning to
-- the System Monitor). Older versions only know HasActivePlayback: the first object that answers
-- decides which one this grandMA3 gets, so the deprecated call is never tried where the new one works.
local function isRunning(obj)
  if S.playbackMethod ~= "HasActivePlayback" then
    local ok, v = pcall(function() return obj:IsRunningPlayback() end)
    if ok and type(v) == "boolean" then
      S.playbackMethod = "IsRunningPlayback"
      return v
    end
    if S.playbackMethod == "IsRunningPlayback" then return nil end
  end
  local ok, v = pcall(function() return obj:HasActivePlayback() end)
  if ok and type(v) == "boolean" then
    S.playbackMethod = "HasActivePlayback"
    return v
  end
  return nil
end

local function readExecutor(n, exec)
  if exec == nil then
    local ok, h = pcall(GetExecutor, n)
    if not ok or h == nil then return nil end
    exec = h
  end
  local obj = field(exec, "Object")
  if obj == nil then return nil end
  local e = {
    no = n,
    class = call(obj, "GetClass"),
    obj = tonumber(field(obj, "no")),
    name = field(obj, "name") or "",
    addr = call(obj, "Addr"),
  }
  local app = field(obj, "Appearance")
  if app ~= nil then
    e.color = appearanceColor(app)
    hook(app)
  end
  e.active = isRunning(obj)
  local okF, f = pcall(function() return obj:GetFader({ token = "FaderMaster" }) end)
  if okF and type(f) == "number" then e.fader = f end
  if e.class == "Sequence" then e.cue = currentCue(obj) end
  hook(obj)
  return e
end

local function snapshot()
  unhookAll()
  local page = CurrentExecPage()
  local execs = {}
  -- Read the executors from the page's children. GetExecutor(n) for all 396 numbers writes
  -- "Cmdline::GetExec invalid page" to the System Monitor per call when the current page does
  -- not exist in the show (an empty page number), and costs 396 calls per snapshot.
  local wanted = {}
  for _, row in ipairs(EXEC_ROWS) do wanted[row] = true end
  local numbered = false
  for _, exec in ipairs(kids(page)) do
    local n = math.tointeger(tonumber(field(exec, "no")))
    if n then
      numbered = true
      local row, col = n // 100, n % 100
      if wanted[row] and col >= 1 and col <= EXEC_COLS then
        local e = readExecutor(n, exec)
        if e then execs[#execs + 1] = e end
      end
    end
  end
  if page ~= nil and not numbered and #kids(page) > 0 then
    -- Children without executor numbers: fall back to GetExecutor on the (existing) page.
    for _, row in ipairs(EXEC_ROWS) do
      for col = 1, EXEC_COLS do
        local e = readExecutor(row * 100 + col)
        if e then execs[#execs + 1] = e end
      end
    end
  end
  table.sort(execs, function(a, b) return a.no < b.no end)
  hook(page)
  local pools = DataPool()
  hook(field(pools, "Sequences"))
  hook(field(ShowData(), "Appearances"))
  local msg = { ev = "page", page = pageNumber(page) }
  if #execs > 0 then msg.executors = execs end
  S.lastPage = call(page, "Addr")
  S.dirty = false
  S.lastSnapshot = socket.gettime()
  return msg
end

---------------------------------------------------------------------------------------------
-- Network
---------------------------------------------------------------------------------------------

local function send(cl, msg)
  cl.out = cl.out .. json.encode(msg) .. "\n"
end

local function flush(cl)
  if cl.out == "" then return true end
  local last, err, partial = cl.sock:send(cl.out)
  local sent = last or partial or 0
  cl.out = cl.out:sub(sent + 1)
  return err == nil or err == "timeout"
end

-- Speed masters (see docs/spikes/m4-speedmaster.md). "At BPM" sets the effective tempo exactly
-- (also with SpeedScale), does not add to the oops list and costs microseconds. FastSync counts
-- as a Learn tap, so it is rate limited and followed by the exact tempo again.
local SPEED_MAX_MASTER = 99
local PHASE_MIN_INTERVAL = 4 -- seconds between FastSyncs on one master
S.speed = S.speed or {}

local function setSpeed(n, bpm)
  n, bpm = math.tointeger(n), tonumber(bpm)
  if not n or n < 1 or n > SPEED_MAX_MASTER or not bpm or bpm ~= bpm or bpm <= 0 or bpm > 450 then
    return false
  end
  local st = S.speed[n] or {}
  S.speed[n] = st
  st.bpm = bpm
  Cmd(string.format("Master 3.%d At BPM %.2f", n, bpm))
  return true
end

local function phase(n)
  n = math.tointeger(n)
  if not n or n < 1 or n > SPEED_MAX_MASTER then return false end
  local st = S.speed[n] or {}
  S.speed[n] = st
  local now = os.clock()
  if st.phased and now - st.phased < PHASE_MIN_INTERVAL then return true end
  st.phased = now
  Cmd(string.format("FastSync Master 3.%d", n))
  if st.bpm then
    -- The sync counts as a tap: restore the exact tempo.
    Cmd(string.format("Master 3.%d At BPM %.2f", n, st.bpm))
  end
  return true
end

---------------------------------------------------------------------------------------------
-- Setup: OSC lines (ShowData().OSCBase) and the Art-Net timecode input
-- (Root().DeviceConfigurations.DMXProtocols.ArtNet). See docs/spikes/m5-ma3-setup.md.
---------------------------------------------------------------------------------------------

local function yes(v)
  v = tostring(v or ""):lower()
  return v == "yes" or v == "on" or v == "true" or v == "1"
end

local function set(h, prop, value)
  return pcall(function() h:Set(prop, tostring(value)) end)
end


local function oscBase()
  local ok, b = pcall(function() return ShowData().OSCBase end)
  if ok then return b end
end

local function artNet()
  local ok, a = pcall(function() return Root().DeviceConfigurations.DMXProtocols.ArtNet end)
  if ok then return a end
end

local function tcRows(a)
  local ok, c = pcall(function() return a.ArtNetTimecodeCollect end)
  if ok then return c end
end

local function readSetup()
  local r = { ev = "setup" }
  local b = oscBase()
  if b ~= nil then
    local lines = {}
    for i, d in ipairs(kids(b)) do
      lines[#lines + 1] = {
        i = i, name = display(d, "Name"), port = tonumber(display(d, "Port")),
        dest = display(d, "DestinationIP"), mode = display(d, "Mode"), prefix = display(d, "Prefix") or "",
        send = yes(display(d, "Send")), receive = yes(display(d, "Receive")),
      }
    end
    r.osc = { input = yes(display(b, "EnableInput")), output = yes(display(b, "EnableOutput")) }
    if #lines > 0 then r.osc.lines = lines end
  end
  local a = artNet()
  if a ~= nil then
    local rows = {}
    for i, t in ipairs(kids(tcRows(a))) do
      rows[#rows + 1] = {
        i = i, enabled = yes(display(t, "Enabled")), mode = display(t, "Mode"),
        stream = tonumber(display(t, "StreamID")), slot = tonumber(display(t, "TimecodeSlot")),
      }
    end
    r.artnet = { input = yes(display(a, "In")) }
    if #rows > 0 then r.artnet.timecode = rows end
  end
  return r
end

-- Adds or fixes what Boothmate needs and never removes or switches off anything.
local function applySetup(want)
  local changes = {}
  local function note(fmt, ...) changes[#changes + 1] = string.format(fmt, ...) end
  local b = oscBase()
  if b ~= nil and type(want.osc) == "table" then
    local reopen = false
    for _, w in ipairs(want.osc) do
      local port = math.tointeger(tonumber(w.port))
      if port then
        local line
        for _, d in ipairs(kids(b)) do
          if tonumber(display(d, "Port")) == port then line = d; break end
        end
        if line == nil then
          line = call(b, "Append")
          if line ~= nil then
            set(line, "Name", w.name or "Boothmate")
            set(line, "Mode", "UDP")
            set(line, "Port", port)
            set(line, "DestinationIP", w.dest or "127.0.0.1")
            set(line, "Prefix", w.prefix or "")
            set(line, "Send", "No")
            set(line, "Receive", "No")
            note("OSC line %d added", port)
            reopen = true
          end
        end
        if line ~= nil then
          if w.dest and display(line, "DestinationIP") ~= w.dest then
            set(line, "DestinationIP", w.dest); note("OSC line %d: destination %s", port, w.dest)
          end
          if w.send and not yes(display(line, "Send")) then set(line, "Send", "Yes"); note("OSC line %d: Send = Yes", port) end
          if w.receive and not yes(display(line, "Receive")) then
            set(line, "Receive", "Yes"); note("OSC line %d: Receive = Yes", port); reopen = true
          end
        end
      end
    end
    if not yes(display(b, "EnableOutput")) then set(b, "EnableOutput", "Yes"); note("OSC: Enable Output") end
    if not yes(display(b, "EnableInput")) then
      set(b, "EnableInput", "Yes"); note("OSC: Enable Input")
    elseif reopen then
      -- A new input port is only opened when the input is switched on again.
      set(b, "EnableInput", "No"); set(b, "EnableInput", "Yes")
    end
  end
  local a = artNet()
  if a ~= nil and type(want.artnet_tc) == "table" then
    local stream = math.tointeger(tonumber(want.artnet_tc.stream)) or 0
    local slot = math.tointeger(tonumber(want.artnet_tc.slot)) or 1
    if not yes(display(a, "In")) then set(a, "In", "Yes"); note("Art-Net: Enable Input") end
    local rows, row = tcRows(a), nil
    for _, t in ipairs(kids(rows)) do
      if tostring(display(t, "Mode")) == "Input" and tonumber(display(t, "StreamID")) == stream then row = t; break end
    end
    if row == nil then
      row = call(rows, "Append")
      if row ~= nil then note("Art-Net timecode input added") end
    end
    if row ~= nil then
      if not yes(display(row, "Enabled")) then set(row, "Enabled", "Yes"); note("Art-Net timecode: enabled") end
      if tostring(display(row, "Mode")) ~= "Input" then set(row, "Mode", "Input"); note("Art-Net timecode: Mode = Input") end
      if tonumber(display(row, "StreamID")) ~= stream then set(row, "StreamID", stream); note("Art-Net timecode: stream %d", stream) end
      if tonumber(display(row, "TimecodeSlot")) ~= slot then set(row, "TimecodeSlot", slot); note("Art-Net timecode: slot %d", slot) end
    end
  end
  for _, c in ipairs(changes) do log("setup: %s", c) end
  local r = readSetup()
  if #changes > 0 then r.changes = changes end
  return r
end

---------------------------------------------------------------------------------------------
-- Self-update. Lua cannot reload itself, so the plugin writes the new files into the grandMA3
-- library, stores a macro that deletes, imports and restarts it (the sequence verified in
-- gma3-mcp KB-02), fires the macro and stops. The new plugin deletes the macro a few seconds
-- after it started. _G.__boothmate survives ReloadAllPlugins, so it can find the macro.
---------------------------------------------------------------------------------------------

local UPDATE_MACRO = "Boothmate plugin update"
local UPDATE_FILES = { xml = "boothmate.xml", lua = "boothmate.lua" }
local MACRO_CLEANUP_DELAY = 5 -- seconds after start

-- The library folder that `Import Plugin Library` reads: datapools/plugins, which onPC puts on
-- package.path (KB-02), or what GetPath reports.
local function pluginLibrary()
  for entry in tostring(package.path or ""):gmatch("[^;]+") do
    local dir = entry:match("^(.-)[/\\]%?%.lua$")
    if dir and dir:gsub("\\", "/"):lower():find("datapools/plugins$") then return dir end
  end
  local ok, p = pcall(function() return GetPath(Enums.PathType.UserPlugins) end)
  if ok and type(p) == "string" and p ~= "" then return p end
  return nil
end

local function writeFile(path, data)
  local tmp = path .. ".new"
  local f, err = io.open(tmp, "wb")
  if not f then return false, err end
  local ok, werr = f:write(data)
  f:close()
  if not ok then os.remove(tmp); return false, werr end
  os.remove(path) -- rename does not replace on Windows
  local r, rerr = os.rename(tmp, path)
  if not r then return false, rerr end
  f = io.open(path, "rb")
  local back = f and f:read("a")
  if f then f:close() end
  if back ~= data then return false, "read back differs" end
  return true
end

local function macroAt(n)
  local ok, l = pcall(ObjectList, "Macro " .. n)
  if ok and type(l) == "table" then return l[1] end
  return nil
end

local function deleteMacro(n)
  local m = macroAt(n)
  if m ~= nil and tostring(field(m, "name")) == UPDATE_MACRO then
    Cmd(string.format("Delete Macro %d /NoConfirmation", n))
    return true
  end
  return false
end

-- A free macro slot after the last used one; an old update macro is removed first.
local function updateMacroSlot()
  local top = 0
  for _, m in ipairs(kids(field(DataPool(), "Macros"))) do
    local no = tonumber(field(m, "no"))
    if no and tostring(field(m, "name")) == UPDATE_MACRO then deleteMacro(no)
    elseif no and no > top then top = no end
  end
  return top + 1
end

local function storeMacro(n, lines, name)
  Cmd(string.format("Store Macro %d /NoConfirmation", n))
  local m = macroAt(n)
  if m == nil then error("could not store Macro " .. n, 0) end
  m:Set("Name", name or UPDATE_MACRO)
  for i = (tonumber(call(m, "Count")) or 0) + 1, #lines do
    Cmd(string.format("Store Macro %d.%d /NoConfirmation", n, i))
  end
  for i, l in ipairs(lines) do
    local h = m:Ptr(i)
    if h == nil then error(string.format("Macro %d has no line %d", n, i), 0) end
    h:Set("Command", l[1])
    h:Set("Wait", l[2])
    if tostring(h:Get("Command")) ~= l[1] then error(string.format("Macro %d line %d did not take the command", n, i), 0) end
  end
end

-- The start arguments of this run, so the new plugin listens where the old one did.
local function startArgs()
  local a = {}
  if S.bind ~= "127.0.0.1" then a[#a + 1] = "bind=" .. S.bind end
  if S.port ~= DEFAULT_PORT then a[#a + 1] = "port=" .. S.port end
  if (S.token or "") ~= "" then a[#a + 1] = "token=" .. S.token end
  return table.concat(a, " ")
end

local function selfUpdate(msg)
  local version = tostring(msg.version or "")
  if not version:match("^%d+%.%d+%.%d+$") then error("bad version", 0) end
  if type(msg.lua) ~= "string" or not msg.lua:find('local VERSION = "' .. version .. '"', 1, true) then
    error("the new plugin code is not version " .. version, 0)
  end
  local compiled, cerr = load(msg.lua, "=boothmate.lua", "t")
  if not compiled then error("the new plugin code does not compile: " .. tostring(cerr), 0) end
  if type(msg.xml) ~= "string" or not msg.xml:find('<UserPlugin Name="boothmate"', 1, true)
     or not msg.xml:find('FileName="boothmate.lua"', 1, true) then
    error("the new plugin XML is not Boothmate's", 0)
  end
  local args = startArgs()
  if args:find('"', 1, true) then error("the start arguments contain a quote", 0) end
  local slot = tonumber(field(S.pluginObject, "no"))
  if not slot then error("cannot find this plugin's pool number", 0) end
  local dir = pluginLibrary()
  if not dir then error("cannot find the grandMA3 plugin library", 0) end
  for k, name in pairs(UPDATE_FILES) do
    local ok, err = writeFile(dir .. "/" .. name, msg[k])
    if not ok then error(string.format("cannot write %s/%s: %s", dir, name, tostring(err)), 0) end
  end
  local start = 'Plugin "boothmate"' .. (args ~= "" and (' "' .. args .. '"') or "")
  local n = updateMacroSlot()
  local okM, errM = pcall(storeMacro, n, {
    -- Quoted: grandMA3 parses a macro line again and would turn "plugin to" into keywords.
    { 'Echo "Boothmate: updating the plugin to ' .. version .. '"', "1.5" },
    { string.format("Delete Plugin %d /NoConfirmation", slot), "1" },
    { string.format('Import Plugin Library "%s" At Plugin %d', UPDATE_FILES.xml, slot), "1" },
    { "ReloadAllPlugins", "2" },
    { start, "Follow" },
  })
  if not okM then
    pcall(deleteMacro, n)
    error(errM, 0)
  end
  log("updating to %s: files in %s, Macro %d replaces Plugin %d", version, dir, n, slot)
  return n
end

---------------------------------------------------------------------------------------------
-- Autostart. grandMA3 has no startup macro or show-load event for plugins. A DMX remote that
-- triggers at DMX value 0 on an address that never receives DMX fires a macro when the show is
-- loaded (Trigger On Session Change) and when the DMX remotes are switched on; the macro starts
-- this plugin. See docs/spikes/autostart.md. Both objects are stored in the show.
---------------------------------------------------------------------------------------------

local AUTOSTART = "Boothmate autostart"
local AUTOSTART_ADDRESS = "99.512"

local function dmxRemotes()
  local ok, r = pcall(function() return ShowData().Remotes.DmxRemotes end)
  if ok then return r end
end

local function named(list, name)
  for _, o in ipairs(kids(list)) do
    if tostring(field(o, "name")) == name then return o end
  end
end

local function autostartCommand()
  local args = startArgs()
  return 'Plugin "' .. tostring(field(S.pluginObject, "name") or "boothmate") .. '"'
    .. (args ~= "" and (' "' .. args .. '"') or "")
end

-- A property read every way grandMA3 offers (display role, plain Get, field), because enum and
-- handle properties do not come back the same way on every version.
local function propValues(h, prop)
  local out = {}
  local function add(v)
    if v == nil then return end
    if type(v) == "userdata" or type(v) == "table" then
      local n = field(v, "name")
      if n ~= nil then out[#out + 1] = tostring(n) end
    end
    out[#out + 1] = tostring(v)
  end
  local ok, v = pcall(function() return h:Get(prop, Enums.Roles.Display) end)
  if ok then add(v) end
  ok, v = pcall(function() return h:Get(prop) end)
  if ok then add(v) end
  add(field(h, prop))
  add(field(h, prop:lower()))
  return out
end

local function propYes(h, prop)
  for _, v in ipairs(propValues(h, prop)) do if yes(v) then return true end end
  return false
end

local function propIs(h, prop, want)
  for _, v in ipairs(propValues(h, prop)) do
    if v == want or v:find('"' .. want .. '"', 1, true) or v:match("[%.%s]" .. want:gsub("%p", "%%%0") .. "$") then
      return true
    end
  end
  return false
end

local function readAutostart()
  local r = { command = autostartCommand() }
  local m = named(field(DataPool(), "Macros"), AUTOSTART)
  if m ~= nil then
    r.macro = tonumber(field(m, "no"))
    local l = call(m, "Ptr", 1)
    r.macro_command = l and display(l, "Command") or nil
  end
  local coll = dmxRemotes()
  if coll ~= nil then
    r.remotes_enabled = propYes(coll, "Enabled")
    local rem = named(coll, AUTOSTART)
    if rem ~= nil then
      r.remote = true
      r.remote_enabled = propYes(rem, "Enabled")
      r.on_load = propYes(rem, "TriggerOnSessionChange")
      r.on_load_raw = table.concat(propValues(rem, "TriggerOnSessionChange"), " | ")
      r.target_ok = propIs(rem, "Target", AUTOSTART)
      r.target = table.concat(propValues(rem, "Target"), " | ")
      r.address = display(rem, "Address")
    end
  end
  r.ok = r.macro ~= nil and r.macro_command == r.command and r.remote == true and r.remotes_enabled
    and r.remote_enabled and r.on_load and r.target_ok or false
  return r
end

-- Creates or fixes the macro and the remote; never touches other remotes.
local function applyAutostart(changes)
  local function note(fmt, ...) changes[#changes + 1] = string.format(fmt, ...) end
  if startArgs():find('"', 1, true) then error("the start arguments contain a quote", 0) end
  local command = autostartCommand()
  local coll = dmxRemotes()
  if coll == nil then error("this grandMA3 has no DMX remotes", 0) end
  local m = named(field(DataPool(), "Macros"), AUTOSTART)
  local n = m and tonumber(field(m, "no"))
  if n == nil then
    n = updateMacroSlot()
    storeMacro(n, { { command, "Follow" } }, AUTOSTART)
    note("Macro %d \"%s\" added", n, AUTOSTART)
  else
    local l = call(m, "Ptr", 1)
    if l == nil or display(l, "Command") ~= command then
      storeMacro(n, { { command, "Follow" } }, AUTOSTART)
      note("Macro %d: %s", n, command)
    end
  end
  local rem = named(coll, AUTOSTART)
  if rem == nil then
    Cmd('CD Remote "DmxRemotes"')
    Cmd(string.format('Store "%s"', AUTOSTART))
    Cmd(string.format('Set "%s" Property "Address" "%s" "TriggerOn" 0 "TriggerOff" 0 "Key" "Go+"', AUTOSTART, AUTOSTART_ADDRESS))
    Cmd(string.format('Assign Macro %d At "%s"', n, AUTOSTART))
    Cmd("CD Root")
    rem = named(coll, AUTOSTART)
    if rem == nil then error("could not store the DMX remote", 0) end
    note("DMX remote \"%s\" added (%s, value 0)", AUTOSTART, AUTOSTART_ADDRESS)
  elseif not propIs(rem, "Target", AUTOSTART) then
    Cmd('CD Remote "DmxRemotes"')
    Cmd(string.format('Assign Macro %d At "%s"', n, AUTOSTART))
    Cmd("CD Root")
    note("DMX remote: target Macro %d", n)
  end
  if not propYes(rem, "Enabled") then set(rem, "Enabled", "Yes"); note("DMX remote: enabled") end
  -- This is what fires the remote when the show is loaded (an enum with the one value "Yes",
  -- empty = off). Set with the command line, the form verified in onPC 2.5.1.1, then read back.
  if not propYes(rem, "TriggerOnSessionChange") then
    Cmd('CD Remote "DmxRemotes"')
    Cmd(string.format('Set "%s" Property "TriggerOnSessionChange" "Yes"', AUTOSTART))
    Cmd("CD Root")
    if not propYes(rem, "TriggerOnSessionChange") then set(rem, "TriggerOnSessionChange", "Yes") end
    if not propYes(rem, "TriggerOnSessionChange") then
      error("could not set Trigger On Session Change on the DMX remote", 0)
    end
    note("DMX remote: Trigger On Session Change")
  end
  if not propYes(coll, "Enabled") then
    -- Switching the DMX remotes on fires the remote at once; this plugin then logs "already running".
    set(coll, "Enabled", "Yes"); note("DMX remotes switched on")
  end
end

---------------------------------------------------------------------------------------------
-- grandMA3 keys on controller executors (0.6.0+)
---------------------------------------------------------------------------------------------
-- With the option on in Boothmate, the plugin watches the user's command line. When it holds
-- one of the keywords Boothmate sent (Store, Edit, ...: pressed on the console or typed), the
-- plugin reports it, Boothmate blinks the mapped executor buttons, and the next button press
-- comes back here as "modifier_exec". An executor key sent over OSC does not complete the
-- command line (it runs the key function), so the plugin clears the line with Esc and runs
-- the whole command itself. grandMA3 still opens its own pop-ups (Store: Merge, Overwrite ...).

local MODIFIER_WAIT = 0.5 -- seconds to wait for Esc to clear the command line

local function cmdText()
  local ok, t = pcall(function() return CmdObj().cmdtext end)
  if ok and type(t) == "string" then return t end
  return nil
end

-- The keyword the command line starts with, if it is one of S.keywords and the rest are only
-- options (/Merge ...) or, for Assign, an object to assign.
local function armedKeyword(text)
  if not text or not S.keywords then return nil end
  local first, rest = text:match("^%s*(%S+)(.*)$")
  if not first then return nil end
  local kw
  for _, k in ipairs(S.keywords) do
    if k:lower() == first:lower() then kw = k break end
  end
  if not kw then return nil end
  local object = rest:gsub("/%S+", ""):match("^%s*(.-)%s*$")
  if object ~= "" and kw:lower() ~= "assign" then return nil end
  return kw
end

-- The full command for an executor: "Store /Merge" -> "Store /Merge Page 1.201",
-- "Assign Sequence 5" -> "Assign Sequence 5 At Page 1.201".
local function modifierCommand(text, page, exec)
  local line = text:match("^%s*(.-)%s*$")
  local object = line:match("^%S+(.*)$"):gsub("/%S+", ""):match("^%s*(.-)%s*$")
  local target = string.format("Page %d.%d", page, exec)
  if object == "" or object:lower():match("at$") then
    return line .. " " .. target
  end
  return line .. " At " .. target
end

local function modifierState(text)
  local kw = armedKeyword(text)
  local msg = { ev = "modifier", on = S.modifierOn and true or false }
  if kw then msg.keyword = kw; msg.text = text end
  return msg
end

local function setModifier(msg)
  S.modifierOn = msg.enabled and true or false
  S.keywords = {}
  for _, k in ipairs(type(msg.keywords) == "table" and msg.keywords or {}) do
    if type(k) == "string" and k:match("^%a+$") then S.keywords[#S.keywords + 1] = k end
  end
  S.modifierSent = nil
  log("grandMA3 keys on executors %s (%s)", S.modifierOn and "on" or "off", table.concat(S.keywords, ", "))
end

local function modifierExec(msg)
  local page, exec = tonumber(msg.page), tonumber(msg.exec)
  if not page or not exec or page < 1 or exec < 1 then return "bad executor" end
  if S.pending then return "busy" end
  local text = cmdText()
  if not S.modifierOn or not armedKeyword(text) then return "no keyword on the command line" end
  S.pending = { cmd = modifierCommand(text, page, exec), stage = "press", t = socket.gettime() }
  return nil
end

-- One step per frame: Esc down, Esc up, wait for the empty line, run the command.
local function servicePending()
  local p = S.pending
  if not p then return end
  if p.stage == "press" then
    pcall(Keyboard, 1, "press", "Escape", false, false, false, false)
    p.stage = "release"
  elseif p.stage == "release" then
    pcall(Keyboard, 1, "release", "Escape", false, false, false, false)
    p.stage = "wait"
  else
    local text = cmdText() or ""
    if text:match("^%s*$") or socket.gettime() - p.t > MODIFIER_WAIT then
      S.pending = nil
      local ok, r = pcall(Cmd, p.cmd)
      log("%s: %s", p.cmd, ok and tostring(r) or ("failed: " .. tostring(r)))
      S.dirty = true
    end
  end
end

---------------------------------------------------------------------------------------------
-- Autopilot: look sequences (name starts with the prefix, cues 1-4 = energy levels, 3.5 =
-- pre-roll) and the palette sequence (one cue per colour palette). See src/autopilot.rs.
---------------------------------------------------------------------------------------------

-- Cue, name and colour (the energy level colours of the Boothmate web UI).
local AP_LEVELS = {
  { 1, "Calm", 0x5b, 0x7f, 0xae },
  { 2, "Groove", 0x3c, 0xcf, 0x7a },
  { 3, "Build", 0xf0, 0xb4, 0x29 },
  { 3.5, "Pre-roll", 0xf0, 0x8c, 0x29 },
  { 4, "Peak", 0xef, 0x53, 0x50 },
}
local AP_PALETTES = { "Palette 1", "Palette 2", "Palette 3" }
local AP_MAX_FADE = 60

-- cue.no is the cue number times 1000 (cue 3.5 reads 3500, checked in onPC 2.5.1.1). Cue 0
-- (CueZero) and the OffCue (no number) are children of class Cue too and are left out.
local function cueNumber(cue)
  local name = field(cue, "name")
  if name == "OffCue" or name == "CueZero" then return nil end
  local n = tonumber(field(cue, "no"))
  if n == nil then return nil end
  n = n / 1000
  if n <= 0 then return nil end
  return n
end

local function fmtNum(n)
  if n % 1 == 0 then return string.format("%d", n) end
  return (string.format("%.3f", n):gsub("0+$", ""):gsub("%.$", ""))
end

local function sequencePool()
  return field(DataPool(), "Sequences")
end

local function startsWith(s, prefix)
  return prefix ~= "" and s:sub(1, #prefix) == prefix
end

S.ap = S.ap or { prefix = "AP ", palette = "AP Palette", owned = {} }

local function apScan(msg)
  if type(msg.prefix) == "string" and msg.prefix ~= "" then S.ap.prefix = msg.prefix end
  if type(msg.palette) == "string" and msg.palette ~= "" then S.ap.palette = msg.palette end
  local looks, palette, owned = {}, nil, {}
  for _, seq in ipairs(kids(sequencePool())) do
    local no = math.tointeger(tonumber(field(seq, "no")))
    local name = tostring(field(seq, "name") or "")
    local isPalette = name == S.ap.palette
    if no and (isPalette or startsWith(name, S.ap.prefix)) then
      local cues, names = {}, {}
      for _, c in ipairs(kids(seq)) do
        local n = cueNumber(c)
        if n then
          cues[#cues + 1] = n
          names[#names + 1] = tostring(field(c, "name") or "")
        end
      end
      owned[no] = true
      local entry = { seq = no, name = name }
      if #cues > 0 then entry.cues = cues end
      if isPalette then
        if #names > 0 then entry.names = names end
        palette = entry
      else
        looks[#looks + 1] = entry
      end
    end
  end
  S.ap.owned = owned
  local out = { ev = "ap_scan" }
  if #looks > 0 then out.looks = looks end
  if palette then out.palette = palette end
  return out
end

-- Only sequences found by the last scan, only plain numbers.
local function apArgs(msg)
  local seq = math.tointeger(tonumber(msg.seq))
  if not seq or not S.ap.owned[seq] then return nil, "not an autopilot sequence: " .. tostring(msg.seq) end
  local fade = tonumber(msg.fade) or 0
  if fade ~= fade or fade < 0 then fade = 0 end
  if fade > AP_MAX_FADE then fade = AP_MAX_FADE end
  return seq, fade
end

local function apGo(msg)
  local seq, fade = apArgs(msg)
  if not seq then return fade end
  local cue = tonumber(msg.cue)
  if not cue or cue ~= cue or cue <= 0 or cue > 9999 then return "bad cue" end
  Cmd(string.format("Goto Sequence %d Cue %s Fade %s", seq, fmtNum(cue), fmtNum(fade)))
end

local function apOff(msg)
  local seq, fade = apArgs(msg)
  if not seq then return fade end
  Cmd(string.format("Off Sequence %d Fade %s", seq, fmtNum(fade)))
end

-- The appearance "AP <level>" for a level cue: found by name, else stored on the first free
-- number from 101, and coloured like the level in the web UI. A new appearance is transparent;
-- BackRGBA "RRGGBBAA" sets the background in one command (checked in onPC 2.5.1.1). Returns
-- its number, or nil.
local function apAppearance(level)
  local name = "AP " .. level[2]
  local pool = field(ShowData(), "Appearances")
  local used = {}
  for _, a in ipairs(kids(pool)) do
    local no = math.tointeger(tonumber(field(a, "no")))
    if no then used[no] = true end
    if tostring(field(a, "name") or "") == name and no then return no end
  end
  local n = 101
  while used[n] do n = n + 1 end
  Cmd(string.format('Store Appearance %d "%s" /NoConfirmation', n, name))
  Cmd(string.format('Set Appearance %d Property "BackRGBA" "%02X%02X%02XFF"', n, level[3], level[4], level[5]))
  return n
end

-- A new sequence on the first free number from 101, with empty, named cues. Only with an
-- empty programmer: Store would put its values into the cues.
local function apCreate(msg)
  local name = tostring(msg.name or "")
  if name == "" or name:find('"', 1, true) or #name > 60 then return nil, "bad name" end
  local isPalette = msg.palette == true
  if not isPalette and not startsWith(name, S.ap.prefix) then return nil, "name must start with " .. S.ap.prefix end
  if isPalette and name ~= S.ap.palette then return nil, "palette name differs" end
  local used = {}
  for _, seq in ipairs(kids(sequencePool())) do
    local no = math.tointeger(tonumber(field(seq, "no")))
    if no then used[no] = true end
    if tostring(field(seq, "name") or "") == name then return nil, "a sequence named " .. name .. " exists" end
  end
  local empty = S.programmerEmpty()
  if empty == nil then return nil, "cannot read the programmer in this grandMA3 version" end
  if not empty then
    return nil, "the programmer is not empty: clear it first, so nothing is stored into the new cues"
  end
  local n = 101
  while used[n] do n = n + 1 end
  local cues = {}
  if isPalette then
    for i, label in ipairs(AP_PALETTES) do cues[#cues + 1] = { i, label } end
  else
    cues = AP_LEVELS
  end
  for _, c in ipairs(cues) do
    Cmd(string.format('Store Sequence %d Cue %s "%s" /NoConfirmation', n, fmtNum(c[1]), c[2]))
    if c[3] then
      local ok, a = pcall(apAppearance, c)
      if ok and a then
        Cmd(string.format("Assign Appearance %d At Sequence %d Cue %s", a, n, fmtNum(c[1])))
      else
        log("autopilot: no appearance for cue %s: %s", fmtNum(c[1]), tostring(a))
      end
    end
  end
  Cmd(string.format('Label Sequence %d "%s"', n, name))
  -- The executor shows the colour of the running cue (the cue appearances sit on part 0).
  if not isPalette then Cmd(string.format('Set Sequence %d Property "PreferCueAppearance" "Yes"', n)) end
  return n
end

-- True when no channel has programmer values (a selection alone is fine), nil when grandMA3
-- cannot tell. Every patched subfixture's UI channels are read with GetProgPhaser: a channel
-- has values when one of its active masks is set (like the gma3-mcp bridge does it).
function S.programmerEmpty()
  local okN, n = pcall(GetSubfixtureCount)
  if not okN or type(n) ~= "number" then return nil end
  for i = 0, math.floor(n) - 1 do
    local okU, uis = pcall(GetUIChannels, i, false)
    if okU and type(uis) == "table" then
      for _, ui in ipairs(uis) do
        local okP, p = pcall(GetProgPhaser, ui, false)
        if okP and type(p) == "table" then
          local mask = (tonumber(p.mask_active_value) or 0) + (tonumber(p.mask_active_phaser) or 0) + (tonumber(p.mask_individual) or 0)
          if mask ~= 0 then return false end
        end
      end
    end
  end
  return true
end

local function handle(cl, line)
  local ok, msg = pcall(json.decode, line)
  if not ok or type(msg) ~= "table" then return true end
  if msg.op == "hello" then
    if (S.token or "") ~= "" and msg.token ~= S.token then
      send(cl, { ev = "error", msg = "wrong token" })
      log("refused client %s: wrong token", tostring(cl.peer))
      return false
    end
    cl.ready = true
    send(cl, { ev = "hello", plugin = VERSION, ma = Version() })
    S.modifierSent = nil
    local okS, page = pcall(snapshot)
    send(cl, okS and page or { ev = "error", msg = "snapshot failed: " .. tostring(page) })
    log("Boothmate connected from %s", tostring(cl.peer))
  elseif msg.op == "resync" and cl.ready then
    S.dirty = true
    S.lastSent = nil
  elseif msg.op == "speed" and cl.ready then
    if not setSpeed(msg.master, msg.bpm) then
      send(cl, { ev = "error", msg = "bad speed message" })
    end
  elseif msg.op == "modifier" and cl.ready then
    setModifier(msg)
  elseif msg.op == "modifier_exec" and cl.ready then
    local err = modifierExec(msg)
    if err then send(cl, { ev = "error", msg = "modifier: " .. err }) end
  elseif msg.op == "phase" and cl.ready then
    phase(msg.master)
  elseif msg.op == "setup" and cl.ready then
    local ok, r = pcall(readSetup)
    if ok then
      local okA, a = pcall(readAutostart)
      r.autostart = okA and a or { error = tostring(a) }
    end
    send(cl, ok and r or { ev = "error", msg = "setup read failed: " .. tostring(r) })
  elseif msg.op == "setup_apply" and cl.ready then
    local ok, r = pcall(applySetup, msg)
    if ok and msg.autostart then
      local changes = r.changes or {}
      local before = #changes
      local okA, err = pcall(applyAutostart, changes)
      if not okA then changes[#changes + 1] = "autostart failed: " .. tostring(err) end
      for i = before + 1, #changes do log("setup: %s", changes[i]) end
      if #changes > 0 then r.changes = changes end
    end
    if ok then
      local okA, a = pcall(readAutostart)
      r.autostart = okA and a or { error = tostring(a) }
    end
    send(cl, ok and r or { ev = "error", msg = "setup failed: " .. tostring(r) })
  elseif msg.op == "ap_scan" and cl.ready then
    local ok, r = pcall(apScan, msg)
    send(cl, ok and r or { ev = "error", msg = "autopilot scan failed: " .. tostring(r) })
  elseif (msg.op == "ap_go" or msg.op == "ap_off") and cl.ready then
    local ok, err = pcall(msg.op == "ap_go" and apGo or apOff, msg)
    if not ok or err then send(cl, { ev = "error", msg = "autopilot: " .. tostring(err) }) end
  elseif msg.op == "ap_create" and cl.ready then
    local ok, n, why = pcall(apCreate, msg)
    if ok and n then
      log("autopilot: created sequence %d %s", n, tostring(msg.name))
      send(cl, { ev = "ap_created", seq = n })
    else
      send(cl, { ev = "ap_created", msg = ok and why or tostring(n) })
    end
  elseif msg.op == "update" and cl.ready then
    local ok, r = pcall(selfUpdate, msg)
    if not ok then
      log("update failed: %s", tostring(r))
      send(cl, { ev = "update", state = "failed", version = msg.version, msg = tostring(r) })
    else
      send(cl, { ev = "update", state = "restarting", version = msg.version })
      flush(cl)
      S.updateMacro = r
      S.stop = true
      -- The macro waits before deleting this plugin, so this run ends first.
      Cmd(string.format("Go+ Macro %d", r))
    end
  end
  return true
end

local function serviceClient(cl)
  local data, err, partial = cl.sock:receive(8192)
  local chunk = data or partial
  if chunk and chunk ~= "" then cl.buf = cl.buf .. chunk end
  while true do
    local line, rest = cl.buf:match("^([^\n]*)\n(.*)$")
    if not line then break end
    cl.buf = rest
    if not handle(cl, line) then flush(cl); return false end
  end
  if #cl.buf > MAX_LINE then return false end
  if err == "closed" then return false end
  return flush(cl)
end

local function loop()
  local server, err = socket.bind(S.bind, S.port)
  if not server then
    log("cannot listen on %s:%d: %s", S.bind, S.port, tostring(err))
    S.running = false
    return
  end
  server:settimeout(0)
  S.server = server
  log("v%s listening on %s:%d%s", VERSION, S.bind, S.port, (S.token or "") ~= "" and " (token required)" or "")
  while S.running and not S.stop do
    local c = server:accept()
    if c then
      c:settimeout(0)
      pcall(function() c:setoption("tcp-nodelay", true) end)
      local peer = select(1, c:getpeername())
      S.clients[#S.clients + 1] = { sock = c, buf = "", out = "", peer = peer }
    end
    local anyReady = false
    for i = #S.clients, 1, -1 do
      local cl = S.clients[i]
      local ok, alive = pcall(serviceClient, cl)
      if not ok or not alive then
        pcall(function() cl.sock:close() end)
        table.remove(S.clients, i)
        if cl.ready then log("Boothmate disconnected") end
      elseif cl.ready then
        anyReady = true
      end
    end
    pcall(servicePending)
    -- Off: nothing is read, only the "off" state is sent once. On: one local read of the
    -- command line per frame; a message only when it changed.
    if anyReady and S.modifierOn ~= nil and (S.modifierOn or not S.modifierSent) then
      local text = S.modifierOn and cmdText() or nil
      if not S.modifierSent or text ~= S.modifierText then
        S.modifierText = text
        local okM, m = pcall(modifierState, text)
        local line = okM and json.encode(m) or nil
        if line and line ~= S.modifierSent then
          S.modifierSent = line
          for _, cl in ipairs(S.clients) do if cl.ready then send(cl, m) end end
        end
      end
    end
    if S.updateMacro and not S.stop and socket.gettime() - S.started >= MACRO_CLEANUP_DELAY then
      pcall(deleteMacro, S.updateMacro)
      S.updateMacro = nil
    end
    if S.settle[1] and socket.gettime() - S.started >= S.settle[1] then
      table.remove(S.settle, 1)
      S.dirty = true
      S.lastSent = nil
    end
    if anyReady then
      -- Handles are new userdata on every call: compare addresses.
      if call(CurrentExecPage(), "Addr") ~= S.lastPage then S.dirty = true end
      if S.dirty and socket.gettime() - (S.lastSnapshot or 0) >= SNAPSHOT_MIN_INTERVAL then
        local okS, msg = pcall(snapshot)
        if not okS then msg = { ev = "error", msg = "snapshot failed: " .. tostring(msg) }; S.dirty = false end
        -- Hooks also fire for changes Boothmate does not show: skip a page that did not change.
        local line = json.encode(msg)
        if line ~= S.lastSent then
          S.lastSent = line
          for _, cl in ipairs(S.clients) do if cl.ready then send(cl, msg) end end
        end
      end
    end
    coroutine.yield()
  end
  for _, cl in ipairs(S.clients) do pcall(function() cl.sock:close() end) end
  S.clients = {}
  pcall(function() server:close() end)
  S.server = nil
  unhookAll()
  S.running = false
  S.stop = false
  log("stopped")
end

---------------------------------------------------------------------------------------------
-- Entry points
---------------------------------------------------------------------------------------------

local function Main(display_handle, argument)
  local opts = { bind = "127.0.0.1", port = DEFAULT_PORT, token = "" }
  for tok in tostring(argument or ""):gmatch("%S+") do
    local k, v = tok:match("^(%w+)=(.*)$")
    if tok == "stop" then
      if S.running then S.stop = true; log("stopping") else log("not running") end
      S.ignoreCleanup = S.running
      return
    elseif tok == "status" then
      log("v%s %s on %s:%s, %d client(s)", VERSION, S.running and "running" or "stopped", tostring(S.bind), tostring(S.port), #(S.clients or {}))
      S.ignoreCleanup = S.running
      return
    elseif k == "bind" then opts.bind = v
    elseif k == "port" then opts.port = tonumber(v) or DEFAULT_PORT
    elseif k == "token" then opts.token = v
    else log("unknown argument %s", tok); S.ignoreCleanup = S.running; return end
  end
  if S.running then
    log("already running on %s:%d (use \"stop\" first)", S.bind, S.port)
    S.ignoreCleanup = true
    return
  end
  if opts.bind ~= "127.0.0.1" and opts.token == "" then
    log("refusing bind=%s without a token", opts.bind)
    return
  end
  S.bind, S.port, S.token = opts.bind, opts.port, opts.token
  S.running, S.stop, S.clients, S.hooks, S.hooked, S.dirty = true, false, {}, {}, {}, false
  S.started = socket.gettime()
  S.settle = { table.unpack(SETTLE_SNAPSHOTS) }
  S.lastSent, S.lastPage = nil, nil
  S.modifierOn, S.keywords, S.modifierSent, S.pending = nil, nil, nil, nil
  -- HookObjectChange needs the plugin object, not this component.
  S.pluginObject = call(myHandle, "Parent") or myHandle
  -- The loop runs inside this call and yields every frame; onPC calls Cleanup when it returns.
  local ok, err = xpcall(loop, debug.traceback)
  if not ok then log("error: %s", tostring(err)); S.running = false end
end

local function Cleanup()
  if S.ignoreCleanup then S.ignoreCleanup = false; return end
  S.stop = true
  for _, cl in ipairs(S.clients or {}) do pcall(function() cl.sock:close() end) end
  S.clients = {}
  if S.server then pcall(function() S.server:close() end); S.server = nil end
  unhookAll()
  S.running = false
end

return Main, Cleanup
