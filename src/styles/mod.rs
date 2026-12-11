//! Styles: the StyleSheets, StyleRules, StyleDerives, StyleLinks and StyleQueries a client styles its GUI with, and the style pass
//! that resolves them into the styled values GetStyled reads.
//!
//! Measured in a 0.747 playing client and its server (roblox-sim, script identity 2; tools/parity/probes/style_*.luau, twice on
//! each side; docs/engine.md "Styles"):
//!
//! - A rule's values, its transitions and a query's conditions are tables kept as the blobs a model file holds them in
//!   ([`codec`]): `StyleRule.PropertiesSerialize`, `StyleRule.PropertyTransitionsSerialize` and `StyleQuery.ConditionsSerialize`,
//!   stored as the instance's own values (as Path2D keeps its points), so a model file, a clone and replication carry them. Each
//!   call reads its blob and a change writes it again ([`rules`]).
//! - A StyleBase's rule list ([`rules_of`]) is the rules whose nearest ancestor that is no Folder is the sheet or rule, ordered
//!   by Priority, then by when each entered the list; a StyleSheet's derives ([`derives_of`]) likewise ([`lists`]).
//! - Once a frame the style pass ([`resolve`]) gives each instance a link reaches the values its rules resolve to: the selectors
//!   ([`selector`]), the cascade, tokens and casts ([`cast`]). A property read still reads the own value; GetStyled reads the own
//!   value where it differs from the class default, else the styled one ([`get_styled`]), and so does [`styled`] for a layer.
//! - GuiState is NonInteractable while the object or a GuiObject above it is not Interactable, else what a layer's input set
//!   (Hover, Press) or Idle ([`gui_state`]); a change of Interactable fires Changed "GuiState" before its own.
//! - A rule ending `::Class` gives the instances it matches a pseudo-instance of that class ([`pseudo`], [`Pseudo`]); a StyleQuery
//!   child of a GuiBase2d is active while its conditions hold for the parent's size and the device ([`query`]); a styled value
//!   that changes moves over a matching rule's transition ([`transition`]).
//! - A run with no StyleLink and no StyleQuery styles nothing: each hook costs one branch and a frame two counts (a rule's Selector
//!   write or move runs a pass that sets its SelectorError alone).

mod cast;
mod codec;
mod lists;
mod pseudo;
mod query;
mod resolve;
mod rules;
mod selector;
#[cfg(test)]
mod tests;
mod transition;

use std::rc::Rc;

use rustc_hash::{FxHashMap, FxHashSet};

use crate::{ClassId, Engine, Hooks, InstanceId, NameId, Reflection, State, instance as core, reflection::EnumItemId, services::Behaviors, value::Value};

#[allow(unused_imports)]
pub(crate) use codec::{DEFAULT_TRANSITION, Held, Table, Transition, Transitions};
#[allow(unused_imports)]
pub(crate) use lists::{base_of, derives_of, rules_of};
pub use pseudo::Pseudo;
pub(crate) use resolve::{pass, pass_idle, pass_pending, pass_ready, state_pass};
#[allow(unused_imports)]
pub(crate) use rules::{conditions, properties, transitions};

/// The style classes and members, by id
#[derive(Clone, Copy, Debug)]
pub(crate) struct Names {
    pub rule: ClassId,
    pub sheet: ClassId,
    pub derive: ClassId,
    pub query: ClassId,
    pub folder: ClassId,
    pub link: ClassId,
    pub gui_object: ClassId,
    /// DataModel class id (`reflection.k(KClass::DataModel)`)
    pub data_model: ClassId,
    /// GuiBase2d: what may hold an active StyleQuery and have pseudo-instances
    pub gui_base: ClassId,
    /// UICorner, its CornerRadius and its four corners (CornerRadius sets them and reads TopLeftRadius)
    pub corner: ClassId,
    pub corner_radius: NameId,
    pub corners: [NameId; 4],
    /// StyleQuery.IsActive
    pub is_active: NameId,
    /// The services whose descendants may be styled: the Workspace, StarterGui, Lighting, Players and CoreGui
    pub places: [ClassId; 5],
    /// StyleRule.PropertiesSerialize
    pub properties: NameId,
    /// StyleRule.PropertyTransitionsSerialize
    pub transitions: NameId,
    /// StyleQuery.ConditionsSerialize
    pub conditions: NameId,
    /// StyleRule.Priority and StyleDerive.Priority
    pub priority: NameId,
    /// StyleDerive.StyleSheet (and StyleLink.StyleSheet)
    pub style_sheet: NameId,
    /// StyleBase.StyleRulesChanged
    pub rules_changed: NameId,
    pub selector: NameId,
    pub selector_error: NameId,
    /// Instance.StyledPropertiesChanged
    pub styled_changed: NameId,
    pub interactable: NameId,
    pub gui_state: NameId,
    pub name: NameId,
    /// GuiState's NonInteractable and Idle (enum item ids and numeric values)
    pub non_interactable: EnumItemId,
    pub idle: EnumItemId,
    pub non_interactable_value: u8,
    pub idle_value: u8,
}

/// What the engine keeps of styles beside the instances' own values ([`State::styles`])
pub struct Styles {
    /// The style classes' ids (None: the reflection has no styles)
    pub(crate) names: Option<Names>,
    /// Cached `Interactable` NameId (`NameId::MAX` before install) for the 1-compare guard in `instance::notify_changed`
    pub(crate) interactable: NameId,
    /// Cached `GuiState` NameId, likewise ([`gui_state_changing`])
    pub(crate) gui_state: NameId,
    /// When each rule and derive last moved, and each Folder last moved into or out of a sheet or rule, by a count of such moves: the
    /// order rules entered their lists in. None for one that has not moved since it was made, loaded or copied (it entered with its
    /// tree, in the tree's order).
    entered: FxHashMap<InstanceId, u64>,
    moves: u64,
    /// Rules SetStyleRules left out of their base's list though they stayed its children (until they move)
    stray: FxHashSet<InstanceId>,
    /// The base an InsertStyleRule or SetStyleRules call is changing: its StyleRulesChanged waits for the call's one ([`lists`])
    quiet: Option<InstanceId>,
    /// The styled properties of each class
    pub(crate) styled: Option<Rc<cast::Styled>>,
    /// The pass's changes, store and caches
    pub(crate) pass: resolve::Pass,
    /// The StyleQueries' activation
    pub(crate) queries: query::Queries,
}

impl Default for Styles {
    fn default() -> Self {
        Styles {
            names: None,
            interactable: NameId::MAX,
            gui_state: NameId::MAX,
            entered: FxHashMap::default(),
            moves: 0,
            stray: FxHashSet::default(),
            quiet: None,
            styled: None,
            pass: resolve::Pass::default(),
            queries: query::Queries::default(),
        }
    }
}

impl Styles {
    /// Whether any StyleLink or StyleQuery is currently live (inline guard for property/hierarchy hooks)
    #[inline]
    pub(crate) fn any_live(&self) -> bool {
        self.pass.live || self.queries.live
    }
}

/// Installs the style classes' behaviours and the hooks that keep their lists and note what the pass takes.
pub(crate) fn install(engine: &Rc<Engine>, behaviors: &mut Behaviors) {
    let reflection = &engine.reflection;
    let class = |name: &str| reflection.class_id(name);
    let id = |name: &str| reflection.name_id(name);
    let (
        Some(rule),
        Some(sheet),
        Some(derive),
        Some(query),
        Some(folder),
        Some(link),
        Some(gui_object),
        Some(properties),
        Some(transitions),
        Some(conditions),
        Some(priority),
        Some(style_sheet),
        Some(rules_changed),
    ) = (
        class("StyleRule"),
        class("StyleSheet"),
        class("StyleDerive"),
        class("StyleQuery"),
        class("Folder"),
        class("StyleLink"),
        class("GuiObject"),
        id("PropertiesSerialize"),
        id("PropertyTransitionsSerialize"),
        id("ConditionsSerialize"),
        id("Priority"),
        id("StyleSheet"),
        id("StyleRulesChanged"),
    )
    else {
        return;
    };
    let (Some(selector), Some(selector_error), Some(styled_changed), Some(interactable), Some(gui_state), Some(name)) =
        (id("Selector"), id("SelectorError"), id("StyledPropertiesChanged"), id("Interactable"), id("GuiState"), id("Name"))
    else {
        return;
    };
    let (Some(non_interactable), Some(idle)) = (reflection.enum_item("GuiState", "NonInteractable"), reflection.enum_item("GuiState", "Idle")) else { return };
    let (Some(workspace), Some(starter_gui), Some(lighting), Some(players), Some(core_gui)) =
        (class("Workspace"), class("StarterGui"), class("Lighting"), class("Players"), class("CoreGui"))
    else {
        return;
    };
    let Some(base) = class("StyleBase") else { return };
    let (Some(gui_base), Some(corner), Some(is_active), Some(data_model)) =
        (class("GuiBase2d"), class("UICorner"), id("IsActive"), reflection.k(crate::reflection::KClass::DataModel))
    else {
        return;
    };
    use crate::reflection::K;
    let corners = [K::TopLeftRadius as NameId, K::TopRightRadius as NameId, K::BottomRightRadius as NameId, K::BottomLeftRadius as NameId];
    let names = Names {
        rule,
        sheet,
        derive,
        query,
        folder,
        link,
        gui_object,
        data_model,
        gui_base,
        corner,
        corner_radius: K::CornerRadius as NameId,
        corners,
        is_active,
        places: [workspace, starter_gui, lighting, players, core_gui],
        properties,
        transitions,
        conditions,
        priority,
        style_sheet,
        rules_changed,
        selector,
        selector_error,
        styled_changed,
        interactable,
        gui_state,
        name,
        non_interactable,
        idle,
        non_interactable_value: reflection.enum_item_info(non_interactable).value as u8,
        idle_value: reflection.enum_item_info(idle).value as u8,
    };
    {
        let mut state = engine.state.borrow_mut();
        state.styles.names = Some(names);
        state.styles.interactable = interactable;
        state.styles.gui_state = names.gui_state;
        state.styles.styled = Some(Rc::new(cast::Styled::load(reflection)));
        // (the dom counts StyleLinks, StyleQueries, StyleSheets and StyleRules from here on)
        state.dom.count_of_class(link);
        state.dom.count_of_class(query);
        state.dom.count_of_class(sheet);
        state.dom.count_of_class(rule);
    }
    {
        let mut hooks = engine.hooks.borrow_mut();
        hooks.hierarchy_changed.push(Box::new(hierarchy_changed));
        hooks.instance_freed.push(Box::new(|state, id| {
            let dom = &state.dom;
            let styles = &mut state.styles;
            if !styles.entered.is_empty() || !styles.stray.is_empty() {
                styles.entered.remove(&id);
                styles.stray.remove(&id);
            }
            if styles.pass.live || !styles.pass.store.is_empty() || !styles.pass.rules.is_empty() {
                styles.pass.freed(id);
            }
            if styles.queries.live || !styles.queries.counted.is_empty() {
                styles.queries.freed(dom, id, &mut styles.pass.roots);
            }
        }));
        hooks.add_property_hook_for(&[priority], Box::new(lists::priority_changed));
        hooks.add_property_hook_for(&[selector], Box::new(selector_written));
        hooks.add_styles_live_property_hook(
            &[priority, name, selector, properties, style_sheet, interactable, gui_state, conditions],
            Box::new(property_changed_live),
        );
    }
    lists::install(engine, behaviors, &names, base);
    rules::install(engine, behaviors, &names);
    install_gui_state(behaviors, &names);
}

/// The StyleSheet a rule, a Folder of one or a sheet's derive is in (walking up past rules and Folders); a sheet is its own
pub(super) fn top_sheet(state: &State, names: &Names, mut at: Option<InstanceId>) -> Option<InstanceId> {
    while let Some(here) = at {
        let instance = state.dom.get(here)?;
        if instance.class == names.sheet {
            return Some(here);
        }
        if instance.class != names.rule && instance.class != names.folder && instance.class != names.derive {
            return None;
        }
        at = instance.parent;
    }
    None
}

/// Combined hierarchy hook: list order and what a move changes for the pass.
fn hierarchy_changed(state: &mut State, id: InstanceId, old: Option<InstanceId>, new: Option<InstanceId>) {
    lists::moved(state, id, old, new);
    // (a sheet out of the DataModel that moved, or whose ancestor did, may have come in: the rules a pass left are checked again)
    if !state.styles.pass.away_sheets.is_empty()
        && new.is_some()
        && !state.dom.at(id).children.is_empty()
        && state.styles.names.is_some_and(|names| in_data_model_root(&state.dom, names.data_model, new))
    {
        let dom = &state.dom;
        let pass = &mut state.styles.pass;
        let carried = pass.away_sheets.iter().any(|&sheet| {
            let mut at = Some(sheet);
            while let Some(here) = at {
                if here == id {
                    return true;
                }
                at = dom.get(here).and_then(|instance| instance.parent);
            }
            false
        });
        if carried {
            pass.away_sheets.clear();
            pass.selectors.extend(pass.selectors_away.drain());
        }
    }
    if state.styles.any_live() {
        moved(state, id, old, new);
    }
}

/// Whether `at` (an ancestor) is inside the DataModel
#[inline]
pub(super) fn in_data_model_root(dom: &crate::dom::Dom, data_model: ClassId, mut at: Option<InstanceId>) -> bool {
    while let Some(here) = at {
        let Some(instance) = dom.get(here) else { return false };
        if instance.class == data_model {
            return true;
        }
        at = instance.parent;
    }
    false
}

/// Whether `sheet` is `root` or a descendant of `root`
fn is_at_or_below(state: &State, sheet: InstanceId, root: InstanceId) -> bool {
    let mut at = Some(sheet);
    while let Some(here) = at {
        if here == root {
            return true;
        }
        at = state.dom.get(here).and_then(|instance| instance.parent);
    }
    false
}

/// What a move changes for the pass (only called while a StyleLink or StyleQuery is live)
fn moved(state: &mut State, id: InstanceId, old: Option<InstanceId>, new: Option<InstanceId>) {
    let instance = state.dom.at(id);
    let class = instance.class;
    let has_children = !instance.children.is_empty();
    let Some(names) = state.styles.names else { return };
    if state.styles.queries.live {
        let dom = &state.dom;
        state.styles.queries.moved(dom, &names, id, old, new);
    }
    if !state.styles.pass.live {
        return;
    }
    let (from, to) = if class == names.rule || class == names.derive || class == names.folder {
        (top_sheet(state, &names, old), top_sheet(state, &names, new))
    } else {
        (None, None)
    };
    let dom = &state.dom;
    let pass = &mut state.styles.pass;
    let holds_style = has_children && pass.has_style_ancestor_bit(id.index);
    if holds_style && old != new && (!pass.moved || !pass.links_dirty) {
        if in_data_model_root(dom, names.data_model, old) != in_data_model_root(dom, names.data_model, new) {
            pass.moved = true;
            pass.links_dirty = true;
        } else {
            pass.mark_style_ancestors(dom, new);
        }
    }
    if class == names.link {
        pass.links_dirty = true;
        pass.roots.extend(old);
        pass.roots.extend(new);
        pass.mark_style_ancestors(dom, new);
    } else if class == names.sheet {
        pass.moved = true;
        pass.links_dirty = true;
        pass.sheets.insert(id);
    } else if from.is_some() || to.is_some() {
        pass.sheets.extend(from);
        pass.sheets.extend(to);
        if class == names.rule {
            pass.selectors.insert(id);
        }
    } else if class == names.rule {
        pass.selectors.insert(id);
    } else if pass.full
        || pass.links_dirty
        || !pass.roots.is_empty()
        || holds_style
        || pass.has_link_at_or_above(dom, Some(id))
        || pass.has_link_at_or_above(dom, old)
    {
        pass.roots.insert(id);
    }
}

/// Property-change notification for the style pass and queries (`lists::priority_changed` stays registered on `Priority`).
fn property_changed_live(state: &mut State, id: InstanceId, name: NameId) {
    if state.styled_write {
        // (a GuiState a layer's hook stores on the pass's own change is input state all the same: the state pass takes it)
        let pass = &state.styles.pass;
        if pass.live && !pass.flipping && state.styles.names.as_ref().is_some_and(|names| names.gui_state == name) {
            state.styles.pass.state_roots.insert(id);
        }
        return;
    }
    let Some(names) = state.styles.names else { return };
    // (a query's conditions or name: it is checked again)
    if state.styles.queries.live
        && (name == names.conditions || name == names.name)
        && state.dom.at(id).class == names.query
    {
        state.styles.queries.dirty.insert(id);
    }
    if !state.styles.pass.live {
        return;
    }
    if name == names.name {
        let class = state.dom.at(id).class;
        // (a style instance's name changes nothing: a rule's names only its warnings)
        if class != names.rule && class != names.sheet && class != names.derive && class != names.link && class != names.folder && class != names.query {
            state.styles.pass.roots.insert(id);
        }
    } else if name == names.style_sheet {
        let instance = state.dom.at(id);
        let (class, parent) = (instance.class, instance.parent);
        if class == names.link {
            state.styles.pass.links_dirty = true;
            state.styles.pass.roots.extend(parent);
        } else if class == names.derive {
            let sheet = top_sheet(state, &names, parent);
            state.styles.pass.sheets.extend(sheet);
        }
    } else if name == names.interactable {
        state.styles.pass.roots.insert(id);
    } else if name == names.gui_state {
        // (the input state a layer stores restyles at the frame's state pass, after its PreRender handlers: resolve.rs
        // state_pass; an own Interactable's flip notes its root for the next frame's pass instead)
        if !state.styles.pass.flipping {
            state.styles.pass.state_roots.insert(id);
        }
    } else if name == names.priority || name == names.selector || name == names.properties {
        let class = state.dom.at(id).class;
        if class == names.rule || class == names.derive {
            let sheet = top_sheet(state, &names, Some(id));
            state.styles.pass.sheets.extend(sheet);
        }
    }
}

/// A rule's Selector written: the next pass sets its SelectorError and its nested rules', whether or not a StyleLink exists
/// (measured: tools/parity/probes/style_selector_errors.luau, a rule in a sheet in ReplicatedStorage with no link anywhere)
fn selector_written(state: &mut State, id: InstanceId, _name: NameId) {
    if let Some(names) = state.styles.names
        && state.dom.at(id).class == names.rule
    {
        state.styles.pass.selectors.insert(id);
    }
}

/// A rule's values were set (SetProperty, SetProperties), changed or not: the instances its sheet styles restyle (rules.rs)
pub(crate) fn values_set(state: &mut State, rule: InstanceId) {
    if !state.styles.pass.live {
        return;
    }
    let Some(names) = state.styles.names else { return };
    let sheet = top_sheet(state, &names, Some(rule));
    state.styles.pass.sheets.extend(sheet);
}

/// A tag added or removed (instance.rs add_tag, remove_tag): the instance and its descendants restyle
pub(crate) fn tag_changed(state: &mut State, id: InstanceId) {
    if state.styles.pass.live {
        state.styles.pass.roots.insert(id);
    }
}

/// An attribute changed (instance.rs set_attribute): a rule's or a sheet's is a token, and the sheet's instances restyle
pub(crate) fn attribute_changed(state: &mut State, id: InstanceId) {
    if !state.styles.pass.live {
        return;
    }
    let Some(names) = state.styles.names else { return };
    let class = state.dom.at(id).class;
    if class == names.rule || class == names.sheet {
        let sheet = top_sheet(state, &names, Some(id));
        state.styles.pass.sheets.extend(sheet);
    }
}

/// Before a change of a GuiState a layer stored notifies (instance.rs notify_changed): the stored state `id` had before this
/// frame's first change of it, so the state pass leaves one put back by then alone (resolve.rs state_pass). A pass-driven flip
/// (no stored state before or now) notes nothing: its root always restyles.
pub(crate) fn gui_state_changing(state: &mut State, id: InstanceId, old: Option<&Value>) {
    let pass = &state.styles.pass;
    if !pass.live || pass.flipping || (old.is_none() && state.dom.raw_get(id, state.styles.gui_state).is_none()) {
        return;
    }
    let was = old.cloned().unwrap_or(Value::Nil);
    state.styles.pass.state_was.entry(id).or_insert(was);
}

/// Whether GuiObject `id`'s own Interactable is false or, where its own is not, its styled one (measured in a 0.747 client,
/// ST4b st4_interact, two sessions: a rule's Interactable false makes a button and its child NonInteractable, with Changed
/// "GuiState" on both, the :NonInteractable style, no hover or press; the rule gone, both Idle and hovered again)
#[inline]
fn interactable_off(state: &State, names: &Names, id: InstanceId) -> bool {
    state.dom.raw_get(id, names.interactable).and_then(Value::as_bool) == Some(false)
        || (!state.styles.pass.ni_off.is_empty() && state.styles.pass.ni_off.contains(&id))
}

/// Whether a GuiObject `id` is not Interactable, or one above it is not (own or styled: [`interactable_off`])
pub(crate) fn non_interactable(state: &State, names: &Names, reflection: &Reflection, id: InstanceId) -> bool {
    let mut at = Some(id);
    while let Some(here) = at {
        let instance = state.dom.at(here);
        if reflection.class(instance.class).flags & crate::reflection::class_flags::GUI_OBJECT != 0 && interactable_off(state, names, here) {
            return true;
        }
        at = instance.parent;
    }
    false
}

/// A GuiObject's GuiState: NonInteractable while it or a GuiObject above it is not Interactable (whether shown or not), else the
/// state a layer's input stored (Hover, Press) or Idle. Measured in a 0.747 playing client and its server (roblox-sim, script
/// identity 2; tools/parity/probes/style_gui_state.luau, style_reach.luau, twice on each side): a TextLabel in a Frame that is
/// not Interactable is NonInteractable, and so is a hidden object that is not, or one in a hidden Frame.
pub(crate) fn gui_state(state: &State, reflection: &Reflection, names: &Names, id: InstanceId) -> EnumItemId {
    if non_interactable(state, names, reflection, id) {
        return names.non_interactable;
    }
    match state.dom.raw_get(id, names.gui_state) {
        Some(Value::EnumItem(item)) if *item != names.non_interactable => *item,
        _ => names.idle,
    }
}

/// GuiState's getter (the core's; a GUI layer's input may install its own over it)
fn install_gui_state(behaviors: &mut Behaviors, names: &Names) {
    let names = *names;
    behaviors.add_getter(
        names.gui_object,
        names.gui_state,
        crate::services::getter(move |lua, engine, id| {
            let item = gui_state(&engine.state.borrow(), &engine.reflection, &names, id);
            Ok(crate::lua::enum_item_value(lua, engine, item)?)
        }),
    );
}

/// Before a change of `name` notifies (instance.rs notify_changed): a change of a GuiObject's Interactable changes the GuiState of it
/// and of the GuiObjects below it no further one holds back, each firing Changed "GuiState" before Interactable's own (measured,
/// tools/parity/probes/style_signals.luau "Interactable true": GuiState, then Interactable)
pub(crate) fn before_changed(state: &mut State, reflection: &Reflection, hooks: &Hooks, id: InstanceId, name: NameId, old: Option<&Value>) {
    // (every changed write passes here: one compare for any other property)
    if state.styles.names.as_ref().is_none_or(|names| names.interactable != name) {
        return;
    }
    let Some(names) = state.styles.names else { return };
    if !reflection.class(state.dom.at(id).class).is_a(names.gui_object) {
        return;
    }
    // (a styled Interactable false holds the object NonInteractable whatever its own value does)
    let styled_off = !state.styles.pass.ni_off.is_empty() && state.styles.pass.ni_off.contains(&id);
    let now = state.dom.raw_get(id, names.interactable).and_then(Value::as_bool).unwrap_or(true) && !styled_off;
    let was = old.and_then(Value::as_bool).unwrap_or(true) && !styled_off;
    if now == was {
        return;
    }
    state.styles.pass.flipping = true;
    flip_gui_state(state, reflection, hooks, &names, id);
    state.styles.pass.flipping = false;
}

/// Object `id`'s Interactable (own or styled) flipped: fires Changed "GuiState" on it and on each GuiObject below it whose own
/// Interactable does not keep it NonInteractable either way, in that order; nothing when a GuiObject above it is not Interactable
pub(crate) fn flip_gui_state(state: &mut State, reflection: &Reflection, hooks: &Hooks, names: &Names, id: InstanceId) {
    if state.dom.get(id).is_none() || state.dom.at(id).parent.is_some_and(|parent| non_interactable(state, names, reflection, parent)) {
        return;
    }
    let mut flipped = vec![id];
    let mut stack: Vec<InstanceId> = state.dom.at(id).children.iter().rev().copied().collect();
    while let Some(at) = stack.pop() {
        let instance = state.dom.at(at);
        if reflection.class(instance.class).is_a(names.gui_object) {
            if interactable_off(state, names, at) {
                continue;
            }
            flipped.push(at);
        }
        stack.extend(state.dom.at(at).children.iter().rev().copied());
    }
    for at in flipped {
        core::notify_changed(state, reflection, hooks, at, names.gui_state, None);
    }
}

/// What GetStyled reads for property `name` of `id` (lua/instance.rs): Some(value) for a styled property (the own value where it
/// differs from the class default, else the styled one, else the default; a legacy name's view of it), None for any other property
/// (read as a script reads it)
pub(crate) fn get_styled(state: &State, reflection: &Reflection, hooks: &Hooks, id: InstanceId, name: NameId) -> Option<Option<Value>> {
    let styled = state.styles.styled.as_ref()?;
    let class = state.dom.at(id).class;
    let target = styled.target(reflection, class, name)?;
    let value = match state.styles.names {
        Some(names) => own_or_styled(state, id, view(&names, class, target.name)).cloned(),
        None => own_or_styled(state, id, target.name).cloned(),
    };
    Some(match target.legacy {
        None => value,
        Some(legacy) => {
            let views = hooks.derived.views_for(reflection, class, target.name);
            views.iter().find(|view| view.name == legacy).map(|view| (view.read)(value.as_ref()))
        }
    })
}

/// The property a styled name reads: a UICorner's CornerRadius its TopLeftRadius (as its getter does: services/mod.rs), any other
/// itself
#[inline]
pub(crate) fn view(names: &Names, class: ClassId, name: NameId) -> NameId {
    if name == names.corner_radius && class == names.corner { names.corners[0] } else { name }
}

/// What `GetStyled(name, selector)` reads (lua/instance.rs), `name` given as its text: the instance's own styled value for blank
/// text, a pseudo-instance's for `::Class`, or the error it raises (pseudo.rs)
pub(crate) fn get_styled_at(state: &State, reflection: &Reflection, hooks: &Hooks, id: InstanceId, name: &[u8], selector: &[u8]) -> Result<Option<Value>, String> {
    let (Some(names), Some(styled)) = (state.styles.names, state.styles.styled.as_ref()) else {
        return Err(format!("GetStyled(): Selectors are not supported on class {}", reflection.class(state.dom.at(id).class).name));
    };
    let class = state.dom.at(id).class;
    let entry = state.styles.pass.store.get(&id);
    let target = pseudo::target(reflection, class, reflection.class(class).is_a(names.gui_base), entry.is_some_and(|entry| entry.active), selector)?;
    let read = match &target {
        pseudo::Target::Own => class,
        &pseudo::Target::Pseudo(of, ref name) => {
            if entry.and_then(|entry| entry.pseudo(of)).is_none_or(|held| held.name != *name) {
                let shown = match name {
                    Some(name) => format!("{}#{name}", reflection.class(of).name),
                    None => reflection.class(of).name.to_string(),
                };
                return Err(format!("GetStyled: Selector segment '{shown}' not found (pseudo-instance does not exist)"));
            }
            of
        }
    };
    let text = String::from_utf8_lossy(name);
    let property = reflection.name_id_bytes(name).filter(|&property| reflection.class_property(read, property).is_some());
    let Some(property) = property else {
        return Err(format!("GetStyled: Property '{text}' not found on class '{}'", reflection.class(read).name));
    };
    let Some(target_name) = styled.target(reflection, read, property) else {
        return Err(format!("GetStyled(): Property {text} does not support styling"));
    };
    match target {
        pseudo::Target::Own => Ok(get_styled(state, reflection, hooks, id, property).flatten()),
        pseudo::Target::Pseudo(of, _) => {
            let held = state.styles.pass.store.get(&id).and_then(|entry| entry.pseudo(of)).and_then(|pseudo| pseudo.get(view(&names, of, target_name.name)));
            let value = held.or_else(|| state.dom.defaults.get(of, view(&names, of, target_name.name))).cloned();
            Ok(match target_name.legacy {
                None => value,
                Some(legacy) => hooks.derived.views_for(reflection, of, target_name.name).iter().find(|view| view.name == legacy).map(|view| (view.read)(value.as_ref())),
            })
        }
    }
}

/// The own value of `name` where it differs from the class default, else the styled value, else the default
fn own_or_styled(state: &State, id: InstanceId, name: NameId) -> Option<&Value> {
    let instance = state.dom.at(id);
    let default = state.dom.defaults.get(instance.class, name);
    if let Some(own) = instance.stored(name)
        && !default.is_some_and(|default| default.same(own))
        && !own.is_nil()
    {
        return Some(own);
    }
    state.styles.pass.store.get(&id).and_then(|entry| entry.get(name)).or(default)
}

/// For a layer (a GUI host): the styled value GetStyled reads for property `name` of `id`, where a style gives it: None where the own value
/// differs from the class default (the own value applies), where no rule styles it, and for a name that is no styled property.
///
/// ```ignore
/// let bt = styles::styled(state, id, K::BackgroundTransparency as NameId).or(state.dom.raw_get(id, K::BackgroundTransparency as NameId));
/// ```
#[inline]
pub fn styled(state: &State, id: InstanceId, name: NameId) -> Option<&Value> {
    if state.styles.pass.store.is_empty() {
        return None;
    }
    styled_lookup(state, id, name)
}

#[inline(never)]
fn styled_lookup(state: &State, id: InstanceId, name: NameId) -> Option<&Value> {
    let entry = state.styles.pass.store.get(&id)?;
    let name = if name == crate::reflection::K::CornerRadius as NameId {
        let instance = state.dom.at(id);
        state.styles.names.as_ref().map_or(name, |names| view(names, instance.class, name))
    } else {
        name
    };
    let value = entry.get(name)?;
    let instance = state.dom.at(id);
    match instance.stored(name) {
        Some(own) if !own.is_nil() && !state.dom.defaults.get(instance.class, name).is_some_and(|default| default.same(own)) => None,
        _ => Some(value),
    }
}

/// For a layer (a GUI host): the pseudo-instances the rules give `id` (`Frame::UICorner`), by class, each with its styled values
/// (a property they leave reads the class's default). Lay out and draw each as a child of its class, after the instance's real
/// children; a real child of the same class wins (measured for a UISizeConstraint, style_pseudo.luau). A change reaches
/// `hooks.property_changed` with [`State::styled_write`] and [`State::styled_pseudo`] raised (`Parent` for one made or gone).
///
/// ```ignore
/// for pseudo in styles::pseudo(state, id) { layout.add_component(pseudo.class, &pseudo.values); }
/// ```
#[inline]
/// Whether the styles pass keeps anything for any instance (pseudo-instances included): none in a world without styled GUI
pub(crate) fn has_pseudo(state: &State) -> bool {
    !state.styles.pass.store.is_empty()
}

pub fn pseudo(state: &State, id: InstanceId) -> &[Pseudo] {
    if state.styles.pass.store.is_empty() {
        return &[];
    }
    pseudo_lookup(state, id)
}

#[inline(never)]
fn pseudo_lookup(state: &State, id: InstanceId) -> &[Pseudo] {
    match state.styles.pass.store.get(&id) {
        Some(entry) => &entry.pseudo,
        None => &[],
    }
}

/// For a layer: `id`'s AbsoluteSize changed (the layer stores it, `dom.raw_get(id, AbsoluteSize)`), which the StyleQueries under it
/// compare at the next pass. Plain ree lays nothing out: a client's queries compare the class's AbsoluteSize (0 x 0, a ScreenGui's
/// 800 x 600), a server's 0 x 0 (query.rs). One branch while no StyleQuery exists.
#[inline]
pub fn size_changed(state: &mut State, id: InstanceId) {
    if !state.styles.queries.live {
        return;
    }
    size_changed_live(state, id);
}

#[inline(never)]
fn size_changed_live(state: &mut State, id: InstanceId) {
    let Some(names) = state.styles.names.as_ref() else { return };
    if !state.styles.queries.full && !state.styles.queries.has_descendant(id) {
        return;
    }
    let Some(instance) = state.dom.get(id) else { return };
    if instance.children.is_empty() {
        return;
    }
    let query = names.query;
    for &child in instance.children.iter() {
        if state.dom.at(child).class == query {
            state.styles.queries.dirty.insert(child);
        }
    }
}

/// A tree that entered without the hierarchy's hooks (loopback's join and its imports' copies, made in place): what is below `id`
/// restyles, and the queries are checked again
pub(crate) fn attached(state: &mut State, id: InstanceId) {
    if state.styles.queries.live {
        state.styles.queries.full = true;
    }
    if state.styles.pass.live {
        let Some(names) = state.styles.names else { return };
        let enclosing = top_sheet(state, &names, Some(id));
        let mut invalidated: Vec<InstanceId> = Vec::new();
        for cascade in state.styles.pass.cascades.values() {
            for &(sheet, _) in &cascade.members {
                if is_at_or_below(state, sheet, id) {
                    invalidated.push(sheet);
                }
            }
        }
        let pass = &mut state.styles.pass;
        pass.roots.insert(id);
        pass.moved = true;
        pass.links_dirty = true;
        pass.sheets.extend(enclosing);
        pass.sheets.extend(invalidated);
    }
}

/// Whether a link reaches `id` as the last pass found it (the extra a styled instance's calls cost: cost.rs)
pub(crate) fn reached(state: &State, id: InstanceId) -> bool {
    !state.styles.pass.store.is_empty() && state.styles.pass.store.contains_key(&id)
}
