--!nocheck
-- Rust engine: what a server (`--run-context server`) has that a client does not, loaded after
-- services.luau (lua/stubs.rs) in a server run only: in-memory DataStoreService, MemoryStoreService
-- and MessagingService, Player:Kick, and the server side of remotes. A run's stores start empty and
-- live in its own VM, so no two runs share data.
--
-- Every async method makes a request (Asked): it yields one frame (task.wait) and then acts at once, reaching its store after
-- the yield, as Roblox's request reaches the service (a harness's Context.OnRequest can take longer or fail it), and an UpdateAsync
-- reads, transforms and writes in one step (its transform function runs once and cannot yield). Values are kept as copies of what
-- a data store can hold (JSON-like data and buffers), so a read never returns the table that was
-- written. Limits, error codes and the request budgets follow Roblox's data store, memory store and
-- MessagingService documentation; requests are never throttled, and the error texts are not measured
-- (docs/engine.md, "Server run context").

local R = ...
local Method = R.Method
local Create = R.Create
local RawSet = R.RawSet
local Missing = R.Missing
local Mute = R.Mute
local Pack, Unpack = table.pack, table.unpack

local Players = game:GetService("Players")

-- An error before the method yields names the script line that called it (the first frame that is not
-- the engine's), as the Rust behaviours' errors do; one after its yield has no position
local function Raise(Message)
	for Level = 2, 64 do
		local Source, Line = debug.info(Level, "sl")
		if Source == nil then
			break
		elseif Source ~= "[C]" and string.sub(Source, 1, 4) ~= "rur." then
			error(`{Source}:{Line}: {Message}`, 0)
		end
	end
	error(Message, 0)
end

-- (the checks below take At: true raises at the calling script's line, nil without a position)
local function Fail(Message, At)
	if At then
		Raise(Message)
	end
	error(Message, 0)
end

local At = true

-- A request a server's script makes of Roblox's services. A harness answers for them (Context.OnRequest): its handler is called with
-- the request on the thread that makes it, once the call's arguments are checked. How long it takes is how long the request takes
-- (it may yield), and a string it returns is the error the request fails with, raised without a position as Roblox raises one. The
-- request then takes its frame, as it does with no handler. A handler's own error is the harness's (an error in the Output) and fails
-- nothing.
local Handler, Registrar -- (Registrar: the Studio VM's thread that set it, lua/vms.rs; R.AnswerIn at the end)

R.OnRequest = function(Function)
	if Function ~= nil and type(Function) ~= "function" then
		error("Context.OnRequest: a function (or nil, for none) expected", 2)
	end
	Handler, Registrar = Function, R.StudioThread()
end

-- What the handler answers Request: nil, or the error it fails with, or for an HTTP request (Response) a table, its response
local function Answer(Request, Response)
	local Ok, Failure if Registrar and not R.StudioThread() then Ok, Failure = R.AnswerIn(Registrar, Handler, Request) else Ok, Failure = xpcall(Handler, debug.traceback, Request) end
	if Ok and Failure ~= nil and type(Failure) ~= "string" and not (Response and type(Failure) == "table") then
		Ok, Failure = false, `Context.OnRequest: the handler returns nothing, or the error the request fails with (a string){if Response then ", or the response (a table)" else ""}, not {typeof(Failure)}`
	end
	if Ok then
		return Failure
	end
	task.spawn(error, Failure, 0)
	return nil
end

local function NowMillis()
	return DateTime.now().UnixTimestampMillis
end

local function Now()
	return NowMillis() / 1000
end

-- A store's or a topic's request: Name, Key and Scope the store's (a thread that cannot yield is refused as the engine refuses it).
-- The seconds the handler took (0 without one): how much later than usual the request arrives
local function Asked(Service, Member, Name, Key, Scope)
	if not coroutine.isyieldable() then
		error("thread is not yieldable", 0)
	end
	local Failure, Took = nil, 0
	if Handler then
		local Started = Now()
		Failure = Answer({ Service = Service, Method = Member, Name = Name, Key = Key, Scope = Scope })
		Took = Now() - Started
	end
	task.wait()
	if Failure then
		error(Failure, 0)
	end
	return Took
end

local function StoreAsked(Store, Member, Key)
	Asked("DataStoreService", Member, Store.Name, Key, Store.Scope)
end

local function MemoryAsked(Structure, Member, Key)
	return Asked("MemoryStoreService", Member, Structure.Name, Key)
end

local function IsEnum(Value, EnumName)
	return typeof(Value) == "EnumItem" and Value.EnumType == Enum[EnumName]
end

-- Data a store holds: a copy of Value and its length as JSON, or nil and the kind that cannot be stored.
--
-- Roblox converts the value first, as BindableEvent:Fire copies a table (lua/bindable.rs): each table walked on the Lua
-- stack, a table inside an array one slot above its parent, one inside a dictionary two, so a table that would sit above
-- slot 300 raises "Max lua stack size reached" (before a cycle through it is found) and a table inside itself "tables cannot
-- be cyclic", both without a position and before anything that cannot be stored is looked for, wherever it is in the value.
-- Height is the slot the outermost table sits at, which each call has of its own: 1 for SetAsync and AddAsync (an array
-- nested 300 deep is stored, a dictionary 150), 6 for an UpdateAsync transform's result (295 and 148), 4 for PublishAsync
-- (297 and 149). Measured in a 0.747 playing server (tools/parity/probes/table_depth.luau); metadata's are not measured
-- (taken as SetAsync's and UpdateAsync's values').
--
-- The conversion writes a table out each time it appears, its time growing with what it writes (the same server: SetAsync
-- of one table of 1,000 numbers held 8,000 times took 0.4 s), and a cycle after all of it still raises first. Data counts the
-- value's JSON length as it walks and stops copying once that passes what the store takes (the value cannot be stored, but
-- the walk goes on for the errors that win over its size), and ree stops the walk past its own guard on a copy
-- (COPY_VALUES): the store then raises its size error, as a value of that many parts is larger than any store takes.

local function JsonStringLength(Text)
	local _, Escaped = string.gsub(Text, '[%c"\\]', "")
	return #Text + 2 + Escaped
end

local STACK_LIMIT = 300

-- ree's guard on a copy (lua/bindable.rs COPY_VALUES): the values Data and Converted walk at most in one value, each array
-- slot and dictionary entry counted, a table each time it appears
local COPY_VALUES = 4194304
local PAST_GUARD = `ree: this copy would make more than {COPY_VALUES} values (a table is copied once for each place it appears)`

-- The conversion's errors in a table at Height that Data stopped short of (it ends at the first thing it cannot store),
-- walked as the conversion walks it: an array to its border, anything else by its pairs. Walk: Ancestors (the tables it is
-- inside of) and Count (values walked: past COPY_VALUES it stops, no error found)
local Converted
local function ConvertedItem(Item, Height, Walk)
	Walk.Count += 1
	if type(Item) ~= "table" or Walk.Count > COPY_VALUES then
		return
	elseif Height > STACK_LIMIT then
		error("Max lua stack size reached", 0)
	elseif Walk.Ancestors[Item] then
		error("tables cannot be cyclic", 0)
	end
	Converted(Item, Height, Walk)
end
function Converted(Value, Height, Walk)
	Walk.Ancestors[Value] = true
	local Length = rawlen(Value)
	if Length > 0 then
		for Index = 1, Length do
			ConvertedItem(rawget(Value, Index), Height + 1, Walk)
			if Walk.Count > COPY_VALUES then
				return
			end
		end
	else
		for _, Item in next, Value do
			ConvertedItem(Item, Height + 2, Walk)
			if Walk.Count > COPY_VALUES then
				return
			end
		end
	end
	Walk.Ancestors[Value] = nil
end

-- The copy of Value (nil once the value is longer than State.Limit), or nil and the kind that cannot be stored. State: Seen
-- (the tables Data is inside of), Size (the value's JSON length so far: each part counted as the walk reaches it, a separator
-- before each entry but the first, so it only grows and ends at the whole length), Limit, Count (values walked) and Past (the
-- walk passed COPY_VALUES and stopped)
local function Data(Value, State, Height)
	local Walked = State.Count + 1
	State.Count = Walked
	if Walked > COPY_VALUES then
		State.Past = true
		return nil
	end
	local Kind = type(Value)
	if Kind == "nil" then
		State.Size += 4
		return nil
	elseif Kind == "boolean" then
		State.Size += if Value then 4 else 5
		return Value
	elseif Kind == "number" then
		State.Size += #tostring(Value)
		return Value
	elseif Kind == "string" then
		if utf8.len(Value) == nil then
			return nil, "string"
		end
		State.Size += JsonStringLength(Value)
		return Value
	elseif Kind == "buffer" then
		local Length = buffer.len(Value)
		State.Size += 36 + math.ceil(Length / 3) * 4
		if State.Size > State.Limit then
			return nil
		end
		local Copy = buffer.create(Length)
		buffer.copy(Copy, 0, Value)
		return Copy
	elseif Kind ~= "table" then
		return nil, typeof(Value)
	end
	local Seen = State.Seen
	if Height > STACK_LIMIT then
		error("Max lua stack size reached", 0)
	elseif Seen[Value] then
		error("tables cannot be cyclic", 0)
	end
	Seen[Value] = true
	local Count, Length = 0, rawlen(Value)
	for _ in next, Value do
		Count += 1
	end
	local IsArray = Count > 0 and Count == Length
	if IsArray then
		for Index = 1, Length do
			if rawget(Value, Index) == nil then
				IsArray = false
				break
			end
		end
	end
	State.Size += 2
	local Copy = if State.Size > State.Limit then nil else {}
	if IsArray then
		for Index = 1, Length do
			if Index > 1 then
				State.Size += 1
			end
			local Item, Bad = Data(rawget(Value, Index), State, Height + 1)
			if Bad or State.Past then
				return nil, Bad
			elseif Copy then
				if State.Size > State.Limit then
					Copy = nil
				else
					Copy[Index] = Item
				end
			end
		end
	else
		local First = true
		for Key, Item in next, Value do
			if type(Key) ~= "string" then
				return nil, if type(Key) == "number" then "Array" else "Dictionary"
			elseif utf8.len(Key) == nil then
				return nil, "string"
			end
			-- (the key, its colon, and a separator before each entry but the first)
			State.Size += JsonStringLength(Key) + if First then 1 else 2
			First = false
			local Copied, Bad = Data(Item, State, Height + 2)
			if Bad or State.Past then
				return nil, Bad
			elseif Copy then
				if State.Size > State.Limit then
					Copy = nil
				else
					Copy[Key] = Copied
				end
			end
		end
	end
	Seen[Value] = nil
	return Copy
end

-- Data of a value whose outermost table sits at Height, for a store that takes at most Limit bytes (nil: no limit), the
-- conversion's errors anywhere in it raised first: its copy (nil when longer than Limit), its JSON length (math.huge past
-- ree's guard, larger than any store takes) and the kind that cannot be stored
local function Stored(Value, Height, Limit)
	local State = { Seen = {}, Size = 0, Limit = Limit or math.huge, Count = 0, Past = false }
	local Copy, Bad = Data(Value, State, Height)
	if Bad and type(Value) == "table" then
		Converted(Value, Height, { Ancestors = {}, Count = 0 })
	end
	if State.Past then
		return nil, math.huge, nil
	end
	return Copy, State.Size, Bad
end

local function Clone(Value)
	if type(Value) == "table" then
		local Copy = {}
		for Key, Item in next, Value do
			Copy[Key] = Clone(Item)
		end
		return Copy
	elseif type(Value) == "buffer" then
		local Copy = buffer.create(buffer.len(Value))
		buffer.copy(Copy, 0, Value)
		return Copy
	end
	return Value
end

-- DataStoreService

local MAX_VALUE = 4194304
local MAX_METADATA = 300
local MAX_NAME = 50

local Handles = setmetatable({}, { __mode = "k" })
local Infos = setmetatable({}, { __mode = "k" })
local OptionMetadata = setmetatable({}, { __mode = "k" })
local Serial = 0

local function Storable(Value, At, Height)
	local Copy, Size, Bad = Stored(Value, Height, MAX_VALUE)
	if Bad then
		Fail(`104: Cannot store {Bad} in data store. Data stores can only accept valid UTF-8 characters.`, At)
	elseif Size > MAX_VALUE then
		Fail("105: Serialized value exceeds 4MB limit.", At)
	end
	return Copy
end

local function CheckKey(Key, At)
	if type(Key) == "number" then
		Key = tostring(Key)
	end
	if Key == nil then
		Fail("Argument 1 missing or nil", At)
	elseif type(Key) ~= "string" then
		Fail(`Unable to cast {typeof(Key)} to string`, At)
	elseif #Key == 0 then
		Fail("101: Key name can't be empty.", At)
	elseif #Key > MAX_NAME then
		Fail("102: Key name exceeds the 50 character limit.", At)
	end
	return Key
end

local function CheckUserIds(UserIds, At)
	if UserIds == nil then
		return {}
	end
	if type(UserIds) ~= "table" then
		Fail("513: Attribute userId format is invalid.", At)
	end
	local Copy = {}
	for Index, UserId in UserIds do
		if type(Index) ~= "number" or type(UserId) ~= "number" then
			Fail("513: Attribute userId format is invalid.", At)
		end
		Copy[Index] = UserId
	end
	return Copy
end

local function CheckMetadata(Metadata, At, Height)
	if Metadata == nil then
		return {}
	end
	if type(Metadata) ~= "table" then
		Fail("513: Attribute metadata format is invalid.", At)
	end
	local Copy, Size, Bad = Stored(Metadata, Height, MAX_METADATA)
	if Bad or (next(Metadata) ~= nil and #Metadata > 0) then
		Fail("513: Attribute metadata format is invalid.", At)
	elseif Size > MAX_METADATA then
		Fail("511: Metadata attribute size exceeds 300 limit.", At)
	end
	return Copy
end

local function Handle(Self, Member, At)
	local Store = Handles[Self]
	if not Store then
		Fail(`Expected ':' not '.' calling member function {Member}`, At)
	end
	return Store
end

-- The data of a store services.luau made (its constructors are a client's and a server's alike): its keys, and the time its first
-- and its last write came (ListDataStoresAsync)
local StoreList = {}
R.StoreMade = function(Instance_, Kind, Name, Scope)
	local Store = { Kind = Kind, Name = Name, Scope = Scope, Keys = {}, Instance = Instance_ }
	Handles[Instance_] = Store
	table.insert(StoreList, Store)
	-- (the client profile's data: SeedStore, at the end)
	if R.SeedStore then
		R.SeedStore(Store)
	end
end

-- (an options object's metadata casts as a client's does, services.luau: "Unable to cast double to Dictionary", "Argument 1 missing
-- or nil"; a server then holds it to the stores' metadata limit; SetExperimentalFeatures is services.luau's: measured, a 0.747 server,
-- tools/parity/probes/engine_data_methods.luau)
for _, Class in { "DataStoreSetOptions", "DataStoreIncrementOptions" } do
	Method(Class, "SetMetadata", function(Self, ...)
		local Attributes = R.CastAll({ { "Dictionary" } }, ...)
		OptionMetadata[Self] = CheckMetadata(Attributes, true, 1)
	end)
	Method(Class, "GetMetadata", function(Self)
		return Clone(OptionMetadata[Self] or {})
	end)
end

local function MetadataOf(Options)
	if typeof(Options) == "Instance" and OptionMetadata[Options] then
		return Clone(OptionMetadata[Options])
	end
	return {}
end

local function Current(Record)
	local Last = Record and Record.Versions[#Record.Versions]
	if Last and not Last.Deleted then
		return Last
	end
	return nil
end

local function KeyInfo(Record, Version)
	local Info = Create("DataStoreKeyInfo")
	RawSet(Info, "CreatedTime", Record.Created, true)
	RawSet(Info, "UpdatedTime", Version.Created, true)
	RawSet(Info, "Version", Version.Version, true)
	Infos[Info] = Version
	return Info
end
Method("DataStoreKeyInfo", "GetMetadata", function(Self)
	local Version = Infos[Self]
	return Clone(if Version then Version.Metadata else {})
end)
Method("DataStoreKeyInfo", "GetUserIds", function(Self)
	local Version = Infos[Self]
	return Clone(if Version then Version.UserIds else {})
end)

-- OnUpdate's events, by store and key
local UpdateEvents = setmetatable({}, { __mode = "k" })

local function Write(Store, Key, Value, UserIds, Metadata, Deleted)
	local Millis = NowMillis()
	Store.Created = Store.Created or Millis
	Store.Updated = Millis
	local Events = UpdateEvents[Store]
	if Events and Events[Key] and not Deleted then
		-- (the key's OnUpdate callbacks get the new value as deferred handlers: the engine's own dispatch, which no script pays for)
		Mute(true)
		Events[Key]:Fire(Clone(Value))
		Mute(false)
	end
	local Record = Store.Keys[Key]
	if not Record or (Store.Kind == "Ordered" and Deleted) then
		Record = { Created = Millis, Versions = {} }
		Store.Keys[Key] = Record
	end
	Serial += 1
	local Version = {
		Version = string.format("%016X.%010d.%016X.01", Millis, Serial, Millis),
		Created = Millis,
		Value = Value,
		UserIds = UserIds or {},
		Metadata = Metadata or {},
		Deleted = Deleted == true,
	}
	if Store.Kind == "Ordered" then
		Record.Versions = { Version }
	else
		table.insert(Record.Versions, Version)
	end
	return Record, Version
end

local function OrderedValue(Value, At)
	if type(Value) ~= "number" then
		Fail(`104: Cannot store {typeof(Value)} in data store. Data stores can only accept valid UTF-8 characters.`, At)
	elseif Value % 1 ~= 0 then
		Fail("104: Cannot store double in data store. Data stores can only accept valid UTF-8 characters.", At)
	end
end

-- The transform function's results; it runs on a thread of its own so that a yield is refused
local function Transform(Function, Member, ...)
	local Thread = coroutine.create(Function)
	local Results = Pack(coroutine.resume(Thread, ...))
	if not Results[1] then
		error(Results[2], 0)
	end
	if coroutine.status(Thread) ~= "dead" then
		task.cancel(Thread)
		error(`{Member}: the transform function cannot yield`, 0)
	end
	return Pack(Unpack(Results, 2, Results.n))
end

Method("GlobalDataStore", "GetAsync", function(Self, Key, _Options)
	local Store = Handle(Self, "GetAsync", At)
	Key = CheckKey(Key, At)
	StoreAsked(Store, "GetAsync", Key)
	local Record = Store.Keys[Key]
	local Version = Current(Record)
	if not Version then
		return nil
	elseif Store.Kind == "Ordered" then
		return Clone(Version.Value)
	end
	return Clone(Version.Value), KeyInfo(Record, Version)
end)

Method("GlobalDataStore", "SetAsync", function(Self, Key, Value, UserIds, Options)
	local Store = Handle(Self, "SetAsync", At)
	Key = CheckKey(Key, At)
	if Value == nil then
		Fail("Argument 2 missing or nil", At)
	end
	if Store.Kind == "Ordered" then
		OrderedValue(Value, At)
	end
	local Copy = Storable(Value, At, 1)
	UserIds = CheckUserIds(UserIds, At)
	local Metadata = MetadataOf(Options)
	StoreAsked(Store, "SetAsync", Key)
	local _, Version = Write(Store, Key, Copy, UserIds, Metadata)
	if Store.Kind ~= "Ordered" then
		return Version.Version
	end
	return nil
end)

Method("GlobalDataStore", "UpdateAsync", function(Self, Key, Function)
	local Store = Handle(Self, "UpdateAsync", At)
	Key = CheckKey(Key, At)
	if type(Function) ~= "function" then
		Fail(if Function == nil then "Argument 2 missing or nil" else "Unable to cast value to function", At)
	end
	StoreAsked(Store, "UpdateAsync", Key)
	local Ordered = Store.Kind == "Ordered"
	local Record = Store.Keys[Key]
	local Version = Current(Record)
	local Old = if Version then Clone(Version.Value) else nil
	local Results = Transform(Function, "UpdateAsync", Old, if Version and not Ordered then KeyInfo(Record, Version) else nil)
	if Results[1] == nil then
		return nil
	end
	if Ordered then
		OrderedValue(Results[1], nil)
	end
	local Copy = Storable(Results[1], nil, 6)
	local UserIds = CheckUserIds(Results[2], nil)
	local Metadata = CheckMetadata(Results[3], nil, 6)
	local Written, New = Write(Store, Key, Copy, UserIds, Metadata)
	if Ordered then
		return Clone(Copy)
	end
	return Clone(Copy), KeyInfo(Written, New)
end)

Method("GlobalDataStore", "IncrementAsync", function(Self, Key, Delta, UserIds, Options)
	local Store = Handle(Self, "IncrementAsync", At)
	Key = CheckKey(Key, At)
	if Delta == nil then
		Delta = 1
	elseif type(Delta) ~= "number" then
		Fail("Unable to cast value to int", At)
	end
	Delta = if Delta < 0 then math.ceil(Delta) else math.floor(Delta)
	UserIds = CheckUserIds(UserIds, At)
	local Metadata = MetadataOf(Options)
	StoreAsked(Store, "IncrementAsync", Key)
	local Version = Current(Store.Keys[Key])
	local Old = if Version then Version.Value else 0
	if type(Old) ~= "number" or Old % 1 ~= 0 then
		error("IncrementAsync: the stored value is not an integer", 0)
	end
	Write(Store, Key, Old + Delta, UserIds, Metadata)
	return Old + Delta
end)

Method("GlobalDataStore", "RemoveAsync", function(Self, Key)
	local Store = Handle(Self, "RemoveAsync", At)
	Key = CheckKey(Key, At)
	StoreAsked(Store, "RemoveAsync", Key)
	local Record = Store.Keys[Key]
	local Version = Current(Record)
	if not Version then
		return nil
	elseif Store.Kind == "Ordered" then
		Store.Keys[Key] = nil
		return Clone(Version.Value)
	end
	Write(Store, Key, nil, Version.UserIds, Version.Metadata, true)
	return Clone(Version.Value), KeyInfo(Record, Version)
end)

-- OnUpdate (deprecated; Roblox's documentation): the callback runs with the key's new value each time a SetAsync, an UpdateAsync or an
-- IncrementAsync of this server writes it (there is no other server to poll), as a deferred handler; the RBXScriptConnection it
-- returns disconnects it. The key is checked as GetAsync checks one; a callback that is no function raises as UpdateAsync's does.
Method("GlobalDataStore", "OnUpdate", function(Self, Key, Callback)
	local Store = Handle(Self, "OnUpdate", At)
	Key = CheckKey(Key, At)
	if type(Callback) ~= "function" then
		Fail(if Callback == nil then "Argument 2 missing or nil" else "Unable to cast value to function", At)
	end
	local Events = UpdateEvents[Store]
	if not Events then
		Events = {}
		UpdateEvents[Store] = Events
	end
	local Event = Events[Key]
	if not Event then
		Event = Create("BindableEvent")
		Events[Key] = Event
	end
	return Event.Event:Connect(Callback)
end)

-- BatchGetAsync (Roblox's documentation): an OrderedDataStore's values of 1 to 100 keys in one request, a dictionary of each key that
-- holds a value to `{ value = <its value> }`, the others left out; the options are unused. A standard or the global data store
-- raises; the texts of its errors are ree's own, the documentation gives none.
local BATCH_KEYS = 100
Method("GlobalDataStore", "BatchGetAsync", function(Self, Keys, _Options)
	local Store = Handle(Self, "BatchGetAsync", At)
	Keys = R.CastAll({ { "Array" } }, Keys)
	if Store.Kind ~= "Ordered" then
		Fail("BatchGetAsync is currently only supported on OrderedDataStore", At)
	elseif #Keys == 0 then
		Fail("BatchGetAsync: the keys array must contain at least one key", At)
	elseif #Keys > BATCH_KEYS then
		Fail(`BatchGetAsync: the keys array may contain at most {BATCH_KEYS} keys`, At)
	end
	local Checked = {}
	for Index, Key in Keys do
		Checked[Index] = CheckKey(Key, At)
	end
	StoreAsked(Store, "BatchGetAsync")
	local Found = {}
	for _, Key in Checked do
		local Version = Current(Store.Keys[Key])
		if Version then
			Found[Key] = { value = Clone(Version.Value) }
		end
	end
	return Found
end)

local function CheckVersion(Version, At)
	if type(Version) ~= "string" or not string.match(Version, "^%x+%.%d+%.%x+%.%d+$") then
		Fail("The version is not valid.", At)
	end
end

Method("DataStore", "GetVersionAsync", function(Self, Key, Version)
	local Store = Handle(Self, "GetVersionAsync", At)
	Key = CheckKey(Key, At)
	CheckVersion(Version, At)
	StoreAsked(Store, "GetVersionAsync", Key)
	local Record = Store.Keys[Key]
	for _, Entry in if Record then Record.Versions else {} do
		if Entry.Version == Version and not Entry.Deleted then
			return Clone(Entry.Value), KeyInfo(Record, Entry)
		end
	end
	return nil
end)

Method("DataStore", "GetVersionAtTimeAsync", function(Self, Key, Timestamp)
	local Store = Handle(Self, "GetVersionAtTimeAsync", At)
	Key = CheckKey(Key, At)
	if type(Timestamp) ~= "number" or Timestamp < 0 or Timestamp > NowMillis() + 600000 then
		Fail("Timestamp must be positive and not more than ten minutes in the future.", At)
	end
	StoreAsked(Store, "GetVersionAtTimeAsync", Key)
	local Record = Store.Keys[Key]
	local Found
	for _, Entry in if Record then Record.Versions else {} do
		if Entry.Created <= Timestamp then
			Found = Entry
		end
	end
	if not Found or Found.Deleted then
		return nil
	end
	return Clone(Found.Value), KeyInfo(Record, Found)
end)

Method("DataStore", "RemoveVersionAsync", function(Self, Key, Version)
	local Store = Handle(Self, "RemoveVersionAsync", At)
	Key = CheckKey(Key, At)
	CheckVersion(Version, At)
	StoreAsked(Store, "RemoveVersionAsync", Key)
	local Record = Store.Keys[Key]
	for Index, Entry in if Record then Record.Versions else {} do
		if Entry.Version == Version then
			table.remove(Record.Versions, Index)
			break
		end
	end
end)

-- Pages: the items cut into pages up front; IsFinished on the last. Advance: the request AdvanceToNextPageAsync makes
local PageLists = setmetatable({}, { __mode = "k" })

local function NewPages(Class, Items, PageSize, Advance, Cursor)
	local Pages = Create(Class)
	local List = {}
	for Index = 1, #Items, PageSize do
		table.insert(List, table.move(Items, Index, math.min(Index + PageSize - 1, #Items), 1, {}))
	end
	if #List == 0 then
		List[1] = {}
	end
	PageLists[Pages] = { List = List, Index = 1, Cursor = Cursor, Advance = Advance }
	RawSet(Pages, "IsFinished", #List <= 1, true)
	if Cursor then
		RawSet(Pages, "Cursor", Cursor(2, List) or "", true)
	end
	return Pages
end

local function PageCopy(Page)
	local Copy = {}
	for Index, Item in Page do
		Copy[Index] = if type(Item) == "table" then Clone(Item) else Item
	end
	return Copy
end

for _, Class in { "DataStorePages", "DataStoreVersionPages", "DataStoreKeyPages", "MemoryStoreHashMapPages", "DataStoreListingPages" } do
	Method(Class, "GetCurrentPage", function(Self)
		local Pages = PageLists[Self]
		return if Pages then PageCopy(Pages.List[Pages.Index]) else {}
	end)
	Method(Class, "AdvanceToNextPageAsync", function(Self)
		local Pages = PageLists[Self]
		if not Pages or Pages.Index >= #Pages.List then
			Raise("No pages to advance to.")
		end
		Pages.Advance("AdvanceToNextPageAsync")
		Pages.Index += 1
		RawSet(Self, "IsFinished", Pages.Index >= #Pages.List, true)
		if Pages.Cursor then
			RawSet(Self, "Cursor", Pages.Cursor(Pages.Index + 1, Pages.List) or "", true)
		end
	end)
end

local function PageSize(Size, Default, Maximum)
	if type(Size) ~= "number" or Size <= 0 then
		return Default
	end
	return math.min(math.floor(Size), Maximum)
end

Method("DataStore", "ListVersionsAsync", function(Self, Key, Direction, MinDate, MaxDate, Size)
	local Store = Handle(Self, "ListVersionsAsync", At)
	Key = CheckKey(Key, At)
	if Direction ~= nil and not IsEnum(Direction, "SortDirection") then
		Fail("Unable to cast value to Enum.SortDirection", At)
	end
	StoreAsked(Store, "ListVersionsAsync", Key)
	local Items = {}
	local Record = Store.Keys[Key]
	for _, Entry in if Record then Record.Versions else {} do
		local After = type(MinDate) ~= "number" or MinDate <= 0 or Entry.Created >= MinDate
		local Before = type(MaxDate) ~= "number" or MaxDate <= 0 or Entry.Created <= MaxDate
		if After and Before then
			local Info = Create("DataStoreObjectVersionInfo")
			RawSet(Info, "CreatedTime", Entry.Created, true)
			RawSet(Info, "IsDeleted", Entry.Deleted, true)
			RawSet(Info, "Version", Entry.Version, true)
			table.insert(Items, Info)
		end
	end
	if Direction == Enum.SortDirection.Descending then
		local Reversed = {}
		for Index = #Items, 1, -1 do
			table.insert(Reversed, Items[Index])
		end
		Items = Reversed
	end
	return NewPages("DataStoreVersionPages", Items, PageSize(Size, 1024, 1024), function(Member)
		StoreAsked(Store, Member, Key)
	end)
end)

Method("DataStore", "ListKeysAsync", function(Self, Prefix, Size, Cursor, ExcludeDeleted)
	local Store = Handle(Self, "ListKeysAsync", At)
	Prefix = if Prefix == nil then "" else tostring(Prefix)
	Cursor = if type(Cursor) == "string" then Cursor else ""
	StoreAsked(Store, "ListKeysAsync")
	local Names = {}
	for Name, Record in Store.Keys do
		local Deleted = Current(Record) == nil
		if string.sub(Name, 1, #Prefix) == Prefix and Name >= Cursor and not (Deleted and ExcludeDeleted) then
			table.insert(Names, Name)
		end
	end
	table.sort(Names)
	local Items = {}
	for _, Name in Names do
		local Entry = Create("DataStoreKey")
		RawSet(Entry, "KeyName", Name, true)
		table.insert(Items, Entry)
	end
	return NewPages("DataStoreKeyPages", Items, PageSize(Size, 50, 1024), function(Member)
		StoreAsked(Store, Member)
	end, function(Index, List)
		local Page = List[Index]
		return Page and Page[1] and Page[1].KeyName
	end)
end)

-- ListDataStoresAsync (Roblox's documentation): the experience's data stores that hold a key, by name (a name's scopes once), whose
-- name starts with the prefix, from the cursor on, 32 a page when the page size is 0 (no largest size is documented): a
-- DataStoreListingPages of DataStoreInfo (DataStoreName, CreatedTime and UpdatedTime: its first and its last write, in milliseconds),
-- its Cursor the next page's first name. The arguments cast as a client's methods cast them.
Method("DataStoreService", "ListDataStoresAsync", function(_, ...)
	local Prefix, Size, Cursor = R.CastAll({ { "string", "" }, { "int", 0 }, { "string", "" } }, ...)
	Asked("DataStoreService", "ListDataStoresAsync")
	local Named = {}
	for _, Store in StoreList do
		local Holds = false
		for _, Record in Store.Keys do
			if Current(Record) then
				Holds = true
				break
			end
		end
		if Store.Kind == "Standard" and Holds and string.sub(Store.Name, 1, #Prefix) == Prefix and Store.Name >= Cursor then
			local Entry = Named[Store.Name]
			if not Entry then
				Named[Store.Name] = { Created = Store.Created, Updated = Store.Updated }
			else
				Entry.Created = math.min(Entry.Created, Store.Created)
				Entry.Updated = math.max(Entry.Updated, Store.Updated)
			end
		end
	end
	local Names = {}
	for Name in Named do
		table.insert(Names, Name)
	end
	table.sort(Names)
	local Items = {}
	for _, Name in Names do
		local Info = Create("DataStoreInfo")
		RawSet(Info, "DataStoreName", Name, true)
		RawSet(Info, "CreatedTime", Named[Name].Created, true)
		RawSet(Info, "UpdatedTime", Named[Name].Updated, true)
		table.insert(Items, Info)
	end
	return NewPages("DataStoreListingPages", Items, if Size > 0 then Size else 32, function(Member)
		Asked("DataStoreService", Member)
	end, function(Index, List)
		local Page = List[Index]
		return Page and Page[1] and Page[1].DataStoreName
	end)
end)

Method("OrderedDataStore", "GetSortedAsync", function(Self, Ascending, Size, MinValue, MaxValue)
	local Store = Handle(Self, "GetSortedAsync", At)
	if type(Size) ~= "number" or Size < 1 or Size > 100 then
		Fail("106: PageSize must be within a predefined range.", At)
	elseif MinValue ~= nil and (type(MinValue) ~= "number" or MinValue % 1 ~= 0) then
		Fail("106: MinValue must be an integer.", At)
	elseif MaxValue ~= nil and (type(MaxValue) ~= "number" or MaxValue % 1 ~= 0) then
		Fail("106: MaxValue must be an integer.", At)
	elseif MinValue ~= nil and MaxValue ~= nil and MaxValue < MinValue then
		Fail("107: MaxValue must be greater than or equal to MinValue.", At)
	end
	StoreAsked(Store, "GetSortedAsync")
	local Items = {}
	for Key, Record in Store.Keys do
		local Version = Current(Record)
		if Version and (MinValue == nil or Version.Value >= MinValue) and (MaxValue == nil or Version.Value <= MaxValue) then
			table.insert(Items, { key = Key, value = Version.Value })
		end
	end
	table.sort(Items, function(A, B)
		if A.value ~= B.value then
			return if Ascending then A.value < B.value else A.value > B.value
		end
		return A.key < B.key
	end)
	return NewPages("DataStorePages", Items, math.floor(Size), function(Member)
		StoreAsked(Store, Member)
	end)
end)

-- MemoryStoreService: sorted maps, hash maps and queues by name; items expire on the run's clock

local MAX_EXPIRATION = 3888000
local MAX_ITEM = 32 * 1024
local MemoryStores = { SortedMap = {}, HashMap = {}, Queue = {} }
local MemoryHandles = setmetatable({}, { __mode = "k" })

local function MemoryFail(Code, Message, At)
	Fail(`Code: {Code}, Error: {Message}`, At)
end

local function MemoryKey(Key, At)
	if type(Key) ~= "string" or #Key == 0 or #Key > 128 then
		MemoryFail("InvalidRequest", "The key must be a string of 1 to 128 characters.", At)
	end
	return Key
end

local function MemoryValue(Value, At, Height)
	local Copy, Size, Bad = Stored(Value, Height, MAX_ITEM)
	if Bad or Value == nil then
		MemoryFail("InvalidRequest", "Unable to convert value to json.", At)
	elseif Size > MAX_ITEM then
		MemoryFail("ItemValueSizeTooLarge", "Value size exceeds limit (32 KB).", At)
	end
	return Copy
end

local function Expiration(Seconds, At)
	if type(Seconds) ~= "number" or Seconds < 0 or Seconds > MAX_EXPIRATION then
		MemoryFail("InvalidExpirationTime", "The field 'expiration' time must be between 0 and 3,888,000.", At)
	end
	return Now() + Seconds
end

local function SortKey(Key, At)
	if Key ~= nil and type(Key) ~= "number" and type(Key) ~= "string" then
		MemoryFail("InvalidRequest", "Unable to convert sortKey to a valid number or string.", At)
	end
	return Key
end

local function Count(Value, At)
	if type(Value) ~= "number" or Value < 1 or Value > 200 or Value % 1 ~= 0 then
		MemoryFail("InvalidRequest", "The count must be an integer from 1 to 200.", At)
	end
	return Value
end

local function Live(Items, Key)
	local Item = Items[Key]
	if Item and Item.Expires <= Now() then
		Items[Key] = nil
		return nil
	end
	return Item
end

-- A structure by its name, which takes any value as its text, as a data store's name does (services.luau StoreText), and its
-- instance (services.luau MemoryInstance)
local function Memory(Kind, Class, Name, At, Extra)
	Name = R.StoreText(Name, 1)
	local Structure = MemoryStores[Kind][Name]
	if not Structure then
		Structure = { Name = Name, Items = {}, Serial = 0, Reads = {} }
		MemoryStores[Kind][Name] = Structure
		-- (and here: SeedMemory)
		if R.SeedMemory then
			R.SeedMemory(Kind, Name, Structure)
		end
	end
	local Instance_, Made = R.MemoryInstance(Class, Name, Extra)
	if Made then
		MemoryHandles[Instance_] = { Structure = Structure, Extra = Extra }
	end
	return Instance_
end

local function MemoryHandle(Self, Member, At)
	local Found = MemoryHandles[Self]
	if not Found then
		Fail(`Expected ':' not '.' calling member function {Member}`, At)
	end
	return Found.Structure, Found.Extra
end

Method("MemoryStoreService", "GetSortedMap", function(_, Name)
	return Memory("SortedMap", "MemoryStoreSortedMap", Name, true)
end)
Method("MemoryStoreService", "GetHashMap", function(_, Name)
	return Memory("HashMap", "MemoryStoreHashMap", Name, true)
end)
Method("MemoryStoreService", "GetQueue", function(_, Name, ...)
	local Timeout = R.CastAll({ { "int", 30 } }, ...)
	return Memory("Queue", "MemoryStoreQueue", Name, true, Timeout)
end)

-- Sorted map order (Roblox's documentation): numeric sort keys, then string sort keys, then items without
-- one; equal sort keys by key. A bound without a key sorts before (lower) or after (upper) every key of its
-- sort key, and one without a sort key stands among the items that have none.
local function Rank(Sort)
	return if type(Sort) == "number" then 0 elseif type(Sort) == "string" then 1 else 2
end

local function Compare(SortA, KeyA, SortB, KeyB)
	local RankA, RankB = Rank(SortA), Rank(SortB)
	if RankA ~= RankB then
		return if RankA < RankB then -1 else 1
	elseif RankA < 2 and SortA ~= SortB then
		return if SortA < SortB then -1 else 1
	elseif KeyA == KeyB then
		return 0
	end
	return if KeyA < KeyB then -1 else 1
end

local function Bound(Value, Upper, At)
	if Value == nil then
		return nil
	elseif type(Value) ~= "table" or (Value.key ~= nil and type(Value.key) ~= "string") then
		MemoryFail("InvalidRequest", "A bound must be a table with a key and/or sortKey.", At)
	end
	SortKey(Value.sortKey, At)
	return { Sort = Value.sortKey, Key = if Value.key ~= nil then Value.key elseif Upper then false else nil }
end

local function OrderOf(Item, Key, Bound_)
	local KeyB = Bound_.Key
	if KeyB == nil or KeyB == false then
		local Order = Compare(Item.Sort, Key, Bound_.Sort, Key)
		if Order ~= 0 then
			return Order
		end
		return if KeyB == false then -1 else 1
	end
	return Compare(Item.Sort, Key, Bound_.Sort, KeyB)
end

Method("MemoryStoreSortedMap", "SetAsync", function(Self, Key, Value, Seconds, Sort)
	local Map = MemoryHandle(Self, "SetAsync", At)
	Key = MemoryKey(Key, At)
	local Copy = MemoryValue(Value, At, 1)
	local Expires = Expiration(Seconds, At)
	Sort = SortKey(Sort, At)
	Expires += MemoryAsked(Map, "SetAsync", Key)
	local Existed = Live(Map.Items, Key) ~= nil
	Map.Items[Key] = { Value = Copy, Sort = Sort, Expires = Expires }
	return Existed
end)
Method("MemoryStoreSortedMap", "GetAsync", function(Self, Key)
	local Map = MemoryHandle(Self, "GetAsync", At)
	Key = MemoryKey(Key, At)
	MemoryAsked(Map, "GetAsync", Key)
	local Item = Live(Map.Items, Key)
	if not Item then
		return nil
	end
	return Clone(Item.Value), Item.Sort
end)
Method("MemoryStoreSortedMap", "RemoveAsync", function(Self, Key)
	local Map = MemoryHandle(Self, "RemoveAsync", At)
	Key = MemoryKey(Key, At)
	MemoryAsked(Map, "RemoveAsync", Key)
	Map.Items[Key] = nil
end)
Method("MemoryStoreSortedMap", "UpdateAsync", function(Self, Key, Function, Seconds)
	local Map = MemoryHandle(Self, "UpdateAsync", At)
	Key = MemoryKey(Key, At)
	if type(Function) ~= "function" then
		Fail("Argument 2 missing or nil", At)
	end
	local Expires = Expiration(Seconds, At)
	Expires += MemoryAsked(Map, "UpdateAsync", Key)
	local Item = Live(Map.Items, Key)
	local Results = Transform(Function, "UpdateAsync", if Item then Clone(Item.Value) else nil, if Item then Item.Sort else nil)
	if Results[1] == nil then
		return nil
	end
	local Copy = MemoryValue(Results[1], nil, 6)
	local Sort = SortKey(Results[2], nil)
	Map.Items[Key] = { Value = Copy, Sort = Sort, Expires = Expires }
	return Clone(Copy), Sort
end)
Method("MemoryStoreSortedMap", "GetRangeAsync", function(Self, Direction, Limit, Lower, Upper)
	local Map = MemoryHandle(Self, "GetRangeAsync", At)
	if not IsEnum(Direction, "SortDirection") then
		Fail(if Direction == nil then "Argument 1 missing or nil" else "Unable to cast value to Enum.SortDirection", At)
	end
	Limit = Count(Limit, At)
	Lower = Bound(Lower, false, At)
	Upper = Bound(Upper, true, At)
	MemoryAsked(Map, "GetRangeAsync")
	local Keys = {}
	for Key in Map.Items do
		local Item = Live(Map.Items, Key)
		if Item and (not Lower or OrderOf(Item, Key, Lower) > 0) and (not Upper or OrderOf(Item, Key, Upper) < 0) then
			table.insert(Keys, Key)
		end
	end
	table.sort(Keys, function(A, B)
		return Compare(Map.Items[A].Sort, A, Map.Items[B].Sort, B) < 0
	end)
	local Items = {}
	local Descending = Direction == Enum.SortDirection.Descending
	for Index = 1, math.min(Limit, #Keys) do
		local Key = Keys[if Descending then #Keys + 1 - Index else Index]
		local Item = Map.Items[Key]
		table.insert(Items, { key = Key, value = Clone(Item.Value), sortKey = Item.Sort })
	end
	return Items
end)
Method("MemoryStoreSortedMap", "GetSizeAsync", function(Self)
	local Map = MemoryHandle(Self, "GetSizeAsync", true)
	MemoryAsked(Map, "GetSizeAsync")
	local Size = 0
	for Key in Map.Items do
		if Live(Map.Items, Key) then
			Size += 1
		end
	end
	return Size
end)

Method("MemoryStoreHashMap", "SetAsync", function(Self, Key, Value, Seconds)
	local Map = MemoryHandle(Self, "SetAsync", At)
	Key = MemoryKey(Key, At)
	local Copy = MemoryValue(Value, At, 1)
	local Expires = Expiration(Seconds, At)
	Expires += MemoryAsked(Map, "SetAsync", Key)
	Map.Items[Key] = { Value = Copy, Expires = Expires }
	return true
end)
Method("MemoryStoreHashMap", "GetAsync", function(Self, Key)
	local Map = MemoryHandle(Self, "GetAsync", At)
	Key = MemoryKey(Key, At)
	MemoryAsked(Map, "GetAsync", Key)
	local Item = Live(Map.Items, Key)
	return if Item then Clone(Item.Value) else nil
end)
Method("MemoryStoreHashMap", "RemoveAsync", function(Self, Key)
	local Map = MemoryHandle(Self, "RemoveAsync", At)
	Key = MemoryKey(Key, At)
	MemoryAsked(Map, "RemoveAsync", Key)
	Map.Items[Key] = nil
end)
Method("MemoryStoreHashMap", "UpdateAsync", function(Self, Key, Function, Seconds)
	local Map = MemoryHandle(Self, "UpdateAsync", At)
	Key = MemoryKey(Key, At)
	if type(Function) ~= "function" then
		Fail("Argument 2 missing or nil", At)
	end
	local Expires = Expiration(Seconds, At)
	Expires += MemoryAsked(Map, "UpdateAsync", Key)
	local Item = Live(Map.Items, Key)
	local Results = Transform(Function, "UpdateAsync", if Item then Clone(Item.Value) else nil)
	if Results[1] == nil then
		return nil
	end
	local Copy = MemoryValue(Results[1], nil, 6)
	Map.Items[Key] = { Value = Copy, Expires = Expires }
	return Clone(Copy)
end)
Method("MemoryStoreHashMap", "ListItemsAsync", function(Self, Limit)
	local Map = MemoryHandle(Self, "ListItemsAsync", At)
	Limit = Count(Limit, At)
	MemoryAsked(Map, "ListItemsAsync")
	local Keys = {}
	for Key in Map.Items do
		if Live(Map.Items, Key) then
			table.insert(Keys, Key)
		end
	end
	table.sort(Keys)
	local Items = {}
	for _, Key in Keys do
		table.insert(Items, { key = Key, value = Clone(Map.Items[Key].Value) })
	end
	return NewPages("MemoryStoreHashMapPages", Items, Limit, function(Member)
		MemoryAsked(Map, Member)
	end)
end)

-- Queues: higher priority first, then in the order added; a read hides its items for the queue's
-- invisibility timeout until RemoveAsync takes them; ReadAsync tries again every 2 s while it waits
local function Visible(Queue, Now_)
	local Found = {}
	for Index = #Queue.Items, 1, -1 do
		if Queue.Items[Index].Expires <= Now_ then
			table.remove(Queue.Items, Index)
		end
	end
	for _, Item in Queue.Items do
		if Item.Hidden <= Now_ then
			table.insert(Found, Item)
		end
	end
	table.sort(Found, function(A, B)
		if A.Priority ~= B.Priority then
			return A.Priority > B.Priority
		end
		return A.Serial < B.Serial
	end)
	return Found
end

Method("MemoryStoreQueue", "AddAsync", function(Self, Value, Seconds, Priority)
	local Queue = MemoryHandle(Self, "AddAsync", At)
	local Copy = MemoryValue(Value, At, 1)
	local Expires = Expiration(Seconds, At)
	if Priority ~= nil and type(Priority) ~= "number" then
		Fail("Unable to cast value to double", At)
	end
	Expires += MemoryAsked(Queue, "AddAsync")
	Queue.Serial += 1
	table.insert(Queue.Items, { Value = Copy, Expires = Expires, Priority = Priority or 0, Serial = Queue.Serial, Hidden = 0 })
end)
Method("MemoryStoreQueue", "ReadAsync", function(Self, Limit, AllOrNothing, WaitTimeout)
	local Queue, Invisibility = MemoryHandle(Self, "ReadAsync", At)
	Limit = Count(Limit, At)
	WaitTimeout = if type(WaitTimeout) == "number" then WaitTimeout else -1
	local Started = Now()
	MemoryAsked(Queue, "ReadAsync")
	while true do
		local Found = Visible(Queue, Now())
		if #Found >= Limit or (#Found > 0 and not AllOrNothing) then
			local Values, Taken = {}, {}
			for Index = 1, math.min(Limit, #Found) do
				local Item = Found[Index]
				Item.Hidden = Now() + Invisibility
				table.insert(Taken, Item)
				table.insert(Values, Clone(Item.Value))
			end
			Queue.Serial += 1
			local Id = string.format("%016X", Queue.Serial)
			Queue.Reads[Id] = Taken
			return Values, Id
		elseif WaitTimeout >= 0 and Now() - Started >= WaitTimeout then
			return {}, nil
		end
		task.wait(if WaitTimeout >= 0 then math.min(2, math.max(WaitTimeout - (Now() - Started), 0)) else 2)
	end
end)
Method("MemoryStoreQueue", "RemoveAsync", function(Self, Id)
	local Queue = MemoryHandle(Self, "RemoveAsync", At)
	if type(Id) ~= "string" then
		Fail("Argument 1 missing or nil", At)
	end
	MemoryAsked(Queue, "RemoveAsync")
	local Taken = Queue.Reads[Id]
	Queue.Reads[Id] = nil
	for _, Item in Taken or {} do
		local Index = table.find(Queue.Items, Item)
		if Index then
			table.remove(Queue.Items, Index)
		end
	end
end)
Method("MemoryStoreQueue", "GetSizeAsync", function(Self, ExcludeInvisible)
	local Queue = MemoryHandle(Self, "GetSizeAsync", true)
	MemoryAsked(Queue, "GetSizeAsync")
	local Now_ = Now()
	local Visible_ = Visible(Queue, Now_)
	return if ExcludeInvisible then #Visible_ else #Queue.Items
end)

-- MessagingService: a topic is a BindableEvent of its own; PublishAsync delivers a copy of the message
-- ({Data, Sent}) to this server's subscribers (the only server there is) a frame after it is called

local Topics = {}
-- (a message of at most 1 kB: Roblox's documentation)
local MAX_MESSAGE = 1024

local function Topic(Name, At)
	if type(Name) ~= "string" then
		Fail(if Name == nil then "Argument 1 missing or nil" else `Unable to cast {typeof(Name)} to string`, At)
	elseif #Name == 0 or #Name > 80 then
		Fail("The topic name must be 1 to 80 characters long.", At)
	end
	return Name
end

Method("MessagingService", "SubscribeAsync", function(_, Name, Callback)
	Name = Topic(Name, At)
	if type(Callback) ~= "function" then
		Fail("Argument 2 missing or nil", At)
	end
	Asked("MessagingService", "SubscribeAsync", Name)
	local Event = Topics[Name]
	if not Event then
		Event = Create("BindableEvent")
		Topics[Name] = Event
	end
	return Event.Event:Connect(Callback)
end)
Method("MessagingService", "PublishAsync", function(_, Name, Message)
	Name = Topic(Name, At)
	local Copy, Size, Bad = Stored(Message, 4, MAX_MESSAGE)
	if Bad then
		Fail(`PublishAsync: cannot send {Bad}`, At)
	elseif Size > MAX_MESSAGE then
		Fail("PublishAsync: the message is larger than 1 kB", At)
	end
	Asked("MessagingService", "PublishAsync", Name)
	local Event = Topics[Name]
	if Event then
		Event:Fire({ Data = Copy, Sent = Now() })
	end
end)

-- TeleportService, the server's side: TeleportAsync, ReserveServer and ReserveServerAsync, the arguments cast as services.luau casts
-- them. The checks, the refusals and what a failed request does are measured in a 0.747 playing server whose session reaches no
-- network (tools/parity/probes/teleport_calls.luau, teleport_requests.luau, loopback/teleport_failed.luau); a request that succeeds
-- is never seen there, so its answers are Roblox's documentation's.
--
-- TeleportAsync checks its options ("Can only specify one of ..."), the place ("Invalid placeId."), the list ("Invalid list of players
-- for teleport." when empty, "Invalid player for teleport. The invalid instance name is Folder." for its first instance that is no
-- Player, then a nil in it). Each player may be asked for five times, a request counting once for each time the list names the
-- player, the count starting over five seconds after the last answer; a list whose every player has used them up, or has a request
-- under way, raises "All players in teleport request are already in progress or throttled.", and any other list is asked for whole.
-- A request that fails raises its error when it comes back; when the options name a reserved server by its access code or id, each
-- listed player still in the game fires OnTeleport (Failed, the place, "") first, on its client too, and TeleportService fires
-- TeleportInitFailed (Failure, the error, the place, the options themselves). A thread that cannot yield raises "thread is not
-- yieldable", its request made all the same. With no handler to answer it (Context.OnRequest) a call reports itself not emulated once
-- its arguments are checked.
--
-- A request that succeeds returns a TeleportAsyncResult when the options name a private server (its PrivateServerId, and its access
-- code for an access code or a new reserved server), else nothing; the players stay until the harness lets them go (Context.Leave).

local TELEPORT_REQUESTS = 5
local TELEPORT_REQUESTS_RESET = 5
local TeleportCounts = setmetatable({}, { __mode = "k" })
local ReservedServers, ReservedCount = {}, 0

-- A new reserved server's access code and private server id (opaque to a script; the run's own, counted)
local function NewReservedServer()
	ReservedCount += 1
	local Code, Id = `reserved-server-{ReservedCount}`, string.format("00000000-0000-4000-8000-%012x", ReservedCount)
	ReservedServers[Code] = Id
	return Code, Id
end

local function TeleportRefused(Text)
	R.Charge(R.Cost.TeleportRefusedServer)
	error(Text, 0)
end

-- The options' private server fields that are set, by name
local PRIVATE_SERVER_FIELDS = { "ReservedServerId", "VipServerId", "ReservedServerAccessCode", "ServerInstanceId" }
local function Destination(Options)
	if typeof(Options) ~= "Instance" or not Options:IsA("TeleportOptions") then
		return {}, 0
	end
	local Set, Count = {}, 0
	for _, Field in PRIVATE_SERVER_FIELDS do
		local Value = R.RawGet(Options, Field)
		if Value ~= "" then
			Set[Field] = Value
			Count += 1
		end
	end
	if R.RawGet(Options, "ShouldReserveServer") then
		Set.ShouldReserveServer = true
		Count += 1
	end
	return Set, Count
end

local function TeleportResult(Set)
	local Id, Code = Set.ReservedServerId or Set.VipServerId, Set.ReservedServerAccessCode
	if Code then
		Id = ReservedServers[Code]
		if not Id then
			ReservedCount += 1
			Id = string.format("00000000-0000-4000-8000-%012x", ReservedCount)
			ReservedServers[Code] = Id
		end
	elseif Set.ShouldReserveServer then
		Code, Id = NewReservedServer()
	end
	if not Id then
		return nil
	end
	local Result = Create("TeleportAsyncResult")
	RawSet(Result, "PrivateServerId", Id, true)
	RawSet(Result, "ReservedServerAccessCode", Code or "", true)
	return Result
end

-- Whether a request of a player is under way (one whose caller was cancelled is over: it never comes back)
local function UnderWay(Asks)
	for Thread in Asks.Pending do
		if coroutine.status(Thread) ~= "dead" then
			return true
		end
		Asks.Pending[Thread] = nil
		Asks.Ended = Now()
	end
	return false
end

-- The request of a checked call: what comes back
local function Teleported(Self, PlaceId, List, Options, Set)
	local Caller = coroutine.running()
	for _, Player in List do
		TeleportCounts[Player].Count += 1
		TeleportCounts[Player].Pending[Caller] = true
	end
	local Failure = Answer({ Service = "TeleportService", Method = "TeleportAsync", PlaceId = PlaceId, Players = table.clone(List), Options = Options })
	task.wait()
	for _, Player in List do
		TeleportCounts[Player].Pending[Caller] = nil
		TeleportCounts[Player].Ended = Now()
	end
	if not Failure then
		return TeleportResult(Set)
	end
	if Set.ReservedServerAccessCode or Set.ReservedServerId then
		for _, Player in List do
			if Player.Parent == Players then
				R.FireEvent(Player, "OnTeleport", Enum.TeleportState.Failed, PlaceId, "")
				R.FireOnClient(Player, "OnTeleport", Enum.TeleportState.Failed, PlaceId, "")
				R.FireEvent(Self, "TeleportInitFailed", Player, Enum.TeleportResult.Failure, Failure, PlaceId, Options)
			end
		end
	end
	error(Failure, 0)
end

Method("TeleportService", "TeleportAsync", function(Self, ...)
	local PlaceId, Given, Options = R.TeleportArguments(...)
	local Set, Count = Destination(Options)
	if Count > 1 then
		TeleportRefused("Can only specify one of ReservedServerId, VipServerId, ReservedServerAccessCode, ShouldReserveServer, or ServerInstanceId.")
	elseif PlaceId <= 0 then
		TeleportRefused("Invalid placeId.")
	elseif rawlen(Given) == 0 then
		TeleportRefused("Invalid list of players for teleport.")
	end
	local List, Hole = {}, false
	for Index = 1, rawlen(Given) do
		local Item = rawget(Given, Index)
		if Item == nil then
			Hole = true
		elseif not Item:IsA("Player") then
			TeleportRefused(`Invalid player for teleport. The invalid instance name is {Item.Name}.`)
		else
			table.insert(List, Item)
		end
	end
	if Hole then
		TeleportRefused("TeleportPartyAsync error: A supplied instance is null.")
	elseif not Handler then
		if not coroutine.isyieldable() then
			error("thread is not yieldable", 0)
		end
		Missing("TeleportService", "TeleportAsync")
		return nil
	end
	local Free = false
	for _, Player in List do
		local Asks = TeleportCounts[Player]
		if not Asks then
			Asks = { Count = 0, Ended = 0, Pending = {} }
			TeleportCounts[Player] = Asks
		end
		local Busy = UnderWay(Asks)
		if not Busy and Now() - Asks.Ended >= TELEPORT_REQUESTS_RESET then
			Asks.Count = 0
		end
		Free = Free or (not Busy and Asks.Count < TELEPORT_REQUESTS)
	end
	if not Free then
		R.Charge(R.Cost.TeleportThrottled)
		error("All players in teleport request are already in progress or throttled.", 0)
	end
	R.Charge(R.Cost.TeleportAsked)
	if not coroutine.isyieldable() then
		task.spawn(pcall, Teleported, Self, PlaceId, List, Options, Set)
		error("thread is not yieldable", 0)
	end
	return Teleported(Self, PlaceId, List, Options, Set)
end)

for _, Name in { "ReserveServer", "ReserveServerAsync" } do
	Method("TeleportService", Name, function(_, ...)
		local PlaceId = R.PlaceArgument(...)
		if not coroutine.isyieldable() then
			error("thread is not yieldable", 0)
		elseif not Handler then
			Missing("TeleportService", Name)
			return nil
		end
		R.Charge(R.Cost.ReserveAsked)
		local Failure = Answer({ Service = "TeleportService", Method = Name, PlaceId = PlaceId })
		task.wait()
		if Failure then
			error(Failure, 0)
		end
		return NewReservedServer()
	end)
end

-- Player:Kick: the player stays about a second, until the server's timer closes its connection, then leaves (PlayerRemoving, its character's removal) as the engine's own step that no script pays for (services/players.rs kick: 62 frames at 60 Hz, as a 0.747 server whose client ran in a process of its own)

Method("Player", "Kick", function(Self, Message)
	if Message ~= nil and type(Message) ~= "string" then
		Raise(`Unable to cast {typeof(Message)} to string`)
	end
	-- (a second Kick before it leaves changes nothing; a player out of Players is not kicked)
	if Self.Parent == Players then
		R.Kick(Self)
	end
	-- (nothing fires at the call: Parent, Character and GetPlayers stay as they were until the leave)
end)

-- Player:GetJoinData: the join data a harness gave the player (Context.SetJoinData, through R.SetJoinData)
-- before it joined, as a teleport would have carried it (TeleportData, Members, SourcePlaceId, ...). Kept
-- as a copy of JSON-like data, as a teleport serialises it, and every call returns a fresh copy; a player
-- given none gets an empty table.

local JoinData = setmetatable({}, { __mode = "k" })

Method("Player", "GetJoinData", function(Self)
	local Given = JoinData[Self]
	return if Given then Clone(Given) else {}
end)

R.SetJoinData = function(Player, Given)
	if typeof(Player) ~= "Instance" or not Player:IsA("Player") then
		error("SetJoinData: a Player expected", 2)
	end
	if Given == nil then
		JoinData[Player] = nil
		return
	end
	local Copy, Size, Bad = Stored(Given, 1)
	if Size == math.huge then
		error(`SetJoinData: {PAST_GUARD}`, 2)
	elseif type(Copy) ~= "table" or Bad then
		error(`SetJoinData: join data is a table of JSON-like data{if Bad then ` (not {Bad})` else ""}`, 2)
	end
	JoinData[Player] = Copy
end

-- HttpService's requests (GetAsync, PostAsync, RequestAsync): none leaves a run (services/mod.rs), a harness's handler answers
-- them. With HttpEnabled off a request is refused before it is asked. The handler gets Request (Url, HttpMethod, Headers, Body;
-- PostAsync's content type as its Content-Type header unless the headers give one) and answers nil (the request fails as with no
-- handler, as a host that does not resolve), a string (the error the request fails with, after its frame) or the response:
-- { StatusCode = 200, Body = "", Headers = {}, StatusMessage = the code's reason }. GetAsync and PostAsync return its Body when the
-- code is 2xx and raise `HTTP <code> (<message>)` otherwise, as Roblox's do; RequestAsync returns { Success, StatusCode,
-- StatusMessage, Headers, Body }. A response that is not one is the harness's error (the Output), and the request fails as with
-- no handler.
--
-- Secrets (lua/secret.rs), measured on a live server, 0.750.0.7502040: the three requests take one as a header's value and as the
-- Url, and the handler gets them as they were given (Context.RevealSecret reads what would be sent). Before anything is asked or
-- yields, a request that holds one raises, without a position: for a missing Url "Invalid request options, Url is empty"
-- (GetAsync's and PostAsync's "Argument 1 missing or nil"), for a Url that is no string or Secret "Invalid URL type, URL should be
-- a string or secret.", for RequestAsync's Secret Body "Invalid request options, Body should be a string", and for a URL whose host
-- a Secret's domain does not take "This secret cannot be used for a specified domain". A request that holds none is checked as
-- before. PostAsync's data is a string parameter, so a Secret there is its tostring, and no domain is checked for it (a POST of
-- one to a host its domain refuses got the host's answer).

local REASONS = {
	[200] = "OK", [201] = "Created", [202] = "Accepted", [204] = "No Content", [301] = "Moved Permanently", [302] = "Found",
	[304] = "Not Modified", [400] = "Bad Request", [401] = "Unauthorized", [403] = "Forbidden", [404] = "Not Found",
	[405] = "Method Not Allowed", [409] = "Conflict", [422] = "Unprocessable Entity", [429] = "Too Many Requests",
	[500] = "Internal Server Error", [502] = "Bad Gateway", [503] = "Service Unavailable", [504] = "Gateway Timeout",
}
local CONTENT_TYPES = {
	ApplicationJson = "application/json", ApplicationXml = "application/xml", ApplicationUrlEncoded = "application/x-www-form-urlencoded",
	TextPlain = "text/plain", TextXml = "text/xml",
}

-- Headers a script gave, copied ({} for none)
local function HeadersOf(Given)
	local Copy = {}
	if type(Given) == "table" then
		for Key, Value in Given do
			Copy[Key] = Value
		end
	end
	return Copy
end

-- The response the handler gives Request, checked: an error string, or a table of StatusCode, StatusMessage, Headers and Body
local function HttpAsked(Self, Request)
	if R.RawGet(Self, "HttpEnabled") ~= true then
		error("Http requests are not enabled. Enable via game settings", 0)
	end
	local Refusal = R.SecretRefusal(Request.Url, Request.Headers, Request.Body)
	if Refusal then
		error(if Request.Url == nil and Request.Method ~= "RequestAsync" then "Argument 1 missing or nil" else Refusal, 0)
	end
	local Response
	if Handler then
		if not coroutine.isyieldable() then
			error("thread is not yieldable", 0)
		end
		Request.Service = "HttpService"
		Response = Answer(Request, true)
		if type(Response) == "table" then
			local Code = if Response.StatusCode == nil then 200 else Response.StatusCode
			local Headers = if Response.Headers == nil then {} else Response.Headers
			local Bad = if type(Code) ~= "number" or Code % 1 ~= 0 or Code < 100 or Code > 599 then "StatusCode, a whole number from 100 to 599"
				elseif Response.Body ~= nil and type(Response.Body) ~= "string" then "Body, a string"
				elseif Response.StatusMessage ~= nil and type(Response.StatusMessage) ~= "string" then "StatusMessage, a string"
				elseif type(Headers) ~= "table" then "Headers, a table of strings"
				else nil
			if not Bad then
				for Key, Value in Headers do
					if type(Key) ~= "string" or type(Value) ~= "string" then
						Bad = "Headers, a table of strings"
						break
					end
				end
			end
			if Bad then
				task.spawn(error, `Context.OnRequest: an HTTP response's {Bad}`, 0)
				Response = nil
			else
				Response = {
					StatusCode = Code,
					StatusMessage = Response.StatusMessage or REASONS[Code] or "",
					Headers = HeadersOf(Headers),
					Body = Response.Body or "",
				}
			end
		end
	end
	if Response == nil then
		error("HttpError: DnsResolve", 0)
	end
	task.wait()
	if type(Response) == "string" then
		error(Response, 0)
	end
	return Response
end

-- A response's Body, or for a code that is not 2xx the error GetAsync and PostAsync raise
local function HttpBody(Response)
	if Response.StatusCode < 200 or Response.StatusCode > 299 then
		error(`HTTP {Response.StatusCode} ({Response.StatusMessage})`, 0)
	end
	return Response.Body
end

Method("HttpService", "GetAsync", function(Self, Url, _NoCache, Headers)
	return HttpBody(HttpAsked(Self, { Method = "GetAsync", Url = Url, HttpMethod = "GET", Headers = HeadersOf(Headers) }))
end)

Method("HttpService", "PostAsync", function(Self, Url, Data, ContentType, _Compress, Headers)
	if typeof(Data) == "Secret" then
		Data = tostring(Data)
	end
	local Given = HeadersOf(Headers)
	local Named = false
	for Key in Given do
		Named = Named or (type(Key) == "string" and string.lower(Key) == "content-type")
	end
	if not Named then
		Given["Content-Type"] = CONTENT_TYPES[if typeof(ContentType) == "EnumItem" then ContentType.Name else "ApplicationJson"] or "application/json"
	end
	return HttpBody(HttpAsked(Self, { Method = "PostAsync", Url = Url, HttpMethod = "POST", Headers = Given, Body = Data }))
end)

Method("HttpService", "RequestAsync", function(Self, Options)
	local Given = if type(Options) == "table" then Options else {}
	local Response = HttpAsked(Self, {
		Method = "RequestAsync",
		Url = Given.Url,
		HttpMethod = if type(Given.Method) == "string" then string.upper(Given.Method) else "GET",
		Headers = HeadersOf(Given.Headers),
		Body = Given.Body,
	})
	Response.Success = Response.StatusCode >= 200 and Response.StatusCode <= 299
	return Response
end)

-- HttpService:GetSecret: the secrets are the ones the harness made with Context.Secret, and each call returns a new Secret, as two
-- calls on a live server returned two that were not rawequal (0.750.0.7502040). A name it has none of (names are case-sensitive)
-- raises what the server raised, without a position. Its argument is checked as a client checks it (lua/arguments.rs
-- CHECKED_EMULATED).
Method("HttpService", "GetSecret", function(_, Name)
	local Found = R.NamedSecret(Name)
	if Found == nil then
		error("Can't find secret with given key", 0)
	end
	return Found
end)

-- InsertService:LoadAsset: the asset as the asset worker downloads it, in a Model, or the failure of a server
-- that cannot reach the web (R.LoadedAsset at the end of this file). Not emulating it returned nil, which no
-- Roblox call returns, so callers that pcall it read the nil as an asset.

Method("InsertService", "LoadAsset", function(_, AssetId)
	-- (its argument is checked as a client checks it before this runs: lua/arguments.rs CHECKED_STAND_INS)
	return R.LoadedAsset("asset", AssetId)
	--
	--
	--
end)

-- InsertService:LoadAssetVersion and AssetService:LoadAssetAsync load the same way: a caller that retries a
-- failed load (a live server's asset bundle loader) yields between tries as it does on Roblox, instead of
-- failing at once and retrying in the same frame until the C stack runs out; a version loads the manifest
-- line that names it as its AssetVersionId.

Method("InsertService", "LoadAssetVersion", function(_, AssetVersionId)
	-- (checked as LoadAsset's)
	return R.LoadedAsset("version", AssetVersionId)
	--
	--
	--
end)

Method("AssetService", "LoadAssetAsync", function(_, AssetId)
	-- (checked as LoadAsset's)
	return R.LoadedAsset("asset", AssetId)
	--
	--
	--
end)

-- Remotes, the server's side: no client runs here, so FireClient and FireAllClients (to players) send nothing and InvokeClient waits
-- until the player leaves, then raises, each reporting itself (Output missing); the client-only calls raise as Roblox's do.

local function IsPlayer(Value)
	return typeof(Value) == "Instance" and Value:IsA("Player")
end

for _, Class in { "RemoteEvent", "UnreliableRemoteEvent" } do
	Method(Class, "FireClient", function(Self, ...)
		local Player = ... R.Sendable(select("#", ...) + 1, select(2, ...)) if select("#", ...) == 0 then error("Argument 1 missing or nil", 0) end R.ObjectCast(Player) if Self.Parent and not IsPlayer(Player) then -- (the arguments, the player's cast (argument_checks_emulated.luau); a parentless remote checks nothing more: remote_call_order.luau)
			error("FireClient: player argument must be a Player object", 0)
		end
		if Self.Parent then Missing(Class, "FireClient") end
	end)
	Method(Class, "FireAllClients", function(Self, ...) R.Sendable(select("#", ...) + 1, ...) if Self.Parent and #R.Children(Players) > 0 then Missing(Class, "FireAllClients") end end) -- (with no player, it reaches no one, as in a client)
	Method(Class, "FireServer", function(Self, ...)
		R.Sendable(select("#", ...) + 1, ...) if Self.Parent then error("FireServer can only be called from the client", 0) end
	end)
end
Method("RemoteFunction", "InvokeServer", function(Self, ...)
	R.Sendable(select("#", ...) + 1, ...) if Self.Parent then error("InvokeServer can only be called from the client", 0) end if not coroutine.isyieldable() then error("thread is not yieldable", 0) end return coroutine.yield() -- (the arguments, the side, then the refusal; a parentless one waits: remote_call_order.luau)
end)
Method("RemoteFunction", "InvokeClient", function(Self, Player, ...)
	R.Sendable(select("#", ...) + 2, ...) if Player == nil then error("Argument 1 missing or nil", 0) elseif R.ObjectCast(Player) or not IsPlayer(Player) then -- (the arguments, the player, then the refusal: remote_call_order.luau, argument_checks_emulated.luau)
		error("Argument 1 is invalid: expected 'Player' instance type", 0)
	end
	if not coroutine.isyieldable() then error("thread is not yieldable", 0) end if not Self.Parent then return coroutine.yield() end if Player.Parent == Players then Missing("RemoteFunction", "InvokeClient")
		local Thread = coroutine.running()
		local Connection
		Connection = Players.PlayerRemoving:Connect(function(Leaving)
			if Leaving == Player then
				Connection:Disconnect()
				task.spawn(Thread)
			end
		end)
		coroutine.yield()
	end
	error(`Player {Player.Name} disconnected during remote call to {Self:GetFullName()}`, 0)
end)

-- The client profile's data (client_profile.rs, R.Profile.data): what a data store or a memory store structure holds when
-- the run starts, as if written before it: a version each with no user ids or metadata; memory items at the longest
-- expiration, a queue's at priority 0 in their order. Only a run whose profile has data sets these (R.StoreMade and Memory
-- call them where they make a store), so every other run's stores start empty as before. A harness may change the data while
-- the run goes on (Context.SetClientProfile, R.DataChanged): what a patch names is written at once to the stores a script has
-- got, as the profile then has it (a key it no longer has is removed, a queue's items are its list's); a store no script got
-- yet starts with the profile's data as it is then.
local function ProfileData()
	return R.Profile and R.Profile.data or {}
end

-- A data store's keys and a memory store structure's items in Data, a profile's data section or a patch's (nil: none)
local function StoreData(Data, Store)
	if Store.Kind == "Global" then
		return Data.globalDataStore
	end
	local Named = if Store.Kind == "Ordered" then Data.orderedDataStores else Data.dataStores
	local Scopes = Named and Named[Store.Name]
	return Scopes and Scopes[Store.Scope]
end
local MEMORY_SECTIONS = { HashMap = "hashMaps", SortedMap = "sortedMaps", Queue = "queues" }
local function MemoryData(Data, Kind, Name)
	local Named = Data.memoryStores and Data.memoryStores[MEMORY_SECTIONS[Kind]]
	return Named and Named[Name]
end

-- (a seed's keys in order: the versions they get are numbered in it)
local function SortedKeys(Map)
	local Keys = {}
	for Key in Map do
		table.insert(Keys, Key)
	end
	table.sort(Keys)
	return Keys
end

local function SeedItem(Kind, Structure, Key, Entry)
	local Expires = Now() + MAX_EXPIRATION
	if Kind == "Queue" then
		Structure.Serial += 1
		table.insert(Structure.Items, { Value = Clone(Entry), Expires = Expires, Priority = 0, Serial = Structure.Serial, Hidden = 0 })
	elseif Entry == nil then
		Structure.Items[Key] = nil
	else
		Structure.Items[Key] = if Kind == "SortedMap" then { Value = Clone(Entry.value), Sort = Entry.sortKey, Expires = Expires } else { Value = Clone(Entry), Expires = Expires }
	end
end

local function SeedStores()
	R.SeedStore = function(Store)
		local Seeded = StoreData(ProfileData(), Store) or {}
		for _, Key in SortedKeys(Seeded) do
			Write(Store, Key, Clone(Seeded[Key]))
		end
	end
	R.SeedMemory = function(Kind, Name, Structure)
		local Seeded = MemoryData(ProfileData(), Kind, Name) or {}
		for _, Key in if Kind == "Queue" then Seeded else SortedKeys(Seeded) do
			SeedItem(Kind, Structure, Key, if Kind == "Queue" then Key else Seeded[Key])
		end
	end
end
if R.Profile and R.Profile.data then
	SeedStores()
end

R.DataChanged = function(Patch)
	SeedStores()
	local Data = ProfileData()
	for _, Store in StoreList do
		local Held = StoreData(Data, Store) or {}
		for _, Key in SortedKeys(StoreData(Patch, Store) or {}) do
			if Held[Key] ~= nil then
				Write(Store, Key, Clone(Held[Key]))
			elseif Current(Store.Keys[Key]) and Store.Kind == "Ordered" then
				Store.Keys[Key] = nil
			elseif Current(Store.Keys[Key]) then
				Write(Store, Key, nil, nil, nil, true)
			end
		end
	end
	for Kind, Structures in MemoryStores do
		for Name, Structure in Structures do
			local Changed, Held = MemoryData(Patch, Kind, Name), MemoryData(Data, Kind, Name) or {}
			if Changed and Kind == "Queue" then
				table.clear(Structure.Items)
				for _, Entry in Held do
					SeedItem(Kind, Structure, nil, Entry)
				end
			elseif Changed then
				for Key in Changed do
					SeedItem(Kind, Structure, Key, Held[Key])
				end
			end
		end
	end
end

-- Context.OnRequest's handler, set by the harness in the Studio VM (`--identity 4`, lua/vms.rs), for a request of the game's code:
-- it runs in its own VM at its identity (the context of the thread that set it), on a thread of its own, and the request waits
-- for it to end (resumed at the next deferred point, as a BindableFunction's caller is); what it returns or raises is answered as
-- a handler on the requesting thread's is. (A cancel of the requesting thread leaves it running.) The handler's run answers its
-- request as it ends, whoever resumed it last: the scheduler, or the harness's own coroutine.resume, as a handler on the requesting
-- thread does at identity 2 (`Waiting`: a run that yielded, by its thread, to what answers its request; weak, so a run nothing
-- resumes again goes with its thread).
local RunRequest, Waiting = nil, setmetatable({}, { __mode = "k" })
R.AnswerIn = function(Registrar, Handler, Request)
	local Done, Ok, Failure = R.RunAs(Registrar, RunRequest, Handler, Request)
	if Done then return Ok, Failure end
	local Caller, Answered, Answer = coroutine.running(), false, nil
	Waiting[Ok] = function(Ended, Failed) Answered, Answer, Failure = true, Ended, Failed; R.Defer(Caller) end
	repeat coroutine.yield() until Answered
	return Answer, Failure
end
RunRequest = ({ function(Handler, Request)
	local Ok, Failure = xpcall(Handler, debug.traceback, Request)
	local Answer = Waiting[coroutine.running()]
	if Answer then
		Waiting[coroutine.running()] = nil
		return Answer(Ok, Failure)
	end
	return Ok, Failure
end })[1]

-- Characters: Player:LoadCharacter and its family, and the loads the engine makes itself (Players.CharacterAutoLoads: a joining
-- player's at its third frame, a dead one's after RespawnTime: services/players.rs). Measured in roblox-sim 0.747 sessions of a
-- server and a client (tools/parity/probes/loopback/character_load.luau, character_spawn.luau, character_placement.luau,
-- character_join.luau; docs/engine.md "Characters"):
--
-- - What loads: a copy of StarterPlayer's StarterCharacter (a Model) when there is one; else the default rig of the game's avatar
--   type (StarterPlayer.GameSettingsAvatar): R6's Parts and Motor6Ds, as Roblox's documentation has them, with the attachments,
--   the head's mesh and face and the Humanoid's Status a server gives them; R15's default body as a server builds it without the
--   avatar's appearance (rigs.luau R15_BODY, measured: character_r15.luau; its joints Motor6Ds in a place with
--   StarterPlayer.AvatarJointUpgrade off: character_r15_motors.luau), also when the appearance is asked for, as the avatar's own
--   body, accessories and clothing are its assets (reported: Output `missing`). The copy is named
--   after the player, not archivable, its Humanoid's DisplayName the player's; a default rig's Humanoid takes StarterPlayer's
--   StarterHumanoid's values (its Health too) when there is one. Then copies of StarterCharacterScripts' children in their order,
--   then the default Health Script and Animate LocalScript unless a copy has that name (an Animate copy gets its
--   ScaleDampeningPercent, and on R15 its mood, added), and an Animator under the Humanoid when it has none.
-- - Where: the player's RespawnLocation when it is an enabled SpawnLocation in the Workspace the player may use (a Neutral one,
--   or its team's colour), else one of those it may use picked at random, else (0, 100, 0); on a spawn a random point of its top a
--   stud in from the edges, or its centre when that top is small for the copy's box (Place); the character turned to the spawn's
--   heading, its pivot as high above the point as it was above its lowest point, plus 0.01. A spawn with a Duration gives the
--   character a ForceField for that long. A server's first load makes its SpawnerService (services/players.rs make_spawner).
-- - When: a load that takes the avatar's appearance (Player.CanLoadCharacterAppearance on, no StarterCharacter) waits for it on
--   R15, 11 frames for LoadCharacter and LoadCharacterBlocking and 29 for LoadCharacterAsync (10 to 12 and 27 to 30 measured:
--   Roblox's web), 1 for a description's, 36 for a join's (JOIN_APPEARANCE); then it spawns, CharacterAppearanceLoaded among its
--   events. On R6 it spawns at once and the appearance's event comes 11 frames later. Without the appearance nothing waits and that
--   event never fires. The spawn's events are services/players.rs load_character's.
-- - The price: the caller pays Cost.CharacterLoadBase and Cost.CharacterLoadPart for each part of the copy, or the default R15
--   rig's Cost.CharacterLoadR15, at the call; the loads the engine makes itself cost no script anything.
do
	local StarterPlayer = game:GetService("StarterPlayer")
	local RunService = game:GetService("RunService")
	-- (the spawn's random picks: a xorshift of its own, so neither math.random's stream nor a Random object a harness reseeds moves)
	local SpawnSeed = 0x2545F491
	local function Draw()
		SpawnSeed = bit32.bxor(SpawnSeed, bit32.lshift(SpawnSeed, 13))
		SpawnSeed = bit32.bxor(SpawnSeed, bit32.rshift(SpawnSeed, 17))
		SpawnSeed = bit32.bxor(SpawnSeed, bit32.lshift(SpawnSeed, 5))
		return SpawnSeed / 4294967296
	end
	local Charge, Cost, RawGet = R.Charge, R.Cost, R.RawGet
	-- (a joining player's load waits longer for the avatar's appearance than a later LoadCharacter: CharacterAdded 35 to 43 frames
	-- after PlayerAdded in four joins of two sim sessions, 53 to 59 in earlier ones, against 2 to 4 without the appearance; Roblox's web)
	local JOIN_APPEARANCE = 36

	local function Make(Class, Name, Parent, Values)
		local X = Create(Class)
		X.Name = Name
		if Values then
			for Key, Value in Values do
				X[Key] = Value
			end
		end
		if Parent then
			R.SetParent(X, Parent)
		end
		return X
	end
	-- What the default Health script does (ree's own Luau; measured: a Humanoid below MaxHealth gains 1 % of MaxHealth for each
	-- second its one-second waits take, 40 to 41.0166 after 61 frames, until it is full, and waits for a change of Health then)
	local HEALTH = [[
local Humanoid = script.Parent:WaitForChild("Humanoid")
while true do
	while Humanoid.Health < Humanoid.MaxHealth do
		local Elapsed = task.wait(1)
		local Health = Humanoid.Health
		if Health > 0 and Health < Humanoid.MaxHealth then
			Humanoid.Health = math.min(Health + Elapsed * 0.01 * Humanoid.MaxHealth, Humanoid.MaxHealth)
		end
	end
	Humanoid.HealthChanged:Wait()
end
]]

	local function Usable(Player, Spawn)
		return Spawn ~= nil and Spawn:IsA("SpawnLocation") and Spawn.Enabled and Spawn:IsDescendantOf(workspace)
			and (Spawn.Neutral or (not Player.Neutral and Spawn.TeamColor == Player.TeamColor))
	end
	local function SpawnOf(Player)
		if Usable(Player, Player.RespawnLocation) then
			return Player.RespawnLocation
		end
		local Found = {}
		for _, Spawn in R.SpawnLocations() do
			if Usable(Player, Spawn) then
				table.insert(Found, Spawn)
			end
		end
		return if #Found == 0 then nil else Found[math.min(#Found, 1 + math.floor(Draw() * #Found))]
	end
	-- Where the character goes (measured: character_spawn.luau, character_placement.luau; two sim sessions alike, 0.747). The copy's box
	-- across the world's axes as it was made, before any turn: its lowest point, how far its pivot is above that, its width (X) and
	-- height (Y), every part of it (loose ones, ones that cannot collide). A spawn whose top, a stud in from each edge, holds at least
	-- twice the box's width times its height ((X - 2)(Z - 2) >= 2 * width * height, a side under 2 holding nothing) gives a random
	-- point of that inset top; else its centre, the base the spawn's centre's height. The model is turned to the spawn's heading about
	-- its pivot (its own turn replaced, a tilt too), then put so its pivot is that far above the base plus 0.01, in float32 steps
	-- (f32(f32(base + 0.01) + height)): a tilted copy lands as high as its tilt made it. On the centre it is then lifted until no part
	-- that can collide is in the spawn, as Model:MoveTo lifts a model (a client lands a few float steps higher: 12.500008 for 12.5, the
	-- steps depending on where the copy was made: not followed). With no spawn the base is (0, 100, 0). `Height`: the default R15's
	-- measured height of its pivot above its lowest point (R15_HEIGHT).
	local function PivotParts(Model, Parts, Target, From)
		R.PivotBegin(Model, From)
		R.BeginMoves()
		for _, Part in Parts do
			Part.CFrame = R.PivotPlace(Model, Part, Target, From, RawGet(Part, "CFrame"))
		end
		R.EndMoves()
		R.PivotDone(Model, Target)
	end
	-- (a value as float32 holds it)
	local function F32(Value)
		return Vector3.new(Value, 0, 0).X
	end
	-- The default R15 body's pivot above its lowest point when a server places it: 1.3e-5 above what its parts' boxes say (ree's
	-- 2.999998), the root so at every height measured (spawns at 0, 10, 50, 100 and 500, none, the centre and a random point: one
	-- float32 fits all six); a copy of that body as a StarterCharacter lands by its boxes. Every part of the body a server places is
	-- also turned about 1e-7 (not followed).
	local R15_HEIGHT = 3.0000112056732178
	local function Place(Model, Spawn, Height, DirectPartsOnly)
		local Base, Heading, Centred, Top = Vector3.new(0, 100, 0), CFrame.identity, false, 0
		local Pivot = Model:GetPivot()
		if Spawn then
			local Look = Spawn.CFrame.LookVector
			if math.abs(Look.X) + math.abs(Look.Z) > 1e-6 then
				Heading = CFrame.lookAt(Vector3.zero, Vector3.new(Look.X, 0, Look.Z))
			end
		end
		local Turned = CFrame.new(Pivot.Position) * Heading
		-- (the box as the copy was made; native DOM walk avoids Luau CFrame/Vector3 allocations)
		local Bottom, Upper, Left, Right, Parts, DescCount = R.PlaceBox(Model, DirectPartsOnly == true)
		local PivotCharge
		if DirectPartsOnly then
			local Moved = #Parts
			local Others = DescCount - Moved
			PivotCharge = Cost.PivotBase + Moved * Cost.PivotLoose + Others * Cost.PivotDescendant
			PivotParts(Model, Parts, Turned, Pivot)
			Charge(PivotCharge)
		else
			Model:PivotTo(Turned)
		end
		if Bottom == math.huge then
			return
		end
		if Spawn then
			local Size, Frame = Spawn.Size, Spawn.CFrame
			Top = Frame.Position.Y + Size.Y / 2
			if math.max(Size.X - 2, 0) * math.max(Size.Z - 2, 0) >= 2 * (Right - Left) * (Upper - Bottom) then
				local Offset = Frame:VectorToWorldSpace(Vector3.new((Draw() * 2 - 1) * (Size.X / 2 - 1), 0, (Draw() * 2 - 1) * (Size.Z / 2 - 1)))
				Base = Frame.Position + Vector3.new(Offset.X, Size.Y / 2, Offset.Z)
			else
				Base, Centred = Frame.Position, true
			end
		end
		local Above = Height or Pivot.Y - Bottom
		Pivot = Model:GetPivot()
		local Y = F32(Base.Y + 0.01) + Above
		if Centred then
			local Lowest = R.PlaceLowest(Model, DirectPartsOnly == true)
			-- (how far the turned copy's lowest part that can collide is below its pivot)
			Lowest = Y + Lowest - Pivot.Y
			if Lowest < Top then
				Y += Top - Lowest
			end
		end
		local Final = Pivot.Rotation + Vector3.new(Base.X, Y, Base.Z)
		if DirectPartsOnly then
			PivotParts(Model, Parts, Final, Pivot)
			Charge(PivotCharge)
		else
			Model:PivotTo(Final)
		end
	end

	-- Whole frames: each wait resumes in the next one
	local function Frames(Count)
		for _ = 1, Count do
			task.wait()
		end
	end

	-- A load (Kind: "LoadCharacter", "LoadCharacterAsync", a description's, or the engine's own: "join" for a joining player's, "auto"
	-- for a dead one's)
	local function Load(Player, Kind, Description)
		local Engines = Kind == "auto" or Kind == "join"
		local Rigs = R.Rigs()
		local Players_ = Player.Parent
		if Players_ == nil or not Players_:IsA("Players") then
			return
		end
		local Template = StarterPlayer:FindFirstChild("StarterCharacter")
		if Template and not Template:IsA("Model") then
			Template = nil
		end
		local R6, LoadAppearance = R.StarterAvatarSettings()
		-- (the engine's own load gives way to a character a script sets meanwhile)
		local Held = Player.Character
		local Appearance = Template == nil and (Description ~= nil or (Player.CanLoadCharacterAppearance and LoadAppearance))
		local Model, Humanoid if R.Strict and Appearance and R6 and not Engines then Missing("Player", "LoadCharacter (the avatar's appearance: its body parts, accessories and clothing)") end -- (--unemulated error: before the load waits)
		Mute(true)
		if Template then
			Model = Template:Clone()
			Humanoid = Model and Model:FindFirstChildOfClass("Humanoid")
		elseif R6 then
			Model, Humanoid = Rigs.R6()
		else
			Model, Humanoid = Rigs.R15()
		end
		local Parts = 0
		if Model and not Engines then
			if Template then
				Parts = R.PartCount(Model)
			elseif R6 then
				Parts = 7
			end
		end
		Mute(false)
		if Model == nil then
			return
		end
		if not Engines then
			Charge(if Template == nil and not R6 then Cost.CharacterLoadR15 else Cost.CharacterLoadBase + Parts * Cost.CharacterLoadPart)
		end
		if Appearance and not R6 then
			local Waits = R.AppearanceWait(Player, Kind, Description, JOIN_APPEARANCE) if Engines then Frames(Waits - 1) R.WaitFrameStart() else Frames(Waits) end
			if Player.Parent ~= Players_ or (Engines and Player.Character ~= Held) then
				return
			end
		end
		Mute(true)
		-- (an R15 avatar is the web's, else the client's stand-in: R.AppearanceOf; an R6 avatar's own body, accessories and clothing
		-- are its assets, reported, and its body the default one)
		if Appearance and Template == nil and R6 then
			(if Engines then R.Note else Missing)("Player", "LoadCharacter (the avatar's appearance: its body parts, accessories and clothing)")
		end
		Model.Name = Player.Name
		Model.Archivable = false
		local Avatar = if Appearance then Description or R.AppearanceOf(Player, R6) else nil
		local UsedStarterHumanoid = false
		if Humanoid then
			local Starter = Template == nil and StarterPlayer:FindFirstChild("StarterHumanoid")
			if Starter and Starter:IsA("Humanoid") then
				UsedStarterHumanoid = true
				-- (its own values, an Animator and then the rig's Status in it)
				local Kept = Humanoid
				Humanoid = Starter:Clone()
				Humanoid.Name = "Humanoid"
				Humanoid.RigType, Humanoid.HipHeight = Kept.RigType, Kept.HipHeight
				if Humanoid:FindFirstChildOfClass("Animator") == nil then
					Make("Animator", "Animator", Humanoid)
				end
				for _, Child in Kept:GetChildren() do
					if not Child:IsA("Animator") then
						R.SetParent(Child, Humanoid)
					end
				end
				R.SetParent(Humanoid, Model)
				Kept:Destroy()
			end
			Humanoid.DisplayName = Player.DisplayName
			if (Template ~= nil or UsedStarterHumanoid) and Humanoid:FindFirstChildOfClass("Animator") == nil then
				Make("Animator", "Animator", Humanoid)
			end
		end
		local Scripts = StarterPlayer:FindFirstChildOfClass("StarterCharacterScripts")
		local Own = {}
		local OwnCount = 0
		if Scripts then
			for _, Child in Scripts:GetChildren() do
				local Copy = Child:Clone()
				if Copy then
					Own[Copy.Name] = Copy
					OwnCount += 1
					R.SetParent(Copy, Model)
				end
			end
		end
		if Own.Health == nil then
			local Health = Make("Script", "Health", nil)
			RawSet(Health, "Source", HEALTH, true)
			R.SetParent(Health, Model)
		end
		-- (the Animate's values are its Humanoid's rig's: a StarterCharacter's R6 Humanoid gets R6's in an R15 game)
		local Rigged6 = if Humanoid then Humanoid.RigType == Enum.HumanoidRigType.R6 else R6
		if Own.Animate then
			local Animate = Own.Animate
			if not Rigged6 then
				Make("StringValue", "mood", Animate)
			end
			Make("NumberValue", "ScaleDampeningPercent", Animate, { Value = 1 })
		else
			R.SetParent(Rigs.Animate(Rigged6), Model)
		end
		if Avatar and not R6 then
			Rigs.Dress(Model, Humanoid, Avatar, false)
		end
		local Spawn = SpawnOf(Player)
		Place(Model, Spawn, if Template == nil and not R6 then R15_HEIGHT else nil, Template == nil and not UsedStarterHumanoid and OwnCount == 0 and Description == nil)
		if Spawn and Spawn.Duration > 0 then
			local Field = Make("ForceField", "ForceField", Model)
			local Duration = Spawn.Duration
			task.delay(Duration, function()
				Mute(true)
				if Field.Parent then
					Field:Destroy()
				end
				Mute(false)
			end)
		end
		R.SpawnCharacter(Player, Model, Avatar ~= nil and not R6)
		Mute(false)
		if Avatar and R6 then
			-- (an R6 rig's appearance comes after its spawn)
			task.delay(11 / 60, function()
				if Player.Character == Model then
					Mute(true)
					Rigs.Dress(Model, Humanoid, Avatar, true)
					Mute(false)
					R.FireEvent(Player, "CharacterAppearanceLoaded", Model)
				end
			end)
		end
	end

	local function Description(Value)
		if Value == nil then
			error("Argument 1 missing or nil", 0)
		elseif typeof(Value) ~= "Instance" then
			error("Unable to cast value to Object", 0)
		elseif not Value:IsA("HumanoidDescription") then
			error("Argument 1 is invalid: expected 'HumanoidDescription' instance type", 0)
		end
		return Value
	end
	for _, Name in { "LoadCharacter", "LoadCharacterAsync" } do
		Method("Player", Name, function(Self)
			Load(Self, Name)
		end)
	end
	-- (code holding LocalUser, the command bar's identity 4 and up: a load as LoadCharacter's, its wait for the appearance too, any
	-- arguments passed over; measured, a 0.747 server at identity 4, two sessions; a game script lacks the capability: the guard's text,
	-- lua/capabilities.rs EMULATED)
	Method("Player", "LoadCharacterBlocking", function(Self)
		Load(Self, "LoadCharacter")
	end)
	for _, Name in { "LoadCharacterWithHumanoidDescription", "LoadCharacterWithHumanoidDescriptionAsync" } do
		Method("Player", Name, function(Self, Given)
			Load(Self, Name, Description(Given))
		end)
	end
	R.AutoLoad = function(Player, Joined)
		task.spawn(Load, Player, if Joined then "join" else "auto")
	end
end


-- A character's appearance, a server's loads above (Load): the avatar the web gives the player (a client profile's `web.avatars`,
-- profile.luau R.WebAvatarValues), else what a server gives when the web cannot be reached. Measured, a 0.747 server and client with
-- every web request sent to a closed port, two takes alike (tools/parity/probes/loopback/character_appearance_offline.luau): the
-- avatar request fails to connect, then the character comes as the client's stand-in avatar, the default R15 body of a blank
-- description in the classic colours (head and arms Bright yellow, torso Bright blue, legs Br. yellowish green), its
-- CharacterAppearanceLoaded with its spawn: a joining player's 125 frames after its load starts (CharacterAdded 127 to 129 frames
-- after PlayerAdded), a LoadCharacter's 121 frames after the call (121 to 122). With the web the waits are the earlier measurements'
-- (a join's JoinFrames, LoadCharacter 11, LoadCharacterAsync 29; a description's 1 either way). The engine's own load (a join's,
-- a respawn's) spawns at the start of its last frame (R.WaitFrameStart), so a script waiting for the character with task.wait
-- finds its CharacterAdded handlers run (measured, the probe above).
R.AppearanceWait = function(Player, Kind, Description, JoinFrames)
	if Description then
		return 1
	elseif R.WebAvatarValues and R.WebAvatarValues(Player) then
		return if Kind == "LoadCharacterAsync" then 29 elseif Kind == "join" then JoinFrames else 11
	end
	return if Kind == "join" then 125 else 121
end
R.AppearanceOf = function(Player, R6)
	local Values = R.WebAvatarValues and R.WebAvatarValues(Player)
	if Values then
		return R.DescriptionOf(Values)
	end
	local Description = Create("HumanoidDescription")
	if not R6 then
		local Yellow, Blue, Green = Color3.fromRGB(245, 205, 48), Color3.fromRGB(13, 105, 172), Color3.fromRGB(164, 189, 71)
		Description.HeadColor, Description.LeftArmColor, Description.RightArmColor = Yellow, Yellow, Yellow
		Description.TorsoColor = Blue
		Description.LeftLegColor, Description.RightLegColor = Green, Green
	end
	return Description
end

-- InsertService:LoadAsset, LoadAssetVersion and AssetService:LoadAssetAsync (above): the asset as the asset worker downloads it
-- (R.LoadAssetFile, project/model_assets.rs load_asset), its roots in a Model named Model with no parent; the first load of an asset
-- answers 0.5 s on and a later one of it the next frame (a 0.747 server's LoadAssetAsync then LoadAsset of a public model: 0.5 s,
-- then at once, each a Model holding the asset, two takes alike); what ree cannot get fails as on a server that cannot reach the
-- web, `HttpError: ConnectFail` after 2.2 s (measured, every route, two takes alike)
local LoadedAssets = {}
R.LoadedAsset = function(Kind, Id)
	local Roots = R.LoadAssetFile(Kind, Id)
	if Roots == nil then
		task.wait(2.2)
		error("HttpError: ConnectFail", 0)
	end
	local Key = Kind .. Id
	task.wait(if LoadedAssets[Key] then nil else 0.5)
	LoadedAssets[Key] = true
	local Model = Create("Model")
	for _, Root in Roots do
		R.SetParent(Root, Model)
	end
	return Model
end

return true
