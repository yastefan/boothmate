-- Checks the command-line parsing of the grandMA3 keys option in lua/boothmate.lua, without a
-- console:  lua5.4 tools/test-ma-keys.lua  (from the repository root)

local src = io.open("lua/boothmate.lua"):read("a")
local a = src:find("local MODIFIER_WAIT", 1, true)
local b = src:find("local function handle(cl, line)", 1, true)
local body = src:sub(a, b - 1)
local S = { keywords = { "Store", "Edit", "Assign", "Delete", "Label", "Update", "Off", "Goto", "Select" }, modifierOn = true }
local cmdtext = ""
local env = setmetatable({ S = S, socket = { gettime = os.clock }, log = function() end,
  CmdObj = function() return { cmdtext = cmdtext } end }, { __index = _G })
local chunk = assert(load(body .. "\nreturn armedKeyword, modifierCommand, modifierState", "mod", "t", env))
local armed, command, state = chunk()
local function eq(x, y) if x ~= y then error(("%s ~= %s"):format(tostring(x), tostring(y)), 2) end end
eq(armed("Store "), "Store"); eq(armed("store /Merge "), "Store"); eq(armed("Store Cue 5"), nil)
eq(armed("Assign Sequence 5 "), "Assign"); eq(armed(""), nil); eq(armed("Fixture 1"), nil); eq(armed("Off "), "Off")
eq(command("Store ", 1, 201), "Store Page 1.201")
eq(command("Store /Merge ", 2, 101), "Store /Merge Page 2.101")
eq(command("Assign Sequence 5 ", 1, 201), "Assign Sequence 5 At Page 1.201")
eq(command("Assign Sequence 5 At ", 1, 201), "Assign Sequence 5 At Page 1.201")
cmdtext = "Edit "; local m = state(); eq(m.keyword, "Edit"); eq(m.on, true)
cmdtext = ""; m = state(); eq(m.keyword, nil)
print("ok")
