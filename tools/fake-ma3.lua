-- A fake grandMA3 for development without a console.
--
-- Runs lua/boothmate.lua against mocked grandMA3 objects and sends OSC output like onPC 2.5.1
-- (addresses and arguments from docs/spikes/m0-feedback.md).
--
--   lua5.4 tools/fake-ma3.lua [seconds]      needs LuaSocket and dkjson (or another "json" module)
--
-- Plugin self-update: Store/Delete/Go+ Macro work, the macro's Import and Plugin lines restart the
-- plugin from the library (FAKE_MA3_LIBRARY, default a temp folder).
--
-- Timeline: cues run on sequences 1 and 2, fader 2 moves, sequence 3 is relabelled (hook), the
-- page changes to 2, to 3 (not in the show) and back to 1.
--
-- Autopilot: the sequence pool has two looks (211 "AP Sweep" with cues 1-4 and 3.5, 212
-- "AP Ballyhoo" with 1-4) and the palette 300 "AP Palette". Goto / Off / Store / Label on
-- sequences work and send OSC like onPC. FAKE_MA3_PROGRAMMER=1 acts like a programmer with values.

local socket = require("socket")
package.preload.json = package.preload.json or function()
  local ok, m = pcall(require, "dkjson")
  if ok then return m end
  return require("cjson")
end

local duration = tonumber(arg and arg[1]) or 30
local here = (arg and arg[0] or "tools/fake-ma3.lua"):match("^(.*)[/\\]") or "."

-- Mock objects --------------------------------------------------------------------------------

local hooks, nextHook = {}, 1
local function fire(obj) for _, h in pairs(hooks) do if h.obj == obj then h.fn(obj, 11) end end end

local function object(class, addr, props)
  local o = props or {}
  function o:GetClass() return class end
  function o:Addr() return addr end
  function o:Get(prop) return self[prop] end
  return o
end

local appearances = {
  object("Appearance", "14.6.1", { no = 1, name = "Red", BackRGBA = "FF0000FF" }),
  -- Picked like in onPC 2.5: Color and ImageRGBA set, no background.
  object("Appearance", "14.6.2", { no = 2, name = "Blue", BackRGBA = "None",
    Color = "0.0000000000,0.2509803922,1.0000000000,1.0000000000", ImageRGBA = "0040FFFF" }),
}

local function sequence(no, name, cues, app)
  local s = object("Sequence", "14.14.1.7." .. no, { no = no, name = name, Appearance = app })
  s.cues, s.current, s.fader = cues, nil, 100
  -- Like onPC 2.5: HasActivePlayback still works but warns on every call. FAKE_MA3_OLD=1 acts like
  -- a version without IsRunningPlayback.
  function s:HasActivePlayback()
    print('MainTask : LUA API function "HasActivePlayback" is deprecated. Use "IsRunningPlayback" instead.')
    return self.current ~= nil
  end
  if os.getenv("FAKE_MA3_OLD") ~= "1" then
    function s:IsRunningPlayback() return self.current ~= nil end
  end
  function s:GetFader() return self.fader end
  function s:CurrentChild() if self.current then return { no = self.current * 1000, name = self.cues[self.current] } end end
  return s
end

local seqs = {
  sequence(1, "Warm Wash", { "Warm", "Amber" }, appearances[1]),
  sequence(2, "MCP Test", { "Warm", "Rot", "Blau" }, appearances[2]),
  sequence(3, "Strobe", { "Fast" }, nil),
}
-- Autopilot sequences: cue numbers times 1000 like onPC, with CueZero and OffCue.
local function apSequence(no, name, cues)
  local s = object("Sequence", "14.14.1.7." .. no, { no = no, name = name })
  s.cueList, s.fader = {}, 100
  for _, c in ipairs(cues) do s.cueList[#s.cueList + 1] = { no = math.floor(c[1] * 1000 + 0.5), name = c[2] } end
  function s:Children()
    local t = { { no = 0, name = "CueZero" } }
    for _, c in ipairs(self.cueList) do t[#t + 1] = c end
    table.insert(t, 1, { name = "OffCue" }) -- no number, like onPC
    return t
  end
  function s:IsRunningPlayback() return self.current ~= nil end
  function s:GetFader() return self.fader end
  function s:CurrentChild() return self.current end
  return s
end
local levels = { { 1, "Calm" }, { 2, "Groove" }, { 3, "Build" }, { 3.5, "Pre-roll" }, { 4, "Peak" } }
seqs[211] = apSequence(211, "AP Sweep", levels)
seqs[212] = apSequence(212, "AP Ballyhoo", { { 1, "Calm" }, { 2, "Groove" }, { 3, "Build" }, { 4, "Peak" } })
seqs[300] = apSequence(300, "AP Palette", { { 1, "Amber / Blue" }, { 2, "Magenta" }, { 3, "Cyan" } })
local sequencePool = object("Pool", "14.14.1.7", {})
function sequencePool:Children()
  local t = {}
  for _, s in pairs(seqs) do t[#t + 1] = s end
  table.sort(t, function(a, b) return a.no < b.no end)
  return t
end
local apCommands = {}
local appearancePool = object("Pool", "14.6", {})
function appearancePool:Children() return appearances end
local programmerCount = tonumber(os.getenv("FAKE_MA3_PROGRAMMER") or "0") or 0
-- Programmer values as GetProgPhaser reports them: 8 subfixtures with 3 UI channels each.
GetSubfixtureCount = function() return 8 end
GetUIChannels = function(i) return { i * 3, i * 3 + 1, i * 3 + 2 } end
GetProgPhaser = function(ui)
  local set = ui < programmerCount
  return { mask_active_value = set and 1 or 0, mask_active_phaser = 0, mask_individual = 0 }
end

local group = object("Group", "14.14.1.6.1", { no = 1, name = "Spots" })
local speed = object("Master", "14.13.3.1", { no = 1, name = "Speed1" })

local pages = {
  object("Page", "14.13.1.1", { no = 1, name = "Main" }),
  object("Page", "14.13.1.2", { no = 2, name = "Effects" }),
}
local assign = { [1] = { [201] = seqs[1], [202] = seqs[2], [203] = seqs[3], [101] = group, [102] = speed }, [2] = { [201] = seqs[3] } }
local currentPage = 1

-- Page 3 does not exist in the show: like onPC, CurrentExecPage() has nothing and every
-- GetExecutor call complains in the System Monitor.
for i, page in ipairs(pages) do
  function page:Children()
    local t = {}
    for n, obj in pairs(assign[i]) do t[#t + 1] = { no = n, Object = obj } end
    table.sort(t, function(a, b) return a.no < b.no end)
    return t
  end
end
GetExecutor = function(n)
  if not pages[currentPage] then print("MainTask : Cmdline::GetExec invalid page"); return nil end
  local obj = assign[currentPage][n]
  if obj then return { Object = obj }, pages[currentPage] end
end
CurrentExecPage = function() return pages[currentPage] end
-- Setup objects: a collection with Children/Count/Append/Remove; Get/Set by property name.
local function item(class, props)
  local o = props or {}
  function o:GetClass() return class end
  function o:Get(p) return self[p] end
  function o:Set(p, v) self[p] = tostring(v) end
  return o
end
local function collection(class, childClass, defaults, items)
  local c = item(class, {})
  c.items = items or {}
  function c:Children() local t = {}; for i, v in ipairs(self.items) do t[i] = v end; return t end
  function c:Count() return #self.items end
  function c:Append()
    local o = item(childClass, {}); for k, v in pairs(defaults) do o[k] = v end
    self.items[#self.items + 1] = o; return o
  end
  function c:Remove(i) table.remove(self.items, i) end
  return c
end
local oscDefaults = { Name = "OSCData", Mode = "UDP", Port = "8000", DestinationIP = "10.1.255.255", Prefix = "", Send = "No", Receive = "No" }
local oscBase = collection("OSCBase", "OSCData", oscDefaults, {})
oscBase.EnableInput, oscBase.EnableOutput = "Yes", "No"
local l1 = oscBase:Append(); l1.Name = "OSCData 1"; l1.Receive = "Yes"; l1.DestinationIP = "127.0.0.1"
local artTc = collection("ArtNetTimecodeCollect", "Art-Net-Timecode", { Enabled = "No", Mode = "Output", StreamID = "0", TimecodeSlot = "1" }, {})
local artNet = item("ArtNet", { In = "No", ArtNetTimecodeCollect = artTc })
Root = function() return { DeviceConfigurations = { DMXProtocols = { ArtNet = artNet } } } end

-- Macros and the plugin library, for the self-update (see selfUpdate in lua/boothmate.lua).
local library = os.getenv("FAKE_MA3_LIBRARY") or (os.tmpname() .. "-gma3_library")
os.execute('mkdir -p "' .. library .. '/datapools/plugins"')
package.path = library .. "/datapools/plugins/?.lua;" .. package.path
local macros = collection("Macros", "Macro", {}, {})
local function macroLine() return item("MacroLine", { Command = "", Wait = "Follow" }) end
local function macroNo(n)
  for i, m in ipairs(macros.items) do if m.no == n then return m, i end end
end
ObjectList = function(ref)
  local n = tonumber(ref:match("^Macro (%d+)$"))
  return { n and macroNo(n) or nil }
end
-- DMX remotes (ShowData().Remotes.DmxRemotes) for the autostart; created with the commands that
-- work on onPC 2.5 (CD Remote "DmxRemotes", Store, Set ... Property, Assign Macro).
local dmxRemotes = collection("DmxRemotes", "DmxRemote", { Enabled = "Yes", TriggerOnSessionChange = "" }, {})
local remoteAppend = dmxRemotes.Append
function dmxRemotes:Append()
  local r = remoteAppend(self)
  local plainSet = r.Set
  function r:Set(p, v) if p ~= "TriggerOnSessionChange" then plainSet(self, p, v) end end
  return r
end
dmxRemotes.Enabled = "No"
local cdRemotes = false
local runMacro -- set below; macros run after the plugin's frame, like on the console
local osc -- OSC output, defined below
local function apCmd(cmd)
  local sn, cue, fade = cmd:match("^Goto Sequence (%d+) Cue ([%d%.]+) Fade ([%d%.]+)$")
  if sn then
    local s = seqs[tonumber(sn)]
    if not s or not s.cueList then return true end
    for _, c in ipairs(s.cueList) do
      if c.no == math.floor(tonumber(cue) * 1000 + 0.5) then s.current = c end
    end
    apCommands[#apCommands + 1] = cmd
    -- Like onPC: OSC output for the change (Goto from the command line is not OSC input).
    osc("/" .. s:Addr(), "Goto", 1, s.name .. ";" .. cue .. " " .. (s.current and s.current.name or ""))
    return true
  end
  sn, fade = cmd:match("^Off Sequence (%d+) Fade ([%d%.]+)$")
  if sn then
    local s = seqs[tonumber(sn)]
    if s then s.current = nil; osc("/" .. s:Addr(), "Off", 1, s.name) end
    apCommands[#apCommands + 1] = cmd
    return true
  end
  local no, c, label = cmd:match('^Store Sequence (%d+) Cue ([%d%.]+) "([^"]*)" /NoConfirmation$')
  if no then
    no = tonumber(no)
    seqs[no] = seqs[no] or apSequence(no, "Seq " .. no, {})
    local list = seqs[no].cueList
    list[#list + 1] = { no = math.floor(tonumber(c) * 1000 + 0.5), name = label }
    apCommands[#apCommands + 1] = cmd
    return true
  end
  local an, aname = cmd:match('^Store Appearance (%d+) "([^"]*)" /NoConfirmation$')
  if an then
    local a = object("Appearance", "14.6." .. an, { no = tonumber(an), name = aname })
    function a:Set(p, v) self[p] = v end
    appearances[#appearances + 1] = a
    apCommands[#apCommands + 1] = cmd
    return true
  end
  local sa, rgba = cmd:match('^Set Appearance (%d+) Property "BackRGBA" "(%x+)"$')
  if sa then
    for _, a in ipairs(appearances) do if a.no == tonumber(sa) then a.BackRGBA = rgba end end
    apCommands[#apCommands + 1] = cmd
    return true
  end
  local ps = cmd:match('^Set Sequence (%d+) Property "PreferCueAppearance" "Yes"$')
  if ps then seqs[tonumber(ps)].PreferCueAppearance = "Yes"; apCommands[#apCommands + 1] = cmd; return true end
  local aa, as, ac = cmd:match("^Assign Appearance (%d+) At Sequence (%d+) Cue ([%d%.]+)$")
  if aa then
    for _, c in ipairs(seqs[tonumber(as)].cueList) do
      if c.no == math.floor(tonumber(ac) * 1000 + 0.5) then c.Appearance = tonumber(aa) end
    end
    print(string.format("fake-ma3: appearance %s (%s) on sequence %s cue %s", aa, appearances[#appearances].BackRGBA and "coloured" or "no colour", as, ac))
    apCommands[#apCommands + 1] = cmd
    return true
  end
  local ln, name = cmd:match('^Label Sequence (%d+) "([^"]*)"$')
  if ln and seqs[tonumber(ln)] then seqs[tonumber(ln)].name = name; apCommands[#apCommands + 1] = cmd; return true end
end

Cmd = function(cmd)
  print("fake-ma3: Cmd " .. cmd)
  if apCmd(cmd) then return end
  local n = tonumber(cmd:match("^Store Macro (%d+) /NoConfirmation$"))
  if n and not macroNo(n) then
    local m = item("Macro", { no = n, name = "Macro " .. n, lines = {} })
    function m:Set(p, v) if p == "Name" then self.name = v else self[p] = v end end
    function m:Count() return #self.lines end
    function m:Ptr(i) return self.lines[i] end
    macros.items[#macros.items + 1] = m
    return
  end
  local mn, ln = cmd:match("^Store Macro (%d+)%.(%d+) /NoConfirmation$")
  if mn then local m = macroNo(tonumber(mn)); m.lines[tonumber(ln)] = macroLine(); return end
  n = tonumber(cmd:match("^Delete Macro (%d+) /NoConfirmation$"))
  if n then local _, i = macroNo(n); if i then table.remove(macros.items, i) end; return end
  if cmd == 'CD Remote "DmxRemotes"' then cdRemotes = true; return end
  if cmd == "CD Root" then cdRemotes = false; return end
  local rn = cmd:match('^Store "([^"]+)"$')
  if rn and cdRemotes then local r = dmxRemotes:Append(); r.name = rn; return end
  local sn, props = cmd:match('^Set "([^"]+)" Property (.*)$')
  if sn and cdRemotes then
    for _, r in ipairs(dmxRemotes.items) do
      if r.name == sn then
        for k, v in props:gmatch('"(%w+)" "?([^"%s]*)"?') do r[k] = v end
        -- Like onPC 2.5.1.1 in one test: Set() from Lua did not stick, the command line does.
      end
    end
    return
  end
  local an, at = cmd:match('^Assign Macro (%d+) At "([^"]+)"$')
  if an and cdRemotes then
    for _, r in ipairs(dmxRemotes.items) do
      if r.name == at then local m = macroNo(tonumber(an)); r.Target = m and m.name end
    end
    return
  end
  n = tonumber(cmd:match("^Go%+ Macro (%d+)$"))
  if n then runMacro(macroNo(n)) end
end
DataPool = function() return { Sequences = sequencePool, Macros = macros } end
ShowData = function()
  return { Appearances = appearancePool, OSCBase = oscBase, Remotes = { DmxRemotes = dmxRemotes } }
end
Version = function() return "2.5.1.1" end
Printf = function(s) print(s) end
Enums = { Roles = { Display = 1 } }
HookObjectChange = function(fn, obj) local id = nextHook; nextHook = id + 1; hooks[id] = { fn = fn, obj = obj }; return id end
Unhook = function(id) hooks[id] = nil end

-- OSC output -----------------------------------------------------------------------------------

local udp = socket.udp()
udp:setpeername("127.0.0.1", 9001)

local function pad(s) s = s .. "\0"; return s .. string.rep("\0", (4 - #s % 4) % 4) end
osc = function(addr, ...)
  local types, data = ",", {}
  for _, a in ipairs({ ... }) do
    if math.type(a) == "integer" then types = types .. "i"; data[#data + 1] = string.pack(">i4", a)
    elseif type(a) == "number" then types = types .. "f"; data[#data + 1] = string.pack(">f", a)
    else types = types .. "s"; data[#data + 1] = pad(a) end
  end
  udp:send(pad(addr) .. pad(types) .. table.concat(data))
end

local function go(s, cue)
  s.current = cue
  local text = s.name .. ";" .. cue .. " " .. s.cues[cue]
  osc("/" .. s:Addr(), "Go+", 1, text)
  return function() osc("/" .. s:Addr(), "Go+", 0, text) end
end

-- Run ------------------------------------------------------------------------------------------

local pluginObject = { no = 1, name = "boothmate" }
local Main, Cleanup, co
local function start(file, argument)
  local chunk = assert(loadfile(file))
  Main, Cleanup = chunk("boothmate", "boothmate", {}, { Parent = function() return pluginObject end })
  co = coroutine.create(function() Main(nil, argument) end)
end
start(here .. "/../lua/boothmate.lua", "")

-- Runs the macro lines this fake understands, each after the previous line's wait.
local pending = {}
runMacro = function(m)
  local t = socket.gettime()
  for _, l in ipairs(m.lines) do
    pending[#pending + 1] = { t, l.Command }
    t = t + (tonumber(l.Wait) or 0)
  end
end
local imported
local function macroCommand(cmd)
  print("fake-ma3: macro " .. cmd)
  local file = cmd:match('^Import Plugin Library "([^"]+)" At Plugin 1$')
  if file then
    local f = assert(io.open(library .. "/datapools/plugins/" .. file))
    local xml = f:read("a"); f:close()
    imported = library .. "/datapools/plugins/" .. xml:match('FileName="([^"]+)"')
    return
  end
  local arg = cmd:match('^Plugin "boothmate" "(.*)"$') or (cmd == 'Plugin "boothmate"' and "")
  if arg then
    if coroutine.status(co) ~= "dead" then error("the old plugin still runs") end
    start(assert(imported, "nothing imported"), arg)
  end
end

local t0 = socket.gettime()
local events = {
  { 1, function() return go(seqs[1], 1) end },
  { 2, function() return go(seqs[2], 2) end },
  { 3, function() osc("/14.13.2.1", "FaderMaster", 1, 80.0) end },
  { 3.5, function() osc("/14.14.1.6.1", "FaderMaster", 1, 60.0) end },
  { 3.8, function() osc("/14.13.3.1", "FaderMaster", 3, 50.0) end },
  { 4, function() seqs[3].name = "Strobe Hard"; fire(seqs[3]) end },
  { 7, function() currentPage = 2 end },
  { 9, function() currentPage = 3 end },
  { 10, function() currentPage = 1 end },
  { 10, function() seqs[1].current = nil; osc("/14.14.1.7.1", "Off", 1, "Warm Wash") end },
  { 11, function() osc("/14.14.1.7.2", "Pause", 2, "MCP Test") end },
}
local release = {}
local fadeFrom, fadeTo = 5, 6.5

while socket.gettime() - t0 < duration do
  local t = socket.gettime() - t0
  while events[1] and t >= events[1][1] do
    local r = table.remove(events, 1)[2]()
    if type(r) == "function" then release[#release + 1] = { t + 0.3, r } end
  end
  for i = #release, 1, -1 do if t >= release[i][1] then table.remove(release, i)[2]() end end
  if t >= fadeFrom and t <= fadeTo then
    seqs[2].fader = 100 - (t - fadeFrom) / (fadeTo - fadeFrom) * 100 * 0.6
    osc("/14.14.1.7.2", "FaderMaster", 3, seqs[2].fader, seqs[2].name)
  end
  while pending[1] and socket.gettime() >= pending[1][1] do macroCommand(table.remove(pending, 1)[2]) end
  if coroutine.status(co) ~= "dead" then
    local ok, err = coroutine.resume(co)
    if not ok then error(err) end
    if coroutine.status(co) == "dead" then Cleanup() end
  elseif not pending[1] then
    break
  end
  socket.sleep(1 / 30)
end
Cleanup()
print("fake-ma3: done")
