//! What a client checks of a reflected method's arguments before the method does anything, for the methods ree has no behaviour
//! of its own for (lua/instance.rs unimplemented_function) and the stand-ins that take whatever they are given
//! ([`CHECKED_STAND_INS`]), and before the emulated methods whose behaviours cast less than a client does ([`CHECKED_EMULATED`]).
//! The other methods ree emulates cast their own.
//!
//! Measured in a 0.747 playing client and its server (roblox-sim, script identity 2), alike on the two: every method
//! data/reflection.json lists that takes arguments and could be reached (969 of 1,022), called with nothing, and parameter by
//! parameter with nil and with a value its type refuses, and every parameter type given sixty kinds of value (two captures of each;
//! tools/parity/probes/argument_checks.luau holds what a probe can keep).
//!
//! - The parameters are cast from the last to the first (a Tuple's values in their order), and the first that fails raises, without a
//!   position; arguments past the last parameter are not looked at.
//! - nil or no argument, where the parameter is not optional: `Argument <n> missing or nil`. A parameter is optional when the dump
//!   gives it a default, its type ends with "?", or a client takes the call without it (tools/method-arguments.mjs lists those).
//!   A method that does not yield takes nil itself for an Instance or an Object, required or not (no argument at all raises).
//! - Any other value of another type: `Unable to cast <value> to <type>`, both named as the engine names
//!   them ("CoordinateFrame", "Function", "Array", "Dictionary", an enum's name, "User"); an Instance or an Object
//!   `Unable to cast value to Object`.
//! - A table is copied as a bindable's is (lua/bindable.rs), whatever the parameter takes: a boolean or thread key raises `Invalid
//!   table key type used`, a table that holds itself `tables cannot be cyclic`, one nested too deep `Max lua stack size reached`.
//! - A float and a double take a string that starts with a number as C's strtod reads one ("5 5", "1_000", "0x"), an int one that is
//!   a number to its end ("0x1p4", "inf", not "0b1"), a yielding method's int, an int64 and a User a whole decimal number alone. A
//!   Vector2 takes one of two parts or more between commas and semicolons, a Vector3 and a Vector3int16 of three, a UDim2 of four (or
//!   two in each of two pairs of braces: services/mod.rs udim2_text), a Color3 of three or six characters after "#" or "0x", a
//!   NumberRange and a TweenInfo any but an empty one ([`Text`]).
//! - A yielding method's Instance or Object of another class (or null: an Enum, a thread, a newproxy) raises `Argument <n> is invalid:
//!   expected '<Class>' instance type` ("object type" for an Object); a method that does not yield takes it, as null.
//! - A string parameter takes any value but nil: a number as its text, and anything else as the text the engine writes for it, after
//!   `argument #<n> expects a string, but <typeof> was passed` is warned about, unless the method yields (convert.rs string_param).

use std::rc::Rc;

use lune_roblox::datatypes::types as lune;
use mlua::prelude::*;

use super::{
    Args, Flow, Ret,
    bindable::{Key, Sent, Tally},
    convert, raise, sides, typeof_value,
};
use crate::{ClassId, Engine, NameId};

/// Every method data/reflection.json lets a game script call: the class that declares it, its name, what its parameters take and what
/// it returns (lua/stand_ins.rs), sorted by the two names (tools/method-arguments.mjs).
pub(crate) const METHOD_ARGUMENTS: &[(&str, &str, &str, &str)] = include!("method_arguments.rs");

/// The stand-ins of the engine's own Rust and Luau, which answer without looking at what they are given, or at less of it than a client
/// does: their calls are checked as an unemulated method's are. A host's layer that replaces one takes its calls as they come
/// (services::Behaviors). The emulated methods are [`CHECKED_EMULATED`].
pub(crate) const CHECKED_STAND_INS: &[(&str, &str)] = &[
    ("AssetService", "LoadAssetAsync"),
    ("BadgeService", "GetBadgeInfoAsync"), ("BadgeService", "UserHasBadgeAsync"),
    ("Chat", "FilterStringAsync"), ("Chat", "FilterStringForBroadcast"), ("Chat", "FilterStringForPlayerAsync"),
    ("GroupService", "GetGroupInfoAsync"), ("GroupService", "GetGroupsAsync"), ("GroupService", "GetRolesInGroupAsync"),
    ("GuiService", "AddSelectionParent"), ("GuiService", "Select"), ("GuiService", "SetEmotesMenuOpen"),
    ("Humanoid", "ApplyDescription"), ("Humanoid", "ApplyDescriptionAsync"), ("Humanoid", "ApplyDescriptionReset"), ("Humanoid", "EquipTool"),
    ("InsertService", "LoadAsset"), ("InsertService", "LoadAssetVersion"),
    ("MarketplaceService", "GetProductInfo"), ("MarketplaceService", "GetProductInfoAsync"), ("MarketplaceService", "PlayerOwnsAsset"),
    ("MarketplaceService", "PlayerOwnsBundle"), ("MarketplaceService", "PromptBundlePurchase"), ("MarketplaceService", "PromptGamePassPurchase"),
    ("MarketplaceService", "PromptPremiumPurchase"), ("MarketplaceService", "PromptProductPurchase"), ("MarketplaceService", "PromptPurchase"),
    ("MarketplaceService", "UserOwnsGamePassAsync"),
    ("Players", "CreateHumanoidModelFromDescription"), ("Players", "CreateHumanoidModelFromDescriptionAsync"),
    ("Players", "CreateHumanoidModelFromUserId"), ("Players", "CreateHumanoidModelFromUserIdAsync"), ("Players", "GetFriendsAsync"),
    ("Players", "GetHumanoidDescriptionFromOutfitId"), ("Players", "GetHumanoidDescriptionFromOutfitIdAsync"),
    ("Players", "GetHumanoidDescriptionFromUserId"), ("Players", "GetHumanoidDescriptionFromUserIdAsync"), ("Players", "GetNameFromUserIdAsync"),
    ("Players", "GetUserThumbnailAsync"),
    ("PolicyService", "GetPolicyInfoForPlayerAsync"),
    ("SocialService", "CanSendCallInviteAsync"), ("SocialService", "CanSendGameInviteAsync"),
    ("TextBox", "ReleaseFocus"),
    ("TextChatService", "CanUserChatAsync"), ("TextChatService", "CanUsersChatAsync"), ("TextChatService", "CanUsersDirectChatAsync"),
    ("TextFilterResult", "GetChatForUserAsync"), ("TextFilterResult", "GetNonChatStringForUserAsync"),
    ("TextService", "FilterAndTranslateStringAsync"), ("TextService", "FilterStringAsync"),
    ("UserInputService", "GamepadSupports"), ("UserInputService", "GetGamepadConnected"), ("UserInputService", "GetGamepadState"),
    ("UserInputService", "GetImageForKeyCode"), ("UserInputService", "GetStringForKeyCode"), ("UserInputService", "GetSupportedGamepadKeyCodes"),
    ("UserInputService", "IsGamepadButtonDown"), ("UserInputService", "IsKeyDown"), ("UserInputService", "IsMouseButtonPressed"),
    ("UserService", "GetUserInfosByUserIdsAsync"),
];

/// The emulated methods whose behaviours cast less of their arguments than a client does: their calls are checked as an unemulated
/// method's are, then the behaviour runs with them (measured in a 0.747 playing client and a server, alike, two captures of each:
/// tools/parity/probes/argument_checks_emulated.luau). Sorted by the two names. A host's layer that replaces one takes its calls as
/// they come.
pub(crate) const CHECKED_EMULATED: &[(&str, &str)] = &[
    ("AnimationController", "LoadAnimation"),
    ("AnimationTrack", "AdjustSpeed"), ("AnimationTrack", "AdjustWeight"), ("AnimationTrack", "GetTargetInstance"), ("AnimationTrack", "Play"),
    ("AnimationTrack", "SetTargetInstance"), ("AnimationTrack", "Stop"),
    ("Animator", "LoadAnimation"),
    ("AssetService", "CreateDataModelContentAsync"), ("AssetService", "CreateEditableImage"), ("AssetService", "CreateEditableImageAsync"),
    ("AssetService", "CreateEditableMesh"), ("AssetService", "CreateMeshPartAsync"), ("AssetService", "CreateSurfaceAppearanceAsync"),
    ("AudioPlayer", "Cancel"), ("AudioPlayer", "Play"), ("AudioPlayer", "Stop"),
    ("BasePart", "ApplyAngularImpulse"), ("BasePart", "ApplyImpulse"), ("BasePart", "ApplyImpulseAtPosition"), ("BasePart", "CanCollideWith"),
    ("BasePart", "Resize"), ("BasePart", "resize"),
    ("CollectionService", "GetCollections"),
    ("ContentProvider", "PreloadAsync"),
    ("DataModel", "BindToClose"),
    ("Debris", "AddItem"), ("Debris", "addItem"),
    ("EditableImage", "DrawCircle"), ("EditableImage", "DrawImage"), ("EditableImage", "DrawImageProjected"), ("EditableImage", "DrawImageTransformed"),
    ("EditableImage", "DrawLine"), ("EditableImage", "DrawRectangle"), ("EditableImage", "SampleImageProjected"),
    ("EditableMesh", "AddColor"), ("EditableMesh", "AddNormal"), ("EditableMesh", "AddTriangle"), ("EditableMesh", "AddUV"), ("EditableMesh", "AddVertex"),
    ("EditableMesh", "GetAdjacentFaces"), ("EditableMesh", "GetAdjacentVertices"), ("EditableMesh", "GetBoneCFrame"), ("EditableMesh", "GetBoneIsVirtual"),
    ("EditableMesh", "GetBoneName"), ("EditableMesh", "GetBoneParent"), ("EditableMesh", "GetColor"), ("EditableMesh", "GetColorAlpha"),
    ("EditableMesh", "GetFacesWithAttribute"), ("EditableMesh", "GetNormal"), ("EditableMesh", "GetPosition"), ("EditableMesh", "GetUV"),
    ("EditableMesh", "GetVertexBoneWeights"), ("EditableMesh", "GetVertexBones"), ("EditableMesh", "GetVertexFaceColor"),
    ("EditableMesh", "GetVertexFaceNormal"), ("EditableMesh", "GetVertexFaceUV"), ("EditableMesh", "GetVerticesWithAttribute"),
    ("EditableMesh", "RemoveBone"), ("EditableMesh", "RemoveFace"), ("EditableMesh", "ResetNormal"), ("EditableMesh", "SetBoneCFrame"),
    ("EditableMesh", "SetBoneIsVirtual"), ("EditableMesh", "SetBoneName"), ("EditableMesh", "SetBoneParent"), ("EditableMesh", "SetColor"),
    ("EditableMesh", "SetColorAlpha"), ("EditableMesh", "SetFacsBonePose"), ("EditableMesh", "SetNormal"), ("EditableMesh", "SetPosition"),
    ("EditableMesh", "SetUV"), ("EditableMesh", "SetVertexBoneWeights"), ("EditableMesh", "SetVertexBones"), ("EditableMesh", "SetVertexFaceColor"),
    ("EditableMesh", "SetVertexFaceNormal"), ("EditableMesh", "SetVertexFaceUV"),
    ("EncodingService", "CompressBuffer"), ("EncodingService", "DecompressBuffer"), ("EncodingService", "GetDecompressedBufferSize"),
    ("GeneratedFolder", "SetPrimaryPart"),
    ("HttpService", "GenerateGUID"),
    // (GetSecret's checks measured on a live server, 0.750.0.7502040: nil, and a table cast after its warning)
    ("HttpService", "GetSecret"),
    ("Humanoid", "LoadAnimation"), ("Humanoid", "Move"),
    ("InsertService", "CreateMeshPartAsync"),
    ("Lighting", "SetMinutesAfterMidnight"),
    ("MeshPart", "ApplyMesh"),
    ("Model", "MoveTo"), ("Model", "ScaleTo"), ("Model", "TranslateBy"), ("Model", "move"),
    ("ParticleEmitter", "Emit"),
    ("Path2D", "GetControlPoint"), ("Path2D", "GetPositionOnCurve"), ("Path2D", "GetPositionOnCurveArcLength"), ("Path2D", "GetTangentOnCurve"),
    ("Path2D", "GetTangentOnCurveArcLength"), ("Path2D", "InsertControlPoint"), ("Path2D", "RemoveControlPoint"), ("Path2D", "UpdateControlPoint"),
    ("PhysicsService", "CollisionGroupContainsPart"),
    ("Players", "GetPlayerFromCharacter"),
    ("RunService", "BindToAnimation"), ("RunService", "BindToAnimationParallel"), ("RunService", "BindToRenderStep"), ("RunService", "BindToSimulation"),
    ("RunService", "BindToSimulationParallel"),
    ("SoundService", "PlayLocalSound"),
    ("TextService", "GetTextSize"),
    ("TweenService", "GetValue"), ("TweenService", "SmoothDamp"),
    ("UIPageLayout", "JumpTo"), ("UIPageLayout", "JumpToIndex"),
    ("WireframeHandleAdornment", "AddText"),
];

/// Whether the calls of a behaviour for `method` are checked for it: one of [`CHECKED_STAND_INS`] or [`CHECKED_EMULATED`], or a method
/// the run's side refuses (lua/sides.rs)
pub(crate) fn is_checked_stand_in(engine: &Engine, class: &str, method: &str) -> bool {
    CHECKED_STAND_INS.contains(&(class, method))
        || CHECKED_EMULATED.binary_search(&(class, method)).is_ok()
        || sides::refused(engine, class, method).is_some()
}

/// Marks the core's Rust behaviours whose calls are checked for them ([`is_checked_stand_in`]), before a host's layers, whose
/// behaviours check their own; its Luau's are marked as they are made (lua/stubs.rs).
pub(crate) fn check_stand_ins(engine: &Engine) {
    let mut behaviors = engine.behaviors.borrow_mut();
    let refused = sides::methods().filter(|&(class, method)| sides::refused(engine, class, method).is_some());
    for (class, method) in CHECKED_STAND_INS.iter().chain(CHECKED_EMULATED).copied().chain(refused) {
        if let (Some(class), Some(method)) = (engine.class_id(class), engine.reflection.name_id(method)) {
            behaviors.check_arguments(class, method);
        }
    }
}

/// What one parameter takes
#[derive(Clone, Copy, Debug, PartialEq)]
enum Kind {
    Text,
    /// Any value (a Variant, one of a Tuple's)
    Any,
    /// An Instance, or (`object`) an Object: of any class, or of the class named for a method that yields
    Object { class: Option<ClassId>, object: bool },
    /// A list of Instances
    Objects,
    /// int64 and User: a whole number's text at most
    Whole(&'static str),
    Int,
    Number(&'static str),
    Bool,
    Enum(u32),
    /// An enum whose cast takes any text for an item's name
    LooseEnum(u32),
    Array,
    Dictionary,
    Function,
    ContentId,
    Content,
    Buffer,
    /// A datatype: its typeof, the engine's name for it and the text it is taken as
    Datatype(&'static str, &'static str, Text),
}

/// The text a datatype's parameter takes for one
#[derive(Clone, Copy, Debug, PartialEq)]
enum Text {
    None,
    /// At least so many parts between commas and semicolons, whatever they hold
    Parts(usize),
    /// A Color3: three parts, or six characters after "#" or "0x"
    Color,
    /// A UDim2 (services/mod.rs udim2_text)
    UDim2,
    /// Any but an empty one
    Any,
}

#[derive(Debug)]
struct Parameter {
    kind: Kind,
    optional: bool,
}

/// A method's parameters as a client casts them
pub(crate) struct Signature {
    pub(super) yields: bool,
    /// What it returns, a word of the table
    pub(super) returns: &'static str,
    parameters: Box<[Parameter]>,
    /// The last parameter stands for any number of arguments
    tuple: bool,
    /// What the run's side does with the calls that pass
    refused: Option<sides::Refused>,
}

/// The parameters of method `name` of `class`, declared there or in a superclass; None for a method a game script may not call.
pub(crate) fn signature(engine: &Engine, class: ClassId, name: NameId) -> Option<Rc<Signature>> {
    let reflection = &engine.reflection;
    let owner = &*reflection.class(reflection.declaring_class(class, name)).name;
    let method = reflection.name(name);
    let at = METHOD_ARGUMENTS.binary_search_by(|&(a, b, ..)| (a, b).cmp(&(owner, method))).ok()?;
    let (.., text, returns) = METHOD_ARGUMENTS[at];
    let signature = Signature::parse(engine, text)?;
    Some(Rc::new(Signature { returns, refused: sides::refused(engine, owner, method), ..signature }))
}

impl Signature {
    /// `text`'s parameters (src/lua/method_arguments.rs), in order, after "yields" for a method that yields: none for a method without
    /// any and for one that checks its arguments its own way.
    fn parse(engine: &Engine, text: &str) -> Option<Self> {
        let mut words = text.split_whitespace().peekable();
        let yields = words.next_if_eq(&"yields").is_some();
        let mut tuple = false;
        let parameters = words
            .map(|word| {
                let (word, optional) = match word.strip_suffix('?') {
                    Some(word) => (word, true),
                    None => (word, false),
                };
                tuple = word == "Tuple";
                Some(Parameter { kind: Kind::parse(engine, word)?, optional: optional || tuple })
            })
            .collect::<Option<_>>()?;
        Some(Self { yields, returns: "", parameters, tuple, refused: None })
    }

    /// Raises what a client raises for `args` (self first), the side's refusal last (lua/sides.rs), or answers when it runs the method
    /// with them: the arguments with each string parameter's other value replaced by its text (None when there is none).
    pub(crate) fn check(&self, lua: &Lua, engine: &Engine, args: &Args) -> Result<Option<Args>, Flow> {
        let last = self.parameters.len();
        let mut copy = Copy { height: args.len(), tally: Tally::default() };
        let mut texts: Option<Args> = None;
        // (a Tuple's values are copied in their order)
        if self.tuple {
            for index in last..args.len() {
                copy.table(lua, engine, args.get(index))?;
            }
        }
        let checked = if self.tuple { last - 1 } else { last };
        for (at, parameter) in self.parameters[..checked].iter().enumerate().rev() {
            let index = at + 1;
            let value = args.get(index);
            if value.is_nil() {
                let taken = match parameter.kind {
                    Kind::Object { .. } => !self.yields && index < args.len(),
                    Kind::Objects if !self.yields && index < args.len() => return raise("Expected table argument, got nil"),
                    _ => false,
                };
                if parameter.optional || taken {
                    continue;
                }
                return raise(format!("Argument {index} missing or nil"));
            }
            if let Kind::Text = parameter.kind {
                if !matches!(value, LuaValue::String(_)) {
                    let text = lua.create_string(convert::string_param(lua, engine, value, index, !self.yields)?)?;
                    // (the warning comes before a table is copied)
                    copy.table(lua, engine, value)?;
                    if let Some(slot) = texts.get_or_insert_with(|| Args(args.0.clone())).0.get_mut(index) {
                        *slot = LuaValue::String(text);
                    }
                }
                continue;
            }
            if let Err(refused) = self.cast(lua, engine, parameter.kind, value, index, &mut copy) {
                let price = if self.yields { crate::cost::ARGUMENT_REFUSED_YIELDING } else { crate::cost::ARGUMENT_REFUSED };
                super::cfunction::charge_error_work(engine, price);
                return Err(refused);
            }
        }
        if let Some(refused) = &self.refused {
            refused.check(lua, engine, texts.as_ref().unwrap_or(args), self.yields)?;
        }
        Ok(texts)
    }

    /// What the run's side answers a call that passed [`Self::check`] instead of running the method, if it does (lua/sides.rs)
    pub(crate) fn answer(&self, lua: &Lua, engine: &Engine, args: &Args) -> Option<Ret> {
        self.refused.as_ref()?.answer(lua, engine, args)
    }

    /// Argument `index`'s value, which is not nil, cast to `kind`, which is no string
    fn cast(&self, lua: &Lua, engine: &Engine, kind: Kind, value: &LuaValue, index: usize, copy: &mut Copy) -> Result<(), Flow> {
        if let (Kind::Objects, false) = (kind, self.yields) {
            // (read by the method itself, which looks at the list alone, its entries one by one)
            let LuaValue::Table(list) = value else {
                return raise(format!("Expected table argument, got {}", lua_type(value)));
            };
            copy.height += 1;
            let found = objects(lua, engine, list, copy);
            copy.height -= 1;
            return found;
        }
        copy.table(lua, engine, value)?;
        let (taken, name) = match kind {
            Kind::Text | Kind::Any => (true, ""),
            Kind::Object { class, object } => return self.object(engine, class, object, value, index),
            Kind::Objects => match value {
                LuaValue::Table(list) if array(list) => return objects(lua, engine, list, copy),
                _ => return raise("Unable to cast value to Objects"),
            },
            Kind::Whole(name) => return whole(engine, value, name),
            // (a yielding method's int takes the text of a whole number alone, as int64 does)
            Kind::Int if self.yields => return whole(engine, value, "int"),
            Kind::Int => (number(value, true), "int"),
            Kind::Number(name) => (number(value, false), name),
            Kind::Bool => (
                match value {
                    LuaValue::Boolean(_) | LuaValue::Number(_) | LuaValue::Integer(_) => true,
                    LuaValue::String(text) => text.as_bytes().eq_ignore_ascii_case(b"true") || text.as_bytes().eq_ignore_ascii_case(b"false"),
                    _ => false,
                },
                "bool",
            ),
            Kind::Enum(id) => (convert::coerce_enum_arg(lua, engine, id, value).is_some(), &*engine.reflection.enums[id as usize].name),
            Kind::LooseEnum(id) => (matches!(value, LuaValue::String(_)) || convert::coerce_enum_arg(lua, engine, id, value).is_some(), &*engine.reflection.enums[id as usize].name),
            Kind::Array => (matches!(value, LuaValue::Table(table) if array(table)), "Array"),
            Kind::Dictionary => (matches!(value, LuaValue::Table(table) if table.raw_len() == 0), "Dictionary"),
            Kind::Function => (matches!(value, LuaValue::Function(_)) || null(engine, value), "Function"),
            Kind::ContentId => (matches!(value, LuaValue::String(_)), "ContentId"),
            Kind::Content => (
                match value {
                    LuaValue::String(_) => true,
                    LuaValue::Number(_) | LuaValue::Integer(_) => !self.yields,
                    _ => is_datatype(engine, value, "Content"),
                },
                "Content",
            ),
            Kind::Buffer => match value {
                LuaValue::Buffer(_) => (true, ""),
                _ => return raise(format!("Argument {index} missing or nil")),
            },
            Kind::Datatype(of, name, text) => (
                match value {
                    LuaValue::String(value) => text.takes(&value.as_bytes()),
                    _ => is_datatype(engine, value, of),
                },
                name,
            ),
        };
        if taken { Ok(()) } else { raise(format!("Unable to cast {} to {name}", cast_name(engine, value))) }
    }

    fn object(&self, engine: &Engine, class: Option<ClassId>, object: bool, value: &LuaValue, index: usize) -> Result<(), Flow> {
        let instance = super::instance_id(value);
        if instance.is_none() && !null(engine, value) {
            return raise("Unable to cast value to Object");
        }
        if !self.yields {
            return Ok(());
        }
        let found = instance.and_then(|id| engine.state.borrow().dom.get(id).map(|instance| instance.class));
        let right = match (found, class) {
            (Some(found), Some(class)) => engine.reflection.class(found).is_a(class),
            (found, _) => found.is_some(),
        };
        if right {
            return Ok(());
        }
        let name = match class {
            Some(class) => &*engine.reflection.class(class).name,
            None if object => "Object",
            None => "Instance",
        };
        raise(format!("Argument {index} is invalid: expected '{name}' {} type", if object { "object" } else { "instance" }))
    }
}

impl Kind {
    /// A parameter's word in src/lua/method_arguments.rs, its "?" taken off: the engine type, an Instance's or Object's class after ":",
    /// an enum's after "Enum."
    fn parse(engine: &Engine, word: &str) -> Option<Self> {
        if let Some(name) = word.strip_prefix("Enum.") {
            let id = engine.reflection.enum_id(name)?;
            return Some(if LOOSE_ENUMS.contains(&name) { Self::LooseEnum(id) } else { Self::Enum(id) });
        }
        if let Some((of, class)) = word.split_once(':') {
            return Some(Self::Object { class: engine.class_id(class), object: of == "Object" });
        }
        Some(match word {
            "string" => Self::Text,
            "Variant" | "Tuple" => Self::Any,
            "Instance" => Self::Object { class: None, object: false },
            "Object" => Self::Object { class: None, object: true },
            "Instances" => Self::Objects,
            "int64" => Self::Whole("int64"),
            "User" => Self::Whole("User"),
            "int" => Self::Int,
            "float" => Self::Number("float"),
            "double" => Self::Number("double"),
            "bool" => Self::Bool,
            "ValueArray" => Self::Array,
            "ValueTable" => Self::Dictionary,
            "WeakFunctionRef" => Self::Function,
            "ContentId" => Self::ContentId,
            "Content" => Self::Content,
            "Buffer" => Self::Buffer,
            _ => {
                let &(_, of, name, text) = DATATYPES.iter().find(|entry| entry.0 == word)?;
                Self::Datatype(of, name, text)
            }
        })
    }
}

impl Text {
    fn takes(self, text: &[u8]) -> bool {
        let parts = |least| text.split(|byte| matches!(byte, b',' | b';')).count() >= least;
        match self {
            Self::None => false,
            Self::Parts(least) => parts(least),
            Self::UDim2 => crate::services::udim2_text(text).is_some(),
            Self::Color => parts(3) || (text.len() == 7 && text[0] == b'#') || (text.len() == 8 && text.starts_with(b"0x")),
            Self::Any => !text.is_empty(),
        }
    }
}

/// The datatypes: the dump's name, the typeof, the name in an error and the text taken for one
const DATATYPES: &[(&str, &str, &str, Text)] = &[
    ("AdReward", "AdReward", "AdReward", Text::None),
    ("CatalogSearchParams", "CatalogSearchParams", "CatalogSearchParams", Text::None),
    ("Color3", "Color3", "Color3", Text::Color),
    ("CoordinateFrame", "CFrame", "CoordinateFrame", Text::None),
    ("FloatCurveKey", "FloatCurveKey", "FloatCurveKey", Text::None),
    ("Font", "Font", "Font", Text::None),
    ("NumberRange", "NumberRange", "NumberRange", Text::Any),
    ("OpenCloudModel", "OpenCloudModel", "OpenCloudModel", Text::None),
    ("OverlapParams", "OverlapParams", "OverlapParams", Text::None),
    ("Path2DControlPoint", "Path2DControlPoint", "Path2DControlPoint", Text::None),
    ("Ray", "Ray", "Ray", Text::None),
    ("RaycastParams", "RaycastParams", "RaycastParams", Text::None),
    ("Rect2D", "Rect", "Rect2D", Text::None),
    ("Region3", "Region3", "Region3", Text::None),
    ("Region3Int16", "Region3int16", "Region3int16", Text::None),
    ("RotationCurveKey", "RotationCurveKey", "RotationCurveKey", Text::None),
    ("SharedTable", "SharedTable", "SharedTable", Text::None),
    ("TweenInfo", "TweenInfo", "TweenInfo", Text::Any),
    ("UDim2", "UDim2", "UDim2", Text::UDim2),
    ("ValueCurveKey", "ValueCurveKey", "ValueCurveKey", Text::None),
    ("Vector2", "Vector2", "Vector2", Text::Parts(2)),
    ("Vector3", "Vector3", "Vector3", Text::Parts(3)),
    ("Vector3Int16", "Vector3int16", "Vector3int16", Text::Parts(3)),
];

/// The enums whose cast takes any text (measured: Humanoid's states and statuses and a controller's buttons)
const LOOSE_ENUMS: &[&str] = &["Button", "HumanoidStateType", "Status"];

/// A call's copy of its table arguments (the module's notes)
struct Copy {
    /// The call's frame: self and the arguments
    height: usize,
    tally: Tally,
}

impl Copy {
    /// Raises what the copy of `value` raises, if it is a table, or charges what it costs (cost.rs ARGUMENT_TABLE)
    fn table(&mut self, lua: &Lua, engine: &Engine, value: &LuaValue) -> Result<(), Flow> {
        if !matches!(value, LuaValue::Table(_)) {
            return Ok(());
        }
        match super::bindable::capture(lua, engine, value, self.height, &mut self.tally) {
            Ok(sent) => {
                super::cfunction::charge_error_work(engine, copy_price(&sent));
                Ok(())
            }
            Err(refused) => refused.raise(),
        }
    }
}

/// What a client's copy of a table argument costs (cost.rs ARGUMENT_TABLE)
fn copy_price(sent: &Sent) -> f64 {
    let Sent::Table(entries) = sent else { return 0.0 };
    entries.iter().fold(crate::cost::ARGUMENT_TABLE, |price, (key, item)| {
        price + if matches!(key, Key::Index(_)) { crate::cost::ARGUMENT_ITEM } else { crate::cost::ARGUMENT_ENTRY } + copy_price(item)
    })
}

/// A table with an array part, or an empty one
fn array(table: &LuaTable) -> bool {
    table.raw_len() > 0 || table.is_empty()
}

/// A list of Instances: every entry one, or null
fn objects(lua: &Lua, engine: &Engine, list: &LuaTable, copy: &mut Copy) -> Result<(), Flow> {
    for index in 1..=list.raw_len() {
        let value: LuaValue = list.raw_get(index)?;
        copy.table(lua, engine, &value)?;
        if !value.is_nil() && super::instance_id(&value).is_none() && !null(engine, &value) {
            return raise("Unable to cast value to Object");
        }
    }
    Ok(())
}

/// The values a client casts to null: an Enum, the Enums, a thread, a newproxy
fn null(engine: &Engine, value: &LuaValue) -> bool {
    match value {
        LuaValue::Thread(_) => true,
        LuaValue::UserData(_) => matches!(typeof_value(engine, value).as_str(), "Enum" | "Enums" | "userdata"),
        _ => false,
    }
}

/// A number, a boolean, or text C's strtod reads a number from: up to the text's end (`whole`), or any at its start
fn number(value: &LuaValue, whole: bool) -> bool {
    match value {
        LuaValue::Number(_) | LuaValue::Integer(_) | LuaValue::Boolean(_) => true,
        LuaValue::String(text) => {
            let bytes = text.as_bytes();
            // (a C string: what follows a NUL is not looked at)
            let text = bytes.split(|&byte| byte == 0).next().unwrap_or_default();
            match number_length(text) {
                0 => false,
                length => !whole || text[length..].iter().all(|&byte| space(byte)),
            }
        }
        _ => false,
    }
}

fn space(byte: u8) -> bool {
    matches!(byte, b' ' | b'\t'..=b'\r')
}

/// How many bytes at `text`'s start C's strtod reads as a number, the space before it included; 0 for none
fn number_length(text: &[u8]) -> usize {
    let mut at = text.iter().position(|&byte| !space(byte)).unwrap_or(text.len());
    if matches!(text.get(at), Some(b'+' | b'-')) {
        at += 1;
    }
    let rest = &text[at..];
    for word in [&b"infinity"[..], b"inf", b"nan"] {
        if rest.len() >= word.len() && rest[..word.len()].eq_ignore_ascii_case(word) {
            let after = &rest[word.len()..];
            // (a NaN's payload, "nan(1)")
            let payload = match (word, after.iter().position(|&byte| byte == b')')) {
                (b"nan", Some(end)) if after[0] == b'(' && after[1..end].iter().all(|byte| byte.is_ascii_alphanumeric() || *byte == b'_') => end + 1,
                _ => 0,
            };
            return at + word.len() + payload;
        }
    }
    // (digits, a point, digits; an exponent with its digits)
    let read = |rest: &[u8], digit: fn(&u8) -> bool, exponent: u8| {
        let mut end = rest.iter().take_while(|byte| digit(byte)).count();
        let mut digits = end;
        if rest.get(end) == Some(&b'.') {
            let after = rest[end + 1..].iter().take_while(|byte| digit(byte)).count();
            digits += after;
            end += 1 + after;
        }
        if digits == 0 {
            return 0;
        }
        if rest.get(end).is_some_and(|byte| byte.eq_ignore_ascii_case(&exponent)) {
            let signed = end + 1 + usize::from(matches!(rest.get(end + 1), Some(b'+' | b'-')));
            let power = rest[signed.min(rest.len())..].iter().take_while(|byte| byte.is_ascii_digit()).count();
            if power > 0 {
                end = signed + power;
            }
        }
        end
    };
    let hex = match rest {
        [b'0', b'x' | b'X', digits @ ..] => read(digits, u8::is_ascii_hexdigit, b'p'),
        _ => 0,
    };
    if hex > 0 {
        return at + 2 + hex;
    }
    match read(rest, u8::is_ascii_digit, b'e') {
        0 => 0,
        length => at + length,
    }
}

/// What an Object parameter of a method that does not yield takes: nil, an Instance, or a value a client casts to null; anything else
/// raises "Unable to cast value to Object". For the behaviours that cast their own player after their arguments' copy, as a client
/// casts it (the remotes' FireClient and InvokeClient: tools/parity/probes/argument_checks_emulated.luau)
pub(crate) fn object_cast(engine: &Engine, value: &LuaValue) -> Result<(), Flow> {
    if value.is_nil() || super::instance_id(value).is_some() || null(engine, value) { Ok(()) } else { raise("Unable to cast value to Object") }
}

/// [`convert::int64_argument`]'s cast, named `name`; a User parameter takes a User too (lua/users.rs)
fn whole(engine: &Engine, value: &LuaValue, name: &str) -> Result<(), Flow> {
    match value {
        LuaValue::UserData(_) if name == "User" && super::users::of(value).is_some() => Ok(()),
        LuaValue::Number(_) | LuaValue::Integer(_) | LuaValue::Boolean(_) => Ok(()),
        LuaValue::String(_) if convert::int64_argument(engine, value, 0).is_ok() => Ok(()),
        _ => raise(format!("Unable to cast {} to {name}", cast_name(engine, value))),
    }
}

/// Whether `value`'s typeof is `of`: the common datatypes by their own type (an emulated method's Vector3, Vector2, Color3, CFrame,
/// UDim2 and Content arguments, in loops that draw or build meshes), anything else by asking typeof, which calls into Luau
fn is_datatype(engine: &Engine, value: &LuaValue, of: &str) -> bool {
    let quick = match (value, of) {
        (LuaValue::Vector(_), _) => Some(of == "Vector3"),
        (LuaValue::UserData(data), "Vector2") => data.is::<lune::Vector2>().then_some(true),
        (LuaValue::UserData(data), "Color3") => data.is::<lune::Color3>().then_some(true),
        (LuaValue::UserData(data), "CFrame") => data.is::<lune::CFrame>().then_some(true),
        (LuaValue::UserData(data), "UDim2") => data.is::<lune::UDim2>().then_some(true),
        (LuaValue::UserData(data), "Content") => data.is::<super::types::LContent>().then_some(true),
        _ => None,
    };
    quick.unwrap_or_else(|| typeof_value(engine, value) == of)
}

/// A value's name in "Unable to cast <value> to <type>"
pub(crate) fn cast_name(engine: &Engine, value: &LuaValue) -> String {
    let name = crate::world::camera::cast_name(engine, value);
    if name == "InstanceHandle" { "InstanceRef".into() } else { name }
}

/// Luau's own type name of a value
fn lua_type(value: &LuaValue) -> &'static str {
    match value {
        LuaValue::Vector(_) => "vector",
        LuaValue::Integer(_) => "number",
        other => other.type_name(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// src/lua/method_arguments.rs lists every method of data/reflection.json a game script may call, each parameter with the type the
    /// dump gives it and optional where the dump says so (tools/method-arguments.mjs), every word one the check knows, and the type it
    /// returns.
    #[test]
    fn method_arguments_are_what_the_dump_lists() {
        let dump: serde_json::Value = serde_json::from_slice(crate::data::REFLECTION).unwrap();
        let word = |of: &serde_json::Value| {
            let engine = of["engine"].as_str().unwrap();
            match (of["enum"].as_str(), of["instance"].as_str()) {
                (Some(item), _) => format!("Enum.{item}"),
                (None, Some(class)) if class != "Instance" && class != "Object" => format!("{engine}:{class}"),
                _ => engine.to_string(),
            }
        };
        let optional = |of: &serde_json::Value| of["script"].as_str().is_some_and(|text| text.ends_with('?'));
        let mut made = Vec::new();
        for class in dump["classes"].as_array().unwrap() {
            for method in class["methods"].as_array().unwrap() {
                if method["permits"].get("Call").is_none() {
                    continue;
                }
                let words: Vec<(String, bool)> = method["parameters"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|parameter| (word(&parameter["type"]), parameter.get("default").is_some() || optional(&parameter["type"])))
                    .collect();
                let of = &method["returns"];
                let returns = match word(of).as_str() {
                    "Void" => String::new(),
                    word => format!("{word}{}", if optional(of) { "?" } else { "" }),
                };
                made.push((class["name"].as_str().unwrap().to_string(), method["name"].as_str().unwrap().to_string(), words, returns));
            }
        }
        made.sort();
        assert_eq!(METHOD_ARGUMENTS.len(), made.len(), "src/lua/method_arguments.rs is stale: run node tools/method-arguments.mjs");
        let engine = crate::Engine::new(crate::Options::default()).unwrap();
        for (&(class, method, text, returned), (owner, name, words, returns)) in METHOD_ARGUMENTS.iter().zip(&made) {
            assert_eq!((class, method, returned), (owner.as_str(), name.as_str(), returns.as_str()), "src/lua/method_arguments.rs is stale: run node tools/method-arguments.mjs");
            let signature = Signature::parse(&engine, text).unwrap_or_else(|| panic!("{class}.{method}: {text} has a type src/lua/arguments.rs does not know"));
            let listed: Vec<&str> = text.split_whitespace().filter(|&word| word != "yields").collect();
            if listed.is_empty() {
                continue;
            }
            assert_eq!(signature.parameters.len(), words.len(), "{class}.{method}");
            for (listed, (word, optional)) in listed.iter().zip(words) {
                assert_eq!(listed.trim_end_matches('?'), word, "{class}.{method}");
                assert!(!optional || listed.ends_with('?'), "{class}.{method}: {word} is optional in the dump");
            }
        }
    }

    /// Every stand-in or emulated method whose arguments are checked is a method the table lists parameters of
    #[test]
    fn checked_stand_ins_have_parameters() {
        assert!(CHECKED_EMULATED.is_sorted(), "CHECKED_EMULATED is looked up by its order");
        for &(class, method) in CHECKED_STAND_INS.iter().chain(CHECKED_EMULATED) {
            let at = METHOD_ARGUMENTS.binary_search_by(|&(a, b, ..)| (a, b).cmp(&(class, method))).unwrap_or_else(|_| panic!("{class}.{method} is not listed"));
            assert!(METHOD_ARGUMENTS[at].2.split_whitespace().any(|word| word != "yields"), "{class}.{method}");
        }
    }

    /// A stand-in's check goes with it: a behaviour a host puts in its place takes its calls as they come
    #[test]
    fn a_behaviour_in_a_stand_ins_place_is_not_checked() {
        let engine = crate::Engine::new(crate::Options::default()).unwrap();
        let lua = Lua::new();
        crate::lua::start(&lua, &engine).unwrap();
        let reflection = engine.reflection.clone();
        let checked = |class: &str, method: &str| engine.behaviors.borrow().is_checked(&reflection, engine.class_id(class).unwrap(), reflection.name_id(method).unwrap());
        assert!(checked("UserInputService", "IsKeyDown") && checked("MarketplaceService", "PromptPurchase"));
        assert!(!checked("Workspace", "Raycast") && !checked("Humanoid", "TakeDamage"));
        let (class, name) = (engine.class_id("UserInputService").unwrap(), reflection.name_id("IsKeyDown").unwrap());
        engine.behaviors.borrow_mut().add_method(class, name, Rc::new(|_, _, _, _| Ok(super::super::none())));
        assert!(!checked("UserInputService", "IsKeyDown"));
    }

    /// The datatypes [`is_datatype`] knows by their own type are those typeof names so
    #[test]
    fn quick_datatypes_are_what_typeof_says() {
        let engine = crate::Engine::new(crate::Options::default()).unwrap();
        let lua = Lua::new();
        crate::lua::start(&lua, &engine).unwrap();
        // (a script's environment, which has the datatypes)
        let script = {
            let mut state = engine.state.borrow_mut();
            let class = engine.reflection.class_id("ModuleScript").unwrap();
            crate::instance::create_named(&mut state, &engine.reflection, class, "Test")
        };
        let values: Vec<LuaValue> = lua
            .load("return Vector3.one, Vector2.one, Color3.new(), CFrame.identity, UDim2.new(), Content.fromUri('rbxassetid://1'), UDim.new(), Vector3int16.new(), Rect.new(), NumberRange.new(1), 5, 'x', {}, Instance.new('Folder')")
            .set_environment(super::super::modules::environment(&lua, &engine, script).unwrap())
            .eval::<LuaMultiValue>()
            .unwrap()
            .into_iter()
            .collect();
        for value in &values {
            for of in ["Vector3", "Vector2", "Color3", "CFrame", "UDim2", "Content", "UDim", "Vector3int16", "Rect"] {
                assert_eq!(is_datatype(&engine, value, of), typeof_value(&engine, value) == of, "{} as {of}", typeof_value(&engine, value));
            }
        }
    }

    /// How far C's strtod reads (measured: tools/parity/probes/argument_checks.luau)
    #[test]
    fn a_number_is_read_as_strtod_reads_it() {
        for (text, length) in [
            ("5", 1), ("-5", 2), ("+5", 2), ("5.", 2), (".5", 2), (".", 0), ("-", 0), ("e5", 0), ("5e", 1), ("5e+", 1), ("5e+3x", 4), ("inf", 3), ("infx", 3),
            ("Infinity", 8), ("nanx", 3), ("nan(1)", 6), ("nan(", 3), ("0x", 1), ("0xg", 1), ("0x.8", 4), ("0b1", 1), ("5 5", 1), ("x5", 0), (" \t5 ", 3), (" ", 0), ("", 0), ("1_000", 1),
            ("-0x10", 5), ("0x1p4", 5), ("0x1p", 3), ("0x1P-2z", 6), ("- 5", 0), ("--5", 0),
        ] {
            assert_eq!(number_length(text.as_bytes()), length, "{text:?}");
        }
    }
}
