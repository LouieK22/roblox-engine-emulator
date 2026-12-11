//! The style pass: once a frame it takes what changed since the last one and gives each instance it reaches the values its
//! rules resolve to (the styled store GetStyled reads), with the signals that say so.
//!
//! Measured in a 0.747 playing client and its server (roblox-sim, script identity 2; tools/parity/probes/style_*.luau, twice on
//! each side; docs/engine.md "Styles"):
//!
//! - **Reach.** From an instance up: at each ancestor (the instance itself first), its first StyleLink child; when that link's
//!   StyleSheet is set and in the DataModel, that sheet alone styles the instance (a further link does not fill in what it
//!   leaves), else the walk goes on up (a later sibling link is never looked at). The link's parent is the scope root. Only an
//!   instance in the DataModel under the Workspace, StarterGui, Lighting, Players or CoreGui is styled (CoreGui: a client at
//!   identity 8 and Studio's edit session, style_edit_places), and only a class with styled properties (cast.rs).
//! - **The cascade.** A sheet's derived sheets first, in derive order, each its own derives first and each once (a cycle and a
//!   sheet outside the DataModel are left out), then its own rules; each rule followed by its nested rules, depth-first. For each
//!   property the last matching rule that sets it with a value that casts wins (no specificity); a value that does not cast
//!   warns `Failed to apply StyleRule property '<p>' from '<rule>': <reason>` at each pass that restyles the instance.
//! - **Tokens.** A `$Name` value reads attribute Name of the rule, its ancestor rules nearest first, its own sheet, then the
//!   sheets that sheet derives from (a later derive first, each with its own derives); a value that is a token reads on, a
//!   loop stays the first text, a token found nowhere stays its text.
//! - **Signals.** The pass fires StyledPropertiesChanged on each instance it restyled (in reach before or after), then
//!   GetStyledPropertyChangedSignal's signals in the order they were made: each whose styled value changed, every one when the
//!   instance entered or left every link's reach (one that goes from one link's reach to another's, its link's sheet changing or
//!   another link taking it, fires those of the values that changed alone: style_link_signals.luau). Deferred: on a playing client the pass runs after the render-step bindings and the
//!   tween step, before RenderStepped, and its signals come after the PreRender handlers, after the tween step's events and before
//!   what those handlers deferred (Studio's edit session alike: style_edit_points); on a server it runs after the task.wait / task.delay
//!   resumptions, before the deferred threads they leave, and its signals come after the Heartbeat handlers (scheduler.rs).
//! - SelectorError is set at the pass, link or none, for each rule of a sheet in the DataModel whose selector, place or
//!   ancestor rule changed (Changed fires where it changes); a rule of a sheet out of the DataModel, or of none (in a Folder, the
//!   Workspace, a StyleLink), keeps its own until its sheet comes in (style_selector_errors.luau).
//! - **ST3:** a group ending `::Class` styles the pseudo-instance of that class its element has ([`super::pseudo`]); a value with
//!   a transition moves to its new value over passes ([`super::transition`]); `@Name` matches an active StyleQuery child as the
//!   last pass left them ([`super::query`]).
//!
//! Cost: nothing runs while no StyleLink exists but a written or moved rule's SelectorError, and a frame with nothing changed
//! costs a few branches. A pass restyles the
//! instances below the changes it takes (a tree, a tag, a name or a state change: that instance and its descendants; a rule,
//! derive or token change: the instances whose link's sheet holds it), each against the rules its class, name or tags can
//! match (Cascade's index by the last segment). The pass charges no script: only the calls are priced.

use std::cell::Cell;
use std::rc::Rc;

use rustc_hash::{FxHashMap, FxHashSet};

use super::{
    Names,
    cast::{self, Cast, Styled},
    codec::{self, DEFAULT_TRANSITION, Held},
    lists::{derives_of, rules_of},
    pseudo::Pseudo,
    selector::{self, Element, Group, Selector},
    transition::{self, Running, Timing},
};
use crate::{ClassId, Engine, InstanceId, NameId, Reflection, State, instance as core, value::{Str, Value}};

/// Pre-cast values and warnings for one `(StyleRule, ClassId)` pair (valid for the lifetime of its [`Cascade`]).
struct RuleApplied {
    /// Sorted by `NameId`, last property wins within the rule (UICorner `CornerRadius` already expanded to its four corners).
    values: Box<[(NameId, Value)]>,
    /// Failed casts in original `rule.props` order: `(prop_index, reason)`.
    warns: Box<[(u32, Box<str>)]>,
}

/// A rule's value under a name, its token resolved for the rule
#[derive(Clone, Debug)]
pub(crate) struct Prop {
    /// The name as the rule holds it (the warning's)
    pub written: Str,
    pub name: Option<NameId>,
    pub value: Value,
}

/// A group that styles a pseudo-instance: the group up to its element, and the pseudo-instance's class (a name on the pseudo
/// segment, its own or one a nested rule merged in, filters nothing: measured, style_pseudo_edges.luau)
#[derive(Clone, Debug)]
pub(crate) struct PseudoGroup {
    pub group: Group,
    pub class: ClassId,
    /// The class's place in `selector::PSEUDO_CLASSES` (a bit of `pseudo::takes`)
    pub index: u8,
    /// The name it gives the pseudo-instance (a UIStroke's or UIShadow's: `selector::PSEUDO_NAMED`)
    pub name: Option<Str>,
}

/// A rule as a cascade applies it
pub(crate) struct Compiled {
    pub rule: InstanceId,
    /// The groups that style the matched instance
    pub groups: Box<[Group]>,
    /// The groups that style a pseudo-instance of it
    pub pseudo: Box<[PseudoGroup]>,
    pub props: Box<[Prop]>,
    pub transitions: Rc<transition::Compiled>,
    /// Per-class pre-cast property results for this rule (typically 1-4 classes)
    applied: std::cell::RefCell<Vec<(ClassId, RuleApplied)>>,
}

/// A linked sheet's rules in cascade order, indexed by what their groups' last segment names
#[derive(Default)]
pub(crate) struct Cascade {
    /// The sheets it read and whether each was in the DataModel then (a move of one outside the pass's hooks drops it)
    pub members: Vec<(InstanceId, bool)>,
    pub rules: Vec<Compiled>,
    /// A rule of it has a transition (the instances it styles keep their matched rules for them)
    pub transitions: bool,
    /// A rule of it styles a pseudo-instance
    pub pseudo: bool,
    /// A rule of it matches a `:State` selector (walk tracks DFS `NonInteractable` state only then)
    pub states: bool,
    by_name: FxHashMap<Str, Vec<u32>>,
    by_tag: FxHashMap<Str, Vec<u32>>,
    by_class: FxHashMap<ClassId, Vec<u32>>,
    any: Vec<u32>,
    /// By class: the sorted union of `by_class` over the class and its superclasses, and `any`
    classes: std::cell::RefCell<FxHashMap<ClassId, Rc<[u32]>>>,
}

impl Cascade {
    fn index(&mut self) {
        for (index, rule) in self.rules.iter().enumerate() {
            let index = index as u32;
            self.transitions |= !rule.transitions.is_empty();
            self.pseudo |= !rule.pseudo.is_empty();
            for group in rule.groups.iter().chain(rule.pseudo.iter().map(|pseudo| &pseudo.group)) {
                if !self.states && group.segments.iter().any(|segment| segment.states != 0) {
                    self.states = true;
                }
                let Some(target) = group.target() else { continue };
                let list = if let Some(name) = &target.name {
                    self.by_name.entry(name.clone()).or_default()
                } else if let Some(tag) = target.tags.first() {
                    self.by_tag.entry(tag.clone()).or_default()
                } else if let Some(class) = target.class {
                    self.by_class.entry(class).or_default()
                } else {
                    &mut self.any
                };
                if list.last() != Some(&index) {
                    list.push(index);
                }
            }
        }
    }

    /// The rules whose class part `class` can match (and those with none), in cascade order
    fn class_rules(&self, reflection: &Reflection, class: ClassId) -> Rc<[u32]> {
        if let Some(found) = self.classes.borrow().get(&class) {
            return found.clone();
        }
        let mut found: Vec<u32> = self.any.clone();
        let mut at = Some(class);
        while let Some(id) = at {
            if let Some(list) = self.by_class.get(&id) {
                found.extend_from_slice(list);
            }
            at = reflection.class(id).superclass;
        }
        found.sort_unstable();
        found.dedup();
        let found: Rc<[u32]> = found.into();
        self.classes.borrow_mut().insert(class, found.clone());
        found
    }

    /// Merges name/tag rules into `out` when any match `name` or `tags`, returning `true` if `out` was populated
    /// (and `false` when `base` alone is the exact candidate list, avoiding a copy).
    #[inline]
    fn extra_candidates(&self, base: &[u32], instance: &crate::dom::Instance, out: &mut Vec<u32>) -> bool {
        if self.by_name.is_empty() && self.by_tag.is_empty() {
            return false;
        }
        let name_list = if self.by_name.is_empty() { None } else { self.by_name.get(&instance.name) };
        let tags: &[Str] = if !self.by_tag.is_empty() && instance.has_cold() { &instance.cold().tags } else { &[] };
        if name_list.is_none() && tags.is_empty() {
            return false;
        }
        let mut more = false;
        if let Some(list) = name_list {
            out.clear();
            out.extend_from_slice(base);
            out.extend_from_slice(list);
            more = true;
        }
        for tag in tags {
            if let Some(list) = self.by_tag.get(tag) {
                if !more {
                    out.clear();
                    out.extend_from_slice(base);
                    more = true;
                }
                out.extend_from_slice(list);
            }
        }
        if more {
            out.sort_unstable();
            out.dedup();
        }
        more
    }
}

/// A rule's parse and values as last read, kept while its Selector and PropertiesSerialize hold the same bytes (Str::ptr_eq)
#[derive(Default)]
pub(crate) struct RuleCache {
    selector: Option<(Str, Rc<Selector>)>,
    props: Option<(Str, Rc<[(Str, Value)]>)>,
    transitions: Option<(Str, Rc<transition::Compiled>)>,
}

/// An instance's styled values and the link they came from
#[derive(Clone, Debug)]
pub(crate) struct Entry {
    pub link: InstanceId,
    /// 64-bit bloom mask of styled `NameId`s in `values` (`1u64 << (name & 63)`): rejects unstyled reads in 2 instructions
    pub mask: u64,
    /// By name id (where a transition runs, the value it is at)
    pub values: Vec<(NameId, Value)>,
    /// Its pseudo-instances, by class
    pub pseudo: Vec<Pseudo>,
    /// It has active styles (GetStyled's selector reads it): a rule matched it, or its link's whole reach was styled (its sheet
    /// set or changed), since it came into reach (measured, style_pseudo_edges.luau: a Frame that entered under a link and that
    /// no rule matches has none)
    pub active: bool,
}

impl Entry {
    #[inline]
    pub fn name_bit(name: NameId) -> u64 {
        1u64 << (name & 63)
    }

    #[inline]
    pub fn compute_mask(values: &[(NameId, Value)]) -> u64 {
        let mut mask = 0u64;
        for &(name, _) in values {
            mask |= Self::name_bit(name);
        }
        mask
    }

    #[inline]
    pub fn new(link: InstanceId, values: Vec<(NameId, Value)>, pseudo: Vec<Pseudo>, active: bool) -> Entry {
        let mask = Self::compute_mask(&values);
        Entry { link, mask, values, pseudo, active }
    }

    #[inline]
    pub fn recompute_mask(&mut self) {
        self.mask = Self::compute_mask(&self.values);
    }

    #[inline]
    pub fn get(&self, name: NameId) -> Option<&Value> {
        if self.mask & Self::name_bit(name) == 0 {
            return None;
        }
        get(&self.values, name)
    }

    #[inline]
    pub fn pseudo(&self, class: ClassId) -> Option<&Pseudo> {
        self.pseudo.iter().find(|pseudo| pseudo.class == class)
    }

    /// The values of the instance's own properties (None) or of its pseudo-instance of a class
    fn values_of_mut(&mut self, of: Option<ClassId>) -> Option<&mut Vec<(NameId, Value)>> {
        match of {
            None => Some(&mut self.values),
            Some(class) => self.pseudo.iter_mut().find(|pseudo| pseudo.class == class).map(|pseudo| &mut pseudo.values),
        }
    }
}

/// Per-instance styled store keyed by arena slot (`InstanceId::index`) with dense contiguous entries.
/// Empty runs allocate nothing; lookups take two array loads and a generation check with zero hashing.
#[derive(Default)]
pub(crate) struct StyleStore {
    sparse: Vec<u32>,
    entries: Vec<(InstanceId, Entry)>,
}

impl StyleStore {
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    #[inline]
    pub fn get(&self, id: &InstanceId) -> Option<&Entry> {
        let idx = *self.sparse.get(id.index as usize)? as usize;
        let (stored, entry) = self.entries.get(idx)?;
        if *stored == *id { Some(entry) } else { None }
    }

    #[inline]
    pub fn get_mut(&mut self, id: &InstanceId) -> Option<&mut Entry> {
        let idx = *self.sparse.get(id.index as usize)? as usize;
        let (stored, entry) = self.entries.get_mut(idx)?;
        if *stored == *id { Some(entry) } else { None }
    }

    #[inline]
    pub fn contains_key(&self, id: &InstanceId) -> bool {
        self.get(id).is_some()
    }

    pub fn insert(&mut self, id: InstanceId, entry: Entry) -> Option<Entry> {
        let slot = id.index as usize;
        if let Some(&idx) = self.sparse.get(slot)
            && let Some((stored, held)) = self.entries.get_mut(idx as usize)
        {
            if *stored == id {
                return Some(std::mem::replace(held, entry));
            }
            *stored = id;
            *held = entry;
            return None;
        }
        if slot >= self.sparse.len() {
            self.sparse.resize(slot + 1, u32::MAX);
        }
        let idx = self.entries.len() as u32;
        self.entries.push((id, entry));
        self.sparse[slot] = idx;
        None
    }

    pub fn remove(&mut self, id: &InstanceId) -> Option<Entry> {
        let slot = id.index as usize;
        let idx = *self.sparse.get(slot)? as usize;
        if self.entries.get(idx).is_none_or(|(stored, _)| *stored != *id) {
            return None;
        }
        self.sparse[slot] = u32::MAX;
        let (_, removed) = self.entries.swap_remove(idx);
        if let Some((moved, _)) = self.entries.get(idx) {
            self.sparse[moved.index as usize] = idx as u32;
        } else if self.entries.is_empty() {
            self.sparse.clear();
        }
        Some(removed)
    }

    pub fn keys(&self) -> impl Iterator<Item = &InstanceId> {
        self.entries.iter().map(|(id, _)| id)
    }
}

/// A value by name in a sorted list
#[inline]
fn get(values: &[(NameId, Value)], name: NameId) -> Option<&Value> {
    values.binary_search_by_key(&name, |(id, _)| *id).ok().map(|index| &values[index].1)
}

/// Sets (Some) or removes (None) a value by name in a sorted list
fn put(values: &mut Vec<(NameId, Value)>, name: NameId, value: Option<Value>) {
    if let Some(value) = value {
        if values.last().is_none_or(|(last, _)| *last < name) {
            values.push((name, value));
            return;
        }
        match values.binary_search_by_key(&name, |(id, _)| *id) {
            Ok(index) => values[index].1 = value,
            Err(index) => values.insert(index, (name, value)),
        }
    } else if let Ok(index) = values.binary_search_by_key(&name, |(id, _)| *id) {
        values.remove(index);
    }
}

/// A running transition's key: the instance, its pseudo-instance's class (None: its own property), the property
pub(crate) type RunKey = (InstanceId, Option<ClassId>, NameId);

/// Running transitions kept in exact start order so [`step`] iterates without allocating or sorting,
/// while point lookups, frees, and per-instance removal stay O(1) when an instance has none.
#[derive(Default)]
pub(crate) struct RunningSet {
    slots: Vec<Option<Running>>,
    by_key: FxHashMap<RunKey, usize>,
    per_instance: FxHashMap<InstanceId, u32>,
    live: usize,
    /// True if any instance has >1 running transition (conservatively cleared when `live == 0`)
    multi_instance: bool,
}

impl RunningSet {
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.live == 0
    }

    #[allow(dead_code)]
    #[inline]
    pub fn len(&self) -> usize {
        self.live
    }

    #[inline]
    pub fn get(&self, key: &RunKey) -> Option<&Running> {
        self.by_key.get(key).and_then(|&idx| self.slots[idx].as_ref())
    }

    pub fn insert(&mut self, key: RunKey, running: Running) {
        let idx = self.slots.len();
        self.slots.push(Some(running));
        if let Some(old_idx) = self.by_key.insert(key, idx) {
            self.slots[old_idx] = None;
        } else {
            self.live += 1;
            let count = self.per_instance.entry(key.0).or_default();
            *count += 1;
            if *count > 1 {
                self.multi_instance = true;
            }
        }
    }

    pub fn remove(&mut self, key: &RunKey) {
        let Some(idx) = self.by_key.remove(key) else { return };
        self.slots[idx] = None;
        self.live -= 1;
        self.dec_instance(key.0);
        if self.live == 0 {
            self.slots.clear();
            self.multi_instance = false;
        }
    }

    #[inline]
    fn remove_slot(&mut self, idx: usize, key: RunKey) {
        self.slots[idx] = None;
        if self.by_key.remove(&key).is_some() {
            self.live -= 1;
            self.dec_instance(key.0);
        }
    }

    #[inline]
    fn dec_instance(&mut self, id: InstanceId) {
        if let std::collections::hash_map::Entry::Occupied(mut entry) = self.per_instance.entry(id) {
            let count = entry.get_mut();
            *count = count.saturating_sub(1);
            if *count == 0 {
                entry.remove();
            }
        }
    }

    pub fn remove_instance(&mut self, id: InstanceId) {
        if self.live == 0 || self.per_instance.remove(&id).is_none() {
            return;
        }
        let mut removed = 0usize;
        self.by_key.retain(|key, &mut idx| {
            if key.0 == id {
                self.slots[idx] = None;
                removed += 1;
                false
            } else {
                true
            }
        });
        self.live -= removed;
        if self.live == 0 {
            self.slots.clear();
            self.multi_instance = false;
        }
    }

    pub fn retain_for_instance(&mut self, id: InstanceId, keep: impl Fn(Option<ClassId>) -> bool) {
        if self.live == 0 || !self.per_instance.contains_key(&id) {
            return;
        }
        let mut removed = 0usize;
        self.by_key.retain(|key, &mut idx| {
            if key.0 == id && !keep(key.1) {
                self.slots[idx] = None;
                removed += 1;
                false
            } else {
                true
            }
        });
        if removed == 0 {
            return;
        }
        self.live -= removed;
        if let std::collections::hash_map::Entry::Occupied(mut entry) = self.per_instance.entry(id) {
            let left = entry.get().saturating_sub(removed as u32);
            if left == 0 {
                entry.remove();
            } else {
                *entry.get_mut() = left;
            }
        }
        if self.live == 0 {
            self.slots.clear();
            self.multi_instance = false;
        }
    }

    fn maybe_compact(&mut self) {
        if self.live == 0 {
            self.slots.clear();
            self.multi_instance = false;
            return;
        }
        if self.slots.len() > self.live.saturating_mul(2) + 64 {
            let mut write = 0usize;
            for read in 0..self.slots.len() {
                if let Some(running) = self.slots[read].take() {
                    let key = (running.id, running.pseudo, running.name);
                    self.slots[write] = Some(running);
                    if let Some(entry) = self.by_key.get_mut(&key) {
                        *entry = write;
                    }
                    write += 1;
                }
            }
            self.slots.truncate(write);
        }
    }
}

/// Reusable per-pass scratch buffers kept on [`Pass`] across frames to eliminate steady-state heap allocations.
#[derive(Default)]
pub(crate) struct PassScratch {
    changes: Vec<Change>,
    change_names: Vec<NameId>,
    change_pseudo: Vec<(ClassId, NameId)>,
    own_buf: Vec<(NameId, Value)>,
    pseudo_buf: Vec<Pseudo>,
    pseudo_pool: Vec<Vec<(NameId, Value)>>,
    pseudo_made: Vec<ClassId>,
    candidates: Vec<u32>,
    ni_path: Vec<(InstanceId, bool)>,
    walk_stack: Vec<(InstanceId, Option<u32>, bool, usize)>,
    signal_buf: Vec<(NameId, crate::signal::SignalId)>,
    settle_names: Vec<NameId>,
    /// The pseudo classes each element class takes (`pseudo::takes`), by class id; `u16::MAX` not looked up yet
    takes: Vec<u16>,
}

impl PassScratch {
    /// The pseudo classes an element of `class` takes, looked up once per class
    #[inline]
    fn takes(&mut self, reflection: &Reflection, class: ClassId) -> u16 {
        let at = class as usize;
        if let Some(&bits) = self.takes.get(at)
            && bits != u16::MAX
        {
            return bits;
        }
        if self.takes.len() <= at {
            self.takes.resize(reflection.classes.len().max(at + 1), u16::MAX);
        }
        let bits = super::pseudo::takes(reflection, class);
        self.takes[at] = bits;
        bits
    }

    fn reset_for_pass(&mut self) {
        self.changes.clear();
        self.change_names.clear();
        self.change_pseudo.clear();
        self.own_buf.clear();
        for mut old in self.pseudo_buf.drain(..) {
            old.values.clear();
            self.pseudo_pool.push(old.values);
        }
        self.pseudo_made.clear();
        self.candidates.clear();
        self.ni_path.clear();
        self.walk_stack.clear();
        self.signal_buf.clear();
        self.settle_names.clear();
    }

    fn release(&mut self) {
        *self = Self::default();
    }
}

/// The signals a client's passes owe an instance this frame: whether it entered or left a link's reach, the styled names changed
pub(crate) struct HeldSignals {
    id: InstanceId,
    reach: bool,
    names: Vec<NameId>,
}

/// What the pass keeps between frames ([`super::Styles::pass`])
#[derive(Default)]
pub(crate) struct Pass {
    /// A StyleLink exists (the dom's count, at the last pass): the hooks note changes only then
    pub live: bool,
    /// Restyle everything a link reaches (the first pass with a link, the last without one)
    pub full: bool,
    /// Instances whose subtree restyles (moved, renamed, tagged, a state or a link's sheet changed)
    pub roots: FxHashSet<InstanceId>,
    /// Instances whose GuiState a layer's input stored: restyled by the frame's state pass, after its PreRender handlers
    /// ([`state_pass`]), not by the frame's pass
    pub state_roots: FxHashSet<InstanceId>,
    /// GuiObjects whose styled Interactable is false (as the last pass left them): a change of it flips their GuiState
    pub ni_off: FxHashSet<InstanceId>,
    /// An own Interactable's flip is notifying its GuiState changes (its own root restyles them: no state root)
    pub flipping: bool,
    /// The stored GuiState each state root had before this frame's first change of it (Nil: none): one back at it by the state
    /// pass is not restyled ([`state_pass`]; a pass-driven flip notes none, so its root always restyles)
    pub state_was: FxHashMap<InstanceId, Value>,
    /// A client's signals this frame's passes owe, one entry an instance ([`release`]); `held_at` indexes it
    pub held: Vec<HeldSignals>,
    pub held_at: FxHashMap<InstanceId, usize>,
    /// Sheets whose rules, derives or tokens changed: the instances of every link whose cascade holds one restyle
    pub sheets: FxHashSet<InstanceId>,
    /// Rules whose Selector was written or that moved (their SelectorError, and their nested rules')
    pub selectors: FxHashSet<InstanceId>,
    /// Rules of a sheet out of the DataModel whose SelectorError a pass left as it was, and those sheets: a move of a sheet or of
    /// an ancestor of one takes the rules back into `selectors` (mod.rs `hierarchy_changed`)
    pub selectors_away: FxHashSet<InstanceId>,
    pub away_sheets: FxHashSet<InstanceId>,
    /// A cascade member sheet may have entered or left the DataModel through a move
    pub moved: bool,
    /// A StyleLink or StyleSheet moved/changed (or StyleLink count changed): rebuild `first_links` and `links`
    pub links_dirty: bool,
    /// StyleLink count observed at the last pass (catches cloned/freed links without hierarchy hooks)
    pub last_link_count: usize,
    /// StyleSheet count observed at the last pass (catches cloned/freed sheets without hierarchy hooks)
    pub last_sheet_count: usize,
    /// Dense slot bitset of strict ancestors of live StyleLinks and StyleSheets (rebuilt on link/sheet pass)
    pub style_ancestor_bits: Vec<u64>,
    /// Dense slot bitset mirroring `first_links` keys (parents holding at least one StyleLink child)
    pub link_parent_bits: Vec<u64>,
    pub store: StyleStore,
    pub rules: FxHashMap<InstanceId, RuleCache>,
    /// By linked sheet
    pub cascades: FxHashMap<InstanceId, Rc<Cascade>>,
    /// Each parent's first StyleLink child (persisted across frames; rebuilt when `full || links_dirty`)
    pub first_links: FxHashMap<InstanceId, InstanceId>,
    /// Each link's sheet as the last pass found it (None: no sheet in the DataModel)
    pub links: FxHashMap<InstanceId, Option<InstanceId>>,
    /// The transitions running, in the order they started in (their steps' signals follow it)
    pub running: RunningSet,
    /// The pseudo-instance classes' defaults are made
    pub defaults: bool,
    /// Reusable pass scratch buffers
    scratch: PassScratch,
}

impl Pass {
    /// Whether the pass has anything to do (the per-frame check, after [`Pass::live`] is current)
    pub fn calm(&self) -> bool {
        !self.full && !self.links_dirty && self.roots.is_empty() && self.sheets.is_empty() && self.selectors.is_empty() && !self.moved && self.running.is_empty()
    }

    #[inline]
    pub fn has_style_ancestor_bit(&self, slot: u32) -> bool {
        let word = (slot >> 6) as usize;
        self.style_ancestor_bits.get(word).is_some_and(|&bits| (bits & (1u64 << (slot & 63))) != 0)
    }

    #[inline]
    fn set_bit(bits: &mut Vec<u64>, slot: u32) {
        let word = (slot >> 6) as usize;
        if word >= bits.len() {
            bits.resize(word + 1, 0);
        }
        bits[word] |= 1u64 << (slot & 63);
    }

    /// Marks `at` and all its ancestors in `style_ancestor_bits` (for same-frame multi-hop moves of a container holding a link/sheet).
    pub fn mark_style_ancestors(&mut self, dom: &crate::dom::Dom, mut at: Option<InstanceId>) {
        while let Some(here) = at {
            Self::set_bit(&mut self.style_ancestor_bits, here.index);
            at = dom.get(here).and_then(|instance| instance.parent);
        }
    }

    /// Whether `at` or any of its ancestors currently holds a StyleLink child (`first_links`).
    #[inline]
    pub fn has_link_at_or_above(&self, dom: &crate::dom::Dom, mut at: Option<InstanceId>) -> bool {
        if self.first_links.is_empty() {
            return false;
        }
        while let Some(here) = at {
            let word = (here.index >> 6) as usize;
            if self.link_parent_bits.get(word).is_some_and(|&bits| (bits & (1u64 << (here.index & 63))) != 0)
                && self.first_links.contains_key(&here)
            {
                return true;
            }
            at = dom.get(here).and_then(|instance| instance.parent);
        }
        false
    }

    /// Rebuilds `style_ancestor_bits` from all live StyleLinks and StyleSheets, and `link_parent_bits` from `first_links`.
    pub fn rebuild_ancestor_bits(&mut self, dom: &crate::dom::Dom, names: &Names) {
        self.style_ancestor_bits.fill(0);
        for class in [names.link, names.sheet] {
            if let Some(slots) = dom.tracked_slots(class) {
                for &slot in slots {
                    if let Some(id) = dom.id_at_slot(slot) {
                        let mut at = dom.at(id).parent;
                        while let Some(here) = at {
                            Self::set_bit(&mut self.style_ancestor_bits, here.index);
                            at = dom.get(here).and_then(|instance| instance.parent);
                        }
                    }
                }
            }
        }
        self.link_parent_bits.fill(0);
        for &parent in self.first_links.keys() {
            Self::set_bit(&mut self.link_parent_bits, parent.index);
        }
    }

    /// Forgets an instance freed
    pub fn freed(&mut self, id: InstanceId) {
        self.store.remove(&id);
        self.rules.remove(&id);
        if self.links.remove(&id).is_some() || self.first_links.contains_key(&id) || self.cascades.remove(&id).is_some() {
            self.links_dirty = true;
            self.moved = true;
        }
        self.roots.remove(&id);
        self.state_roots.remove(&id);
        self.state_was.remove(&id);
        self.ni_off.remove(&id);
        self.selectors.remove(&id);
        self.selectors_away.remove(&id);
        self.away_sheets.remove(&id);
        self.sheets.remove(&id);
        self.running.remove_instance(id);
    }
}

/// Whether `id` is in the DataModel `game`
fn in_data_model(state: &State, id: InstanceId, game: InstanceId) -> bool {
    let mut at = Some(id);
    while let Some(here) = at {
        if here == game {
            return true;
        }
        at = state.dom.get(here).and_then(|instance| instance.parent);
    }
    false
}

/// A link's sheet: its StyleSheet if that is a sheet in the DataModel
fn link_sheet(state: &State, names: &Names, link: InstanceId, game: InstanceId) -> Option<InstanceId> {
    let sheet = state.dom.raw_get(link, names.style_sheet).and_then(Value::as_instance)?;
    let instance = state.dom.get(sheet)?;
    (instance.class == names.sheet && in_data_model(state, sheet, game)).then_some(sheet)
}

/// The GuiState matching reads using the DFS walk's O(1) `NonInteractable` path state
struct WalkStates<'a> {
    names: &'a Names,
    reflection: &'a Reflection,
    /// Active DFS path from walk root to current instance: `(id, non_interactable)`
    path: &'a [(InstanceId, bool)],
    /// Cached default GuiState value for the most recently queried class
    default_gui_state: Cell<(ClassId, u8)>,
}

impl Element for WalkStates<'_> {
    #[inline]
    fn state(&self, state: &State, id: InstanceId) -> Option<u8> {
        let inst = state.dom.at(id);
        let class = inst.class;
        if self.reflection.class(class).flags & crate::reflection::class_flags::GUI_OBJECT == 0 {
            return None;
        }
        let ni = if let Some(&(last_id, last_ni)) = self.path.last()
            && last_id == id
        {
            last_ni
        } else if let Some(&(_, found_ni)) = self.path.iter().rev().find(|&&(at, _)| at == id) {
            found_ni
        } else {
            super::non_interactable(state, self.names, self.reflection, id)
        };
        if ni {
            return Some(self.names.non_interactable_value);
        }
        match inst.stored(self.names.gui_state) {
            Some(Value::EnumItem(item)) if *item != self.names.non_interactable => Some(self.reflection.enum_item_info(*item).value as u8),
            Some(_) => Some(self.names.idle_value),
            None => {
                let (cached_class, cached_val) = self.default_gui_state.get();
                if cached_class == class {
                    return Some(cached_val);
                }
                let val = match state.dom.defaults.get(class, self.names.gui_state) {
                    Some(Value::EnumItem(item)) if *item != self.names.non_interactable => self.reflection.enum_item_info(*item).value as u8,
                    _ => self.names.idle_value,
                };
                self.default_gui_state.set((class, val));
                Some(val)
            }
        }
    }
}

/// Active StyleLink resolved once per scope root during [`Cx::walk`]
struct WalkLink {
    link: InstanceId,
    root: InstanceId,
    cascade: Rc<Cascade>,
    affected: bool,
    /// The link's whole reach is styled this pass (its cascade or sheet changed): what it reaches has active styles
    apply: bool,
}

/// One pass's work, its state borrowed
struct Cx<'a> {
    engine: &'a Engine,
    reflection: &'a Reflection,
    names: Names,
    styled: &'a Styled,
    game: InstanceId,
    /// Each parent's first StyleLink child (taken from `Pass::first_links` for the walk, returned after)
    first_links: FxHashMap<InstanceId, InstanceId>,
    /// Links whose cascade changed (their instances restyle)
    affected: FxHashSet<InstanceId>,
    /// Links whose sheet changed this pass, and every link on a full pass (`apply_all`): their reach is styled whole
    applied: FxHashSet<InstanceId>,
    apply_all: bool,
    /// Whether the last `values_into` matched any rule
    matched_any: bool,
    /// Rules composed this pass
    composed: FxHashMap<InstanceId, Rc<Selector>>,
    warnings: Vec<String>,
    /// Each changed instance's place in `buf.changes` (populated only when `step()` may collide with another step or `run()`)
    changed: FxHashMap<InstanceId, usize>,
    visited: FxHashSet<InstanceId>,
    matched: Matched,
    /// Persistent scratch buffers borrowed from `Pass::scratch` for the duration of the pass
    buf: PassScratch,
    /// Cached `Cascade::class_rules` for the most recent `(cascade, class)`
    class_rules_cache: Option<(*const Cascade, ClassId, Rc<[u32]>)>,
    /// Cached default `Interactable == false` for the most recent `GuiObject` class
    last_ni_default: (ClassId, bool),
    /// Whether any active cascade matches a `:State` selector
    any_cascade_states: bool,
}

/// What the pass did to one instance: slice ranges into `PassScratch::{change_names, change_pseudo}`.
#[derive(Clone, Copy)]
struct Change {
    id: InstanceId,
    names_start: u32,
    names_len: u32,
    pseudo_start: u32,
    pseudo_len: u32,
    reach: bool,
}

impl Change {
    #[inline]
    fn names<'a>(&self, pool: &'a [NameId]) -> &'a [NameId] {
        let start = self.names_start as usize;
        &pool[start..start + self.names_len as usize]
    }

    #[inline]
    fn pseudo<'a>(&self, pool: &'a [(ClassId, NameId)]) -> &'a [(ClassId, NameId)] {
        let start = self.pseudo_start as usize;
        &pool[start..start + self.pseudo_len as usize]
    }
}

/// Appends unique items to a `Change`'s slice in a flat arena, relocating the slice to the end only when needed.
fn append_unique_arena<T: Copy + PartialEq>(pool: &mut Vec<T>, start: &mut u32, len: &mut u32, extra: &[T]) {
    if extra.is_empty() {
        return;
    }
    let s = *start as usize;
    let l = *len as usize;
    // Fast check: if all extra items are already present, do nothing.
    let mut need_any = false;
    for item in extra {
        if !pool[s..s + l].contains(item) {
            need_any = true;
            break;
        }
    }
    if !need_any {
        return;
    }
    if s + l != pool.len() {
        let new_start = pool.len();
        pool.reserve(l + extra.len());
        for i in 0..l {
            let v = pool[s + i];
            pool.push(v);
        }
        *start = new_start as u32;
    }
    let cur_start = *start as usize;
    for &item in extra {
        let cur_end = cur_start + *len as usize;
        if !pool[cur_start..cur_end].contains(&item) {
            pool.push(item);
            *len += 1;
        }
    }
}

/// Merges newly pushed items at `pool[tail_start..]` into an existing `Change` slice `[start..start+len]`.
/// Fast path when every tail item is already present (common when `step()` and a negative-delay `restyle()`
/// both touch the same property): truncates the tail in-place with zero heap allocation.
#[inline]
fn merge_tail_unique_arena<T: Copy + PartialEq>(pool: &mut Vec<T>, start: &mut u32, len: &mut u32, tail_start: usize) {
    let tail_end = pool.len();
    if tail_start == tail_end {
        return;
    }
    let s = *start as usize;
    let l = *len as usize;
    if pool[tail_start..tail_end].iter().all(|item| pool[s..s + l].contains(item)) {
        pool.truncate(tail_start);
        return;
    }
    merge_tail_unique_arena_slow(pool, start, len, tail_start);
}

#[cold]
#[inline(never)]
fn merge_tail_unique_arena_slow<T: Copy + PartialEq>(pool: &mut Vec<T>, start: &mut u32, len: &mut u32, tail_start: usize) {
    let extra: Vec<T> = pool.drain(tail_start..).collect();
    append_unique_arena(pool, start, len, &extra);
}

/// The rules that matched the instance `values` last resolved (only where its cascade has a transition: `settle` reads them)
#[derive(Default)]
struct Matched {
    own: Vec<u32>,
    pseudo: Vec<(ClassId, Vec<u32>)>,
}

impl Cx<'_> {
    /// Records one transition step's changed property for `id` (merging into an existing Change if `track_map`).
    #[inline]
    fn record_step(&mut self, id: InstanceId, of: Option<ClassId>, name: NameId, track_map: bool) {
        if !track_map {
            let (names_start, names_len, pseudo_start, pseudo_len) = match of {
                None => {
                    let s = self.buf.change_names.len() as u32;
                    self.buf.change_names.push(name);
                    (s, 1, 0, 0)
                }
                Some(class) => {
                    let s = self.buf.change_pseudo.len() as u32;
                    self.buf.change_pseudo.push((class, name));
                    (0, 0, s, 1)
                }
            };
            self.buf.changes.push(Change { id, names_start, names_len, pseudo_start, pseudo_len, reach: false });
            return;
        }
        if let Some(&index) = self.changed.get(&id) {
            let change = &mut self.buf.changes[index];
            match of {
                None => append_unique_arena(&mut self.buf.change_names, &mut change.names_start, &mut change.names_len, &[name]),
                Some(class) => append_unique_arena(&mut self.buf.change_pseudo, &mut change.pseudo_start, &mut change.pseudo_len, &[(class, name)]),
            }
            return;
        }
        let (names_start, names_len, pseudo_start, pseudo_len) = match of {
            None => {
                let s = self.buf.change_names.len() as u32;
                self.buf.change_names.push(name);
                (s, 1, 0, 0)
            }
            Some(class) => {
                let s = self.buf.change_pseudo.len() as u32;
                self.buf.change_pseudo.push((class, name));
                (0, 0, s, 1)
            }
        };
        let index = self.buf.changes.len();
        self.buf.changes.push(Change { id, names_start, names_len, pseudo_start, pseudo_len, reach: false });
        self.changed.insert(id, index);
    }

    /// Whether GuiObject `id` is not Interactable as a client takes it: its own value where that is false, else its styled one as
    /// the last pass left it (`ni_off`; measured, ST4b st4_interact: a rule's Interactable false makes the object and its
    /// descendants NonInteractable)
    #[inline]
    fn own_non_interactable(&mut self, state: &State, ni_off: &FxHashSet<InstanceId>, id: InstanceId, class: ClassId) -> bool {
        if self.reflection.class(class).flags & crate::reflection::class_flags::GUI_OBJECT == 0 {
            return false;
        }
        let own_off = match state.dom.at(id).stored(self.names.interactable) {
            Some(Value::Bool(on)) => !*on,
            Some(_) => false,
            None => {
                if self.last_ni_default.0 != class {
                    let ni = state.dom.defaults.get(class, self.names.interactable).and_then(Value::as_bool) == Some(false);
                    self.last_ni_default = (class, ni);
                }
                self.last_ni_default.1
            }
        };
        own_off || (!ni_off.is_empty() && ni_off.contains(&id))
    }

    /// A rule's own selector (cached by its Selector's bytes)
    fn own_selector(&self, state: &State, rules: &mut FxHashMap<InstanceId, RuleCache>, rule: InstanceId) -> Rc<Selector> {
        let text = match state.dom.raw_get(rule, self.names.selector) {
            Some(Value::String(text)) => text.clone(),
            _ => Str::default(),
        };
        let cache = rules.entry(rule).or_default();
        if let Some((held, parsed)) = &cache.selector
            && held.ptr_eq(&text)
        {
            return parsed.clone();
        }
        let parsed = Rc::new(selector::parse(self.reflection, text.as_bytes()));
        cache.selector = Some((text, parsed.clone()));
        parsed
    }

    /// A rule's selector composed with its ancestor rules' (a rule's list base is its parent rule, past Folders)
    fn selector(&mut self, state: &State, rules: &mut FxHashMap<InstanceId, RuleCache>, rule: InstanceId) -> Rc<Selector> {
        if let Some(found) = self.composed.get(&rule) {
            return found.clone();
        }
        let own = self.own_selector(state, rules, rule);
        let base = super::lists::base_of(state, &self.names, state.dom.at(rule).parent);
        let composed = match base {
            Some(parent) if state.dom.at(parent).class == self.names.rule => {
                let parent = self.selector(state, rules, parent);
                Rc::new(selector::compose(self.reflection, &parent, &own))
            }
            _ => own,
        };
        self.composed.insert(rule, composed.clone());
        composed
    }

    /// A rule's values as its PropertiesSerialize holds them (cached by its bytes); a rule that sets CornerRadius beside a corner's
    /// radius warns, when its values are read again, and gives every corner it sets CornerRadius's value
    fn props(&mut self, state: &State, rules: &mut FxHashMap<InstanceId, RuleCache>, rule: InstanceId) -> Rc<[(Str, Value)]> {
        let bytes = match state.dom.raw_get(rule, self.names.properties) {
            Some(Value::String(bytes)) => bytes.clone(),
            _ => Str::default(),
        };
        let cache = rules.entry(rule).or_default();
        if let Some((held, props)) = &cache.props
            && held.ptr_eq(&bytes)
        {
            return props.clone();
        }
        let mut props: Vec<(Str, Value)> = codec::decode_table(self.reflection, bytes.as_bytes())
            .into_iter()
            .filter_map(|(name, held)| match held {
                Held::Value(value) => Some((name, value)),
                Held::Raw(..) => None,
            })
            .collect();
        const CORNERS: [&[u8]; 4] = [b"TopLeftRadius", b"TopRightRadius", b"BottomLeftRadius", b"BottomRightRadius"];
        if let Some(radius) = props.iter().find(|(name, _)| name.as_bytes() == b"CornerRadius").map(|(_, value)| value.clone())
            && props.iter().any(|(name, _)| CORNERS.contains(&name.as_bytes()))
        {
            self.warnings.push(format!(
                "StyleRule '{}': 'CornerRadius' and individual corner radius properties cannot be styled simultaneously. Use 'CornerRadius' for uniform corners or individual properties for per-corner control.",
                state.dom.at(rule).name
            ));
            for (name, value) in props.iter_mut() {
                if CORNERS.contains(&name.as_bytes()) {
                    *value = radius.clone();
                }
            }
        }
        let props: Rc<[(Str, Value)]> = props.into();
        cache.props = Some((bytes, props.clone()));
        props
    }

    /// A rule's transitions as its PropertyTransitionsSerialize holds them (cached by its bytes)
    fn transitions(&self, state: &State, rules: &mut FxHashMap<InstanceId, RuleCache>, rule: InstanceId) -> Rc<transition::Compiled> {
        let bytes = match state.dom.raw_get(rule, self.names.transitions) {
            Some(Value::String(bytes)) => bytes.clone(),
            _ => Str::default(),
        };
        let cache = rules.entry(rule).or_default();
        if let Some((held, compiled)) = &cache.transitions
            && held.ptr_eq(&bytes)
        {
            return compiled.clone();
        }
        let mut compiled = transition::Compiled::default();
        let mut named = Vec::new();
        for (name, held) in codec::decode_transitions(bytes.as_bytes()) {
            let timing = Timing::of(self.engine, &held);
            if name.as_bytes() == DEFAULT_TRANSITION {
                compiled.default = Some(timing);
            } else if let Some(id) = self.reflection.name_id_bytes(name.as_bytes()) {
                named.push((id, timing));
            }
        }
        compiled.named = named.into();
        let compiled = Rc::new(compiled);
        cache.transitions = Some((bytes, compiled.clone()));
        compiled
    }

    /// The token scope of a sheet's rules: the sheet, then the sheets it derives from (a later derive first), each once
    fn sheet_scope(&self, state: &State, sheet: InstanceId, out: &mut Vec<InstanceId>) {
        if out.contains(&sheet) {
            return;
        }
        out.push(sheet);
        for derive in derives_of(state, sheet).into_iter().rev() {
            if let Some(derived) = self.derived(state, derive) {
                self.sheet_scope(state, derived, out);
            }
        }
    }

    /// A derive's sheet, if it is a sheet in the DataModel
    fn derived(&self, state: &State, derive: InstanceId) -> Option<InstanceId> {
        let sheet = state.dom.raw_get(derive, self.names.style_sheet).and_then(Value::as_instance)?;
        let instance = state.dom.get(sheet)?;
        (instance.class == self.names.sheet && in_data_model(state, sheet, self.game)).then_some(sheet)
    }

    /// `value` with its token read in `scope` (the rule, its ancestor rules, its sheet's scope)
    fn resolve_token(state: &State, scope: &[InstanceId], value: &Value) -> Value {
        let mut current = value.clone();
        let mut seen: Vec<Vec<u8>> = Vec::new();
        while let Some(name) = cast::token(&current).map(<[u8]>::to_vec) {
            if seen.contains(&name) {
                return value.clone();
            }
            let found = scope.iter().find_map(|&holder| state.dom.at(holder).cold().attributes.get(&name).cloned());
            match found {
                Some(next) => {
                    seen.push(name);
                    current = next;
                }
                None => return current,
            }
        }
        current
    }

    /// The cascade of a linked sheet (made on first use after a change)
    fn cascade(&mut self, state: &State, pass: &mut Pass, sheet: InstanceId) -> Rc<Cascade> {
        if let Some(found) = pass.cascades.get(&sheet) {
            return found.clone();
        }
        let mut cascade = Cascade::default();
        let mut seen = FxHashSet::default();
        self.flatten(state, &mut pass.rules, sheet, &mut seen, &mut cascade);
        cascade.index();
        let cascade = Rc::new(cascade);
        pass.cascades.insert(sheet, cascade.clone());
        cascade
    }

    fn flatten(&mut self, state: &State, rules: &mut FxHashMap<InstanceId, RuleCache>, sheet: InstanceId, seen: &mut FxHashSet<InstanceId>, out: &mut Cascade) {
        if !seen.insert(sheet) {
            return;
        }
        out.members.push((sheet, true));
        for derive in derives_of(state, sheet) {
            match self.derived(state, derive) {
                Some(derived) => self.flatten(state, rules, derived, seen, out),
                // (a sheet outside the DataModel: kept as a member, so its coming in makes the cascade again)
                None => {
                    if let Some(away) = state.dom.raw_get(derive, self.names.style_sheet).and_then(Value::as_instance)
                        && state.dom.get(away).is_some_and(|instance| instance.class == self.names.sheet)
                    {
                        out.members.push((away, false));
                    }
                }
            }
        }
        let mut scope = Vec::new();
        self.sheet_scope(state, sheet, &mut scope);
        for rule in rules_of(state, sheet) {
            self.compile(state, rules, rule, &scope, &mut Vec::new(), out);
        }
    }

    /// A rule (then its nested rules) into the cascade; `ancestors` its ancestor rules, nearest last
    fn compile(&mut self, state: &State, rules: &mut FxHashMap<InstanceId, RuleCache>, rule: InstanceId, sheet_scope: &[InstanceId], ancestors: &mut Vec<InstanceId>, out: &mut Cascade) {
        let selector = self.selector(state, rules, rule);
        let props = self.props(state, rules, rule);
        let mut scope: Vec<InstanceId> = Vec::with_capacity(1 + ancestors.len() + sheet_scope.len());
        scope.push(rule);
        scope.extend(ancestors.iter().rev().copied());
        scope.extend_from_slice(sheet_scope);
        let (mut groups, mut pseudo): (Vec<Group>, Vec<PseudoGroup>) = (Vec::new(), Vec::new());
        if selector.valid {
            for group in &selector.groups {
                if !group.pseudo() {
                    groups.push(group.clone());
                    continue;
                }
                // (the group up to its element, and the pseudo-instance's class; a group of only `::Class` has no element)
                let Some((last, head)) = group.segments.split_last() else { continue };
                if let (Some(class), false) = (last.class, head.is_empty()) {
                    let class_name = &*self.reflection.class(class).name;
                    let index = selector::PSEUDO_CLASSES.iter().position(|held| *held == class_name).unwrap_or(0) as u8;
                    let name = if selector::PSEUDO_NAMED.contains(&class_name) { last.name.clone() } else { None };
                    pseudo.push(PseudoGroup { group: Group { segments: head.to_vec() }, class, index, name });
                }
            }
        }
        if !groups.is_empty() || !pseudo.is_empty() {
            let props = props
                .iter()
                .map(|(written, value)| Prop {
                    written: written.clone(),
                    name: self.reflection.name_id_bytes(written.as_bytes()),
                    value: Self::resolve_token(state, &scope, value),
                })
                .collect();
            let transitions = self.transitions(state, rules, rule);
            out.rules.push(Compiled {
                rule,
                groups: groups.into(),
                pseudo: pseudo.into(),
                props,
                transitions,
                applied: std::cell::RefCell::new(Vec::new()),
            });
        }
        ancestors.push(rule);
        for nested in rules_of(state, rule) {
            self.compile(state, rules, nested, sheet_scope, ancestors, out);
        }
        ancestors.pop();
    }

    /// Computes and caches the cast property values and failed-cast reasons for `(rule, class)`.
    fn compute_applied(engine: &Engine, reflection: &Reflection, styled: &Styled, names: &Names, rule: &Compiled, class: ClassId) -> RuleApplied {
        let mut values: Vec<(NameId, Value)> = Vec::new();
        let mut warns: Vec<(u32, Box<str>)> = Vec::new();
        for (prop_index, prop) in rule.props.iter().enumerate() {
            let Some(name) = prop.name else { continue };
            let Some(target) = styled.target(reflection, class, name) else { continue };
            let Some(info) = reflection.class_property(class, target.name) else { continue };
            let cast = match target.legacy.and_then(|legacy| reflection.class_property(class, legacy)) {
                Some(legacy) => cast::cast_legacy(engine, legacy, info, &prop.value),
                None => cast::cast(engine, info, &prop.value),
            };
            match cast {
                // (a UICorner's CornerRadius is its four corners: measured, style_extras.luau "a later CornerRadius")
                Cast::Value(value) if class == names.corner && target.name == names.corner_radius => {
                    for corner in names.corners {
                        put(&mut values, corner, Some(value.clone()));
                    }
                }
                Cast::Value(value) => put(&mut values, target.name, Some(value)),
                Cast::Failed(reason) => warns.push((prop_index as u32, reason.into_boxed_str())),
                Cast::Refused => {}
            }
        }
        RuleApplied { values: values.into_boxed_slice(), warns: warns.into_boxed_slice() }
    }

    /// One rule's values onto `out` for an instance (or pseudo-instance) of `class`: each cast to its property, a later rule's
    /// replacing an earlier one's, one that does not cast warned and left (the fall-through)
    #[allow(clippy::too_many_arguments)]
    fn apply(engine: &Engine, reflection: &Reflection, styled: &Styled, names: &Names, warnings: &mut Vec<String>, state: &State, rule: &Compiled, class: ClassId, out: &mut Vec<(NameId, Value)>) {
        let mut cache = rule.applied.borrow();
        let pos = match cache.iter().position(|(c, _)| *c == class) {
            Some(pos) => pos,
            None => {
                drop(cache);
                let computed = Self::compute_applied(engine, reflection, styled, names, rule, class);
                let mut cache_mut = rule.applied.borrow_mut();
                let pos = cache_mut.len();
                cache_mut.push((class, computed));
                drop(cache_mut);
                cache = rule.applied.borrow();
                pos
            }
        };
        let applied = &cache[pos].1;
        if out.is_empty() {
            out.extend(applied.values.iter().cloned());
        } else {
            for (name, value) in applied.values.iter() {
                put(out, *name, Some(value.clone()));
            }
        }
        if !applied.warns.is_empty() {
            let rule_name = &state.dom.at(rule.rule).name;
            for (prop_index, reason) in applied.warns.iter() {
                warnings.push(format!(
                    "Failed to apply StyleRule property '{}' from '{}': {reason}",
                    rule.props[*prop_index as usize].written,
                    rule_name
                ));
            }
        }
    }

    /// Resolves the styled values of `id` and its pseudo-instances under `cascade` (scope root `root`)
    /// into `self.buf.own_buf` and `self.buf.pseudo_buf`.
    fn values_into(&mut self, state: &State, cascade: &Cascade, id: InstanceId, root: InstanceId) {
        self.buf.own_buf.clear();
        for mut old in self.buf.pseudo_buf.drain(..) {
            old.values.clear();
            self.buf.pseudo_pool.push(old.values);
        }
        let instance = state.dom.at(id);
        let class = instance.class;
        let cascade_ptr = cascade as *const Cascade;
        let base_rc = match self.class_rules_cache.take() {
            Some((ptr, cached_class, rc)) if ptr == cascade_ptr && cached_class == class => rc,
            _ => cascade.class_rules(self.reflection, class),
        };
        let mut candidates_scratch = std::mem::take(&mut self.buf.candidates);
        let used_scratch = cascade.extra_candidates(&base_rc, instance, &mut candidates_scratch);
        let candidates: &[u32] = if used_scratch { &candidates_scratch } else { &base_rc };
        // (only a GuiBase2d has pseudo-instances, of the classes its class takes: pseudo.rs takes)
        let pseudo_capable = cascade.pseudo && self.reflection.class(class).is_a(self.names.gui_base);
        let takes = if pseudo_capable { self.buf.takes(self.reflection, class) } else { 0 };
        let element = WalkStates {
            names: &self.names,
            reflection: self.reflection,
            path: &self.buf.ni_path,
            default_gui_state: Cell::new((ClassId::MAX, 0)),
        };
        if cascade.transitions {
            self.matched.own.clear();
            self.matched.pseudo.clear();
        }
        self.matched_any = false;
        for &index in candidates {
            let rule = &cascade.rules[index as usize];
            if !rule.groups.is_empty() && rule.groups.iter().any(|group| selector::matches(state, self.reflection, &element, group, id, root)) {
                self.matched_any = true;
                Self::apply(self.engine, self.reflection, self.styled, &self.names, &mut self.warnings, state, rule, class, &mut self.buf.own_buf);
                if cascade.transitions {
                    self.matched.own.push(index);
                }
            }
            if !pseudo_capable || rule.pseudo.is_empty() {
                continue;
            }
            // (each class once per rule, whichever of its groups matches)
            let check_dup = rule.pseudo.len() > 1;
            if check_dup {
                self.buf.pseudo_made.clear();
            }
            for pseudo in rule.pseudo.iter() {
                if (check_dup && self.buf.pseudo_made.contains(&pseudo.class)) || !selector::matches(state, self.reflection, &element, &pseudo.group, id, root)
                {
                    continue;
                }
                self.matched_any = true;
                if takes & (1 << pseudo.index) == 0 {
                    continue;
                }
                if check_dup {
                    self.buf.pseudo_made.push(pseudo.class);
                }
                let at = match self.buf.pseudo_buf.iter().position(|held| held.class == pseudo.class) {
                    Some(at) => at,
                    None => {
                        let values = self.buf.pseudo_pool.pop().unwrap_or_default();
                        self.buf.pseudo_buf.push(Pseudo { class: pseudo.class, values, name: None });
                        self.buf.pseudo_buf.len() - 1
                    }
                };
                // (the last matching rule names it)
                self.buf.pseudo_buf[at].name.clone_from(&pseudo.name);
                Self::apply(self.engine, self.reflection, self.styled, &self.names, &mut self.warnings, state, rule, pseudo.class, &mut self.buf.pseudo_buf[at].values);
                if cascade.transitions {
                    match self.matched.pseudo.iter_mut().find(|(held, _)| *held == pseudo.class) {
                        Some((_, list)) => list.push(index),
                        None => self.matched.pseudo.push((pseudo.class, vec![index])),
                    }
                }
            }
        }
        self.buf.candidates = candidates_scratch;
        self.class_rules_cache = Some((cascade_ptr, class, base_rc));
        if self.buf.pseudo_buf.len() > 1 {
            self.buf.pseudo_buf.sort_unstable_by_key(|pseudo| pseudo.class);
        }
    }

    /// The transition that moves `name` of `class` (an instance's own or a pseudo-instance's) given the rules that matched
    #[inline]
    fn transition_for(&self, cascade: &Cascade, matched: &[u32], class: ClassId, name: NameId) -> Option<Timing> {
        let rules = matched.iter().map(|&index| &*cascade.rules[index as usize].transitions);
        let names = self.names;
        let corner = class == names.corner && names.corners.contains(&name);
        transition::pick(
            rules,
            |held| {
                // (every non-corner `name` in `old`/`new` is already a resolved target of `class`)
                if !corner && held == name {
                    return Some(name);
                }
                // (a UICorner's CornerRadius transition moves its corners)
                if corner && held == names.corner_radius {
                    return Some(name);
                }
                self.styled.target(self.reflection, class, held).map(|target| target.name)
            },
            name,
        )
    }

    /// Settles one property `name` of `(id, of)` during [`Self::settle`].
    #[allow(clippy::too_many_arguments)]
    #[inline]
    fn settle_one(
        &mut self,
        state: &State,
        running_list: &mut RunningSet,
        cascade: &Cascade,
        id: InstanceId,
        of: Option<ClassId>,
        class: ClassId,
        matched: &[u32],
        old: &[(NameId, Value)],
        new: &mut Vec<(NameId, Value)>,
        name: NameId,
        now: f64,
    ) {
        let key = (id, of, name);
        let running = running_list.get(&key);
        let shown = get(old, name);
        // (what it was going to: a running transition's end, else what it showed)
        let was = match running {
            Some(running) => running.to.as_ref(),
            None => shown,
        };
        let target = get(new, name).cloned();
        let same = match (was, target.as_ref()) {
            (Some(a), Some(b)) => a.same(b),
            (None, None) => true,
            _ => false,
        };
        if same {
            // (unchanged: a running transition goes on from where it is)
            if running.is_some() {
                put(new, name, shown.cloned());
            }
            return;
        }
        let default = || state.dom.defaults.get(class, name).cloned().unwrap_or(Value::Nil);
        match self.transition_for(cascade, matched, class, name) {
            Some(timing) => {
                let current = shown.cloned().unwrap_or_else(default);
                let next = match running {
                    Some(running) => {
                        let end = target.clone().unwrap_or_else(default);
                        running.retarget(current.clone(), target, &end, timing, now)
                    }
                    None => Running::new(self.reflection, id, of, class, name, current.clone(), target, timing, now),
                };
                if timing.delay >= 0.0 {
                    running_list.insert(key, next);
                    put(new, name, Some(current));
                } else {
                    // (a negative delay starts it so far in: transition.rs)
                    self.head_start(state, running_list, key, next, new);
                }
            }
            None => {
                running_list.remove(&key);
            }
        }
    }

    /// The values the store keeps for one list of an instance (its own, or a pseudo-instance's) as the pass leaves them: `new` (what
    /// its rules resolve to) where nothing moves, else where a transition is (one starts where a value changed and a matching rule
    /// has a transition for it)
    #[allow(clippy::too_many_arguments)]
    fn settle(&mut self, state: &State, running_list: &mut RunningSet, cascade: &Cascade, id: InstanceId, of: Option<ClassId>, matched: &[u32], old: &[(NameId, Value)], new: &mut Vec<(NameId, Value)>, now: f64) {
        let class = of.unwrap_or_else(|| state.dom.at(id).class);
        if old.len() == 1 && new.len() == 1 && old[0].0 == new[0].0 {
            self.settle_one(state, running_list, cascade, id, of, class, matched, old, new, old[0].0, now);
            return;
        }
        // (each name either list holds; reuse scratch buffer across instances)
        let mut names = std::mem::take(&mut self.buf.settle_names);
        names.clear();
        names.extend(old.iter().map(|(name, _)| *name));
        for (name, _) in new.iter() {
            if old.binary_search_by_key(name, |(id, _)| *id).is_err() {
                names.push(*name);
            }
        }
        names.sort_unstable();
        for &name in &names {
            self.settle_one(state, running_list, cascade, id, of, class, matched, old, new, name, now);
        }
        self.buf.settle_names = names;
    }

    /// A transition with a negative delay at the pass that starts it: what it shows there, or the end where it has ended
    #[inline(never)]
    fn head_start(&mut self, state: &State, running_list: &mut RunningSet, key: RunKey, mut next: Running, new: &mut Vec<(NameId, Value)>) {
        let (first, done) = next.head(state);
        if done {
            running_list.remove(&key);
        } else {
            let name = key.2;
            running_list.insert(key, next);
            put(new, name, Some(first));
        }
    }

    /// Restyles one instance: its values under `link_idx` (None: out of reach), against what the store held
    fn restyle(&mut self, state: &State, pass: &mut Pass, walk_links: &[WalkLink], id: InstanceId, link_idx: Option<u32>) {
        let class = state.dom.at(id).class;
        let active = match link_idx {
            Some(idx) if self.styled.any(class) => Some(&walk_links[idx as usize]),
            _ => None,
        };
        let Some(wl) = active else {
            // Out of reach or unstyled class
            if !pass.running.is_empty() {
                pass.running.retain_for_instance(id, |_| false);
            }
            if !pass.store.is_empty()
                && let Some(mut old) = pass.store.remove(&id)
            {
                self.record_raw(id, Some((old.link, &old.values, &old.pseudo)), None);
                for mut p in old.pseudo.drain(..) {
                    p.values.clear();
                    self.buf.pseudo_pool.push(p.values);
                }
            }
            return;
        };
        self.values_into(state, &wl.cascade, id, wl.root);
        let active = wl.apply || self.matched_any;
        let moving = !pass.running.is_empty() || wl.cascade.transitions;
        let mut own = std::mem::take(&mut self.buf.own_buf);
        let mut pseudo = std::mem::take(&mut self.buf.pseudo_buf);
        if let Some(existing) = pass.store.get_mut(&id) {
            if moving {
                let now = state.sched.now;
                let matched = if wl.cascade.transitions { std::mem::take(&mut self.matched) } else { Matched::default() };
                self.settle(state, &mut pass.running, &wl.cascade, id, None, &matched.own, &existing.values, &mut own, now);
                for p in &mut pseudo {
                    let pclass = p.class;
                    // (a pseudo-instance made now takes its values at once, as an instance entering reach does)
                    let Some(before) = existing.pseudo(pclass) else { continue };
                    let rules = matched.pseudo.iter().find(|(held, _)| *held == pclass).map_or(&[][..], |(_, list)| list.as_slice());
                    self.settle(state, &mut pass.running, &wl.cascade, id, Some(pclass), rules, &before.values, &mut p.values, now);
                }
                self.matched = matched;
                if !pass.running.is_empty() && existing.pseudo.iter().any(|held| !pseudo.iter().any(|p| p.class == held.class)) {
                    pass.running.retain_for_instance(id, |of| of.is_none() || pseudo.iter().any(|p| Some(p.class) == of));
                }
            }
            self.record_raw(id, Some((existing.link, &existing.values, &existing.pseudo)), Some((wl.link, &own, &pseudo)));
            existing.link = wl.link;
            existing.active |= active;
            existing.values.clear();
            existing.values.append(&mut own);
            existing.recompute_mask();
            if !existing.pseudo.is_empty() || !pseudo.is_empty() {
                let new_len = pseudo.len();
                while existing.pseudo.len() > new_len {
                    if let Some(mut old_p) = existing.pseudo.pop() {
                        old_p.values.clear();
                        self.buf.pseudo_pool.push(old_p.values);
                    }
                }
                for (i, mut new_p) in pseudo.drain(..).enumerate() {
                    if i < existing.pseudo.len() {
                        existing.pseudo[i].class = new_p.class;
                        existing.pseudo[i].name = new_p.name.take();
                        existing.pseudo[i].values.clear();
                        existing.pseudo[i].values.append(&mut new_p.values);
                        self.buf.pseudo_pool.push(new_p.values);
                    } else {
                        existing.pseudo.push(new_p);
                    }
                }
            }
        } else {
            // (one entering every link's reach takes its values at once; any stale running transitions stop)
            if moving && !pass.running.is_empty() {
                pass.running.retain_for_instance(id, |_| false);
            }
            self.record_raw(id, None, Some((wl.link, &own, &pseudo)));
            let values: Vec<(NameId, Value)> = if own.is_empty() {
                Vec::new()
            } else {
                let mut v = Vec::with_capacity(own.len());
                v.append(&mut own);
                v
            };
            let pseudo_vec: Vec<Pseudo> = if pseudo.is_empty() {
                Vec::new()
            } else {
                let mut v = Vec::with_capacity(pseudo.len());
                v.append(&mut pseudo);
                v
            };
            pass.store.insert(id, Entry::new(wl.link, values, pseudo_vec, active));
        }
        self.buf.own_buf = own;
        self.buf.pseudo_buf = pseudo;
    }

    /// What a restyle changed for one instance, from its old entry to its new one, into this pass's changes (merged into the one a
    /// transition's step made: the steps run first)
    #[allow(clippy::type_complexity)]
    fn record_raw(&mut self, id: InstanceId, old: Option<(InstanceId, &[(NameId, Value)], &[Pseudo])>, new: Option<(InstanceId, &[(NameId, Value)], &[Pseudo])>) {
        // (entering or leaving every link's reach: every signal fires. A move from one link to another is a change of values like
        // any other, its signals only for the values that changed: measured, tools/parity/probes/style_link_signals.luau)
        let reach = old.is_some() != new.is_some();
        let names_start = self.buf.change_names.len() as u32;
        diff_into(old.map_or(&[], |(_, v, _)| v), new.map_or(&[], |(_, v, _)| v), reach, |name| self.buf.change_names.push(name));
        let names_len = self.buf.change_names.len() as u32 - names_start;
        let pseudo_start = self.buf.change_pseudo.len() as u32;
        let (pseudo_before, pseudo_after) = (old.map_or(&[][..], |(_, _, p)| p), new.map_or(&[][..], |(_, _, p)| p));
        if !pseudo_before.is_empty() || !pseudo_after.is_empty() {
            let (mut i, mut j) = (0, 0);
            while i < pseudo_before.len() || j < pseudo_after.len() {
                let (class, a, b) = match (pseudo_before.get(i), pseudo_after.get(j)) {
                    (Some(pa), Some(pb)) => match pa.class.cmp(&pb.class) {
                        std::cmp::Ordering::Less => {
                            i += 1;
                            (pa.class, Some(pa.values.as_slice()), None)
                        }
                        std::cmp::Ordering::Greater => {
                            j += 1;
                            (pb.class, None, Some(pb.values.as_slice()))
                        }
                        std::cmp::Ordering::Equal => {
                            i += 1;
                            j += 1;
                            (pa.class, Some(pa.values.as_slice()), Some(pb.values.as_slice()))
                        }
                    },
                    (Some(pa), None) => {
                        i += 1;
                        (pa.class, Some(pa.values.as_slice()), None)
                    }
                    (None, Some(pb)) => {
                        j += 1;
                        (pb.class, None, Some(pb.values.as_slice()))
                    }
                    (None, None) => break,
                };
                // (a pseudo-instance made or gone: every value it has or had; a layer hears it as its Parent changing)
                let made_or_gone = a.is_none() || b.is_none();
                if made_or_gone {
                    self.buf.change_pseudo.push((class, crate::reflection::K::Parent as NameId));
                }
                diff_into(a.unwrap_or(&[]), b.unwrap_or(&[]), reach || made_or_gone, |name| self.buf.change_pseudo.push((class, name)));
            }
        }
        let pseudo_len = self.buf.change_pseudo.len() as u32 - pseudo_start;
        match if self.changed.is_empty() { None } else { self.changed.get(&id).copied() } {
            Some(index) => {
                // `step()` already recorded a change for `id` in this pass; merge newly pushed tail slices in-place.
                let change = &mut self.buf.changes[index];
                change.reach |= reach;
                merge_tail_unique_arena(&mut self.buf.change_names, &mut change.names_start, &mut change.names_len, names_start as usize);
                merge_tail_unique_arena(&mut self.buf.change_pseudo, &mut change.pseudo_start, &mut change.pseudo_len, pseudo_start as usize);
            }
            None => self.buf.changes.push(Change { id, names_start, names_len, pseudo_start, pseudo_len, reach }),
        }
    }

    /// Restyles the instances below `root` (itself too): every one when `forced`, else those whose link's cascade changed
    fn walk(&mut self, state: &State, pass: &mut Pass, root: InstanceId, forced: bool, dedup: bool) {
        if state.dom.get(root).is_none() {
            return;
        }
        let track_states = self.any_cascade_states;
        // One combined ancestor walk above `root`: placed in a styled service, nearest active StyleLink, and whether any
        // GuiObject ancestor above `root` has Interactable == false.
        let mut below = Some(root);
        let mut at = state.dom.at(root).parent;
        let mut placed = false;
        let mut above_link: Option<(InstanceId, InstanceId, InstanceId)> = None;
        let mut above_ni = false;
        while let Some(here) = at {
            if above_link.is_none()
                && let Some(&link) = self.first_links.get(&here)
                && let Some(sheet) = pass.links.get(&link).copied().flatten()
            {
                above_link = Some((link, here, sheet));
            }
            if here == self.game {
                placed = below.is_some_and(|service: InstanceId| self.names.places.contains(&state.dom.at(service).class));
                break;
            }
            let inst = state.dom.at(here);
            if track_states && !above_ni && self.own_non_interactable(state, &pass.ni_off, here, inst.class) {
                above_ni = true;
            }
            below = Some(here);
            at = inst.parent;
        }
        let mut walk_links: Vec<WalkLink> = Vec::new();
        let initial_link = if placed
            && let Some((link, link_root, sheet)) = above_link
        {
            let cascade = self.cascade(state, pass, sheet);
            let affected = self.affected.contains(&link);
            let apply = affected || self.apply_all || self.applied.contains(&link);
            walk_links.push(WalkLink { link, root: link_root, cascade, affected, apply });
            Some(0u32)
        } else {
            None
        };
        self.buf.ni_path.clear();
        let mut stack = std::mem::take(&mut self.buf.walk_stack);
        stack.clear();
        stack.push((root, initial_link, above_ni, 0));
        while let Some((id, mut link_idx, parent_ni, depth)) = stack.pop() {
            let inst = state.dom.at(id);
            let has_children = !inst.children.is_empty();
            if placed && has_children
                && let Some(&first) = self.first_links.get(&id)
                && let Some(sheet) = pass.links.get(&first).copied().flatten()
            {
                let cascade = self.cascade(state, pass, sheet);
                let affected = self.affected.contains(&first);
                let apply = affected || self.apply_all || self.applied.contains(&first);
                let idx = walk_links.len() as u32;
                walk_links.push(WalkLink { link: first, root: id, cascade, affected, apply });
                link_idx = Some(idx);
            }
            let self_ni = if track_states {
                self.buf.ni_path.truncate(depth);
                let ni = parent_ni || self.own_non_interactable(state, &pass.ni_off, id, inst.class);
                self.buf.ni_path.push((id, ni));
                ni
            } else {
                false
            };
            let should_restyle = forced || link_idx.is_some_and(|idx| walk_links[idx as usize].affected);
            if should_restyle && (!dedup || self.visited.insert(id)) {
                self.restyle(state, pass, &walk_links, id, link_idx);
            }
            if has_children {
                let next_depth = depth + 1;
                let children = &state.dom.at(id).children;
                for &child in children.iter().rev() {
                    stack.push((child, link_idx, self_ni, next_depth));
                }
            }
        }
        self.buf.walk_stack = stack;
    }

    /// SelectorError of a rule of a sheet in the DataModel as this pass composed it, set where it changed (Changed fires, deferred);
    /// any other rule keeps what it has, one of a sheet out of the DataModel until that sheet comes in (measured,
    /// style_selector_errors.luau: rules in a parentless sheet, in none, in a Folder, the Workspace or a StyleLink, link or no link)
    fn selector_errors(&mut self, state: &mut State, away: &mut FxHashSet<InstanceId>, away_sheets: &mut FxHashSet<InstanceId>, rules: &[InstanceId]) {
        let mut last_sheet: Option<(InstanceId, bool)> = None;
        let mut empty_str: Option<Str> = None;
        let mut last_borrowed: Option<(&'static str, Str)> = None;
        let mut hooks = None;
        for &rule in rules {
            let Some(selector) = self.composed.get(&rule) else { continue };
            let Some(sheet) = super::top_sheet(state, &self.names, Some(rule)) else { continue };
            let in_dm = match last_sheet {
                Some((cached, inside)) if cached == sheet => inside,
                _ => {
                    let inside = in_data_model(state, sheet, self.game);
                    last_sheet = Some((sheet, inside));
                    inside
                }
            };
            if !in_dm {
                away.insert(rule);
                away_sheets.insert(sheet);
                continue;
            }
            let text = selector.error.as_deref().unwrap_or("");
            let current = state.dom.raw_get(rule, self.names.selector_error);
            if !matches!(current, Some(Value::String(held)) if held.as_bytes() == text.as_bytes())
                && !(text.is_empty() && current.is_none())
            {
                let value = error_str(&selector.error, &mut empty_str, &mut last_borrowed);
                let hooks = hooks.get_or_insert_with(|| self.engine.hooks.borrow());
                core::raw_set(state, self.reflection, hooks, rule, self.names.selector_error, Value::String(value));
            }
        }
    }
}

/// Converts a parsed selector error to a `Str`, reusing allocations for `""` and repeated static messages.
#[inline]
fn error_str(error: &Option<std::borrow::Cow<'static, str>>, empty: &mut Option<Str>, last: &mut Option<(&'static str, Str)>) -> Str {
    match error {
        None => empty.get_or_insert_with(Str::default).clone(),
        Some(std::borrow::Cow::Borrowed(text)) => {
            if let Some((cached, held)) = last
                && std::ptr::eq(*cached, *text)
            {
                return held.clone();
            }
            let built = Str::from(*text);
            *last = Some((*text, built.clone()));
            built
        }
        Some(std::borrow::Cow::Owned(text)) => Str::from(text.as_str()),
    }
}

/// Fast path for a frame with no active StyleLink, store entries, transitions or queries where only
/// StyleRule.Selector edits are pending: checks leaf rules directly under a StyleSheet with zero
/// AST/Cx/RuleCache allocation and returns any nested/non-leaf rules that need full composition.
fn run_selectors_only(
    engine: &Rc<Engine>,
    state: &mut State,
    names: &Names,
    pass: &mut Pass,
    game: InstanceId,
    server: bool,
    selectors: &FxHashSet<InstanceId>,
) -> Vec<InstanceId> {
    let mut complex: Vec<InstanceId> = Vec::new();
    let mut last_sheet: Option<(InstanceId, bool)> = None;
    let mut empty_str: Option<Str> = None;
    let mut last_borrowed: Option<(&'static str, Str)> = None;
    let mut hooks = None;
    let mut held = false;
    for &rule in selectors {
        let Some(instance) = state.dom.get(rule) else { continue };
        if instance.class != names.rule {
            continue;
        }
        if instance.children.is_empty() {
            let Some(parent) = instance.parent else { continue };
            let Some(parent_inst) = state.dom.get(parent) else { continue };
            let pclass = parent_inst.class;
            if pclass == names.sheet {
                let in_dm = match last_sheet {
                    Some((cached, inside)) if cached == parent => inside,
                    _ => {
                        let inside = in_data_model(state, parent, game);
                        last_sheet = Some((parent, inside));
                        inside
                    }
                };
                if !in_dm {
                    pass.selectors_away.insert(rule);
                    pass.away_sheets.insert(parent);
                    continue;
                }
                let bytes = match state.dom.raw_get(rule, names.selector) {
                    Some(Value::String(text)) => text.as_bytes(),
                    _ => &[],
                };
                let error = selector::error_only(&engine.reflection, bytes);
                let text = error.as_deref().unwrap_or("");
                let current = state.dom.raw_get(rule, names.selector_error);
                let same = match current {
                    Some(Value::String(held)) => held.as_bytes() == text.as_bytes(),
                    None => text.is_empty(),
                    _ => false,
                };
                if !same {
                    if server && !held {
                        state.sched.hold(true);
                        held = true;
                    }
                    let value = error_str(&error, &mut empty_str, &mut last_borrowed);
                    let hooks = hooks.get_or_insert_with(|| engine.hooks.borrow());
                    core::raw_set(state, &engine.reflection, hooks, rule, names.selector_error, Value::String(value));
                }
                continue;
            }
            if pclass != names.rule && pclass != names.folder && pclass != names.derive {
                continue;
            }
        }
        complex.push(rule);
    }
    if held {
        state.sched.hold(false);
    }
    complex
}

/// The pass (scheduler.rs: a playing client's and edit mode's after the render-step bindings and tween step, a
/// server's after its resumptions): what changed since the last one
pub(crate) fn pass(engine: &Rc<Engine>) {
    if !pass_pending(&mut engine.state.borrow_mut(), engine.options.server()) {
        return;
    }
    run_pass_ready(engine, false);
}

/// Checks whether the frame's style pass has work to do and updates live/link/query liveness flags inside an
/// existing mutable state borrow (scheduler.rs `render` folds this with `hold(true)` when calm).
#[inline]
pub(crate) fn pass_pending(state: &mut State, server: bool) -> bool {
    let Some(names) = state.styles.names else { return false };
    let link_count = state.dom.tracked_count(names.link);
    let sheet_count = state.dom.tracked_count(names.sheet);
    let live = link_count > 0;
    let query_count = state.dom.tracked_count(names.query);
    let queried = query_count > 0;
    let styles = &mut state.styles;
    // (a server runs no state pass: the states stored since its last pass restyle at this one. A client's wait for its
    // state pass, input between frames as well: the bindings read the styled values of before, as a client's do)
    if !styles.pass.state_roots.is_empty() && server {
        let roots = std::mem::take(&mut styles.pass.state_roots);
        styles.pass.roots.extend(roots);
        styles.pass.state_was.clear();
    }
    if live != styles.pass.live {
        styles.pass.live = live;
        styles.pass.full = true;
        styles.pass.links_dirty = true;
    }
    if link_count != styles.pass.last_link_count {
        styles.pass.last_link_count = link_count;
        styles.pass.links_dirty = true;
    }
    if sheet_count != styles.pass.last_sheet_count {
        styles.pass.last_sheet_count = sheet_count;
        styles.pass.moved = true;
        styles.pass.links_dirty = true;
    }
    if queried != styles.queries.live {
        styles.queries.live = queried;
        styles.queries.full = queried;
        if !queried {
            styles.queries.clear_index();
        }
    } else if queried && query_count != styles.queries.counted.len() {
        // A StyleQuery appeared without hierarchy_changed (Clone, ModelPlan, or parentless Instance.new).
        styles.queries.full = true;
    }
    !(styles.pass.calm() && styles.queries.calm())
}

/// Whether a server's style pass would find nothing to do and change nothing: [`pass_pending`] would return false and leave its
/// flags as they are (scheduler.rs skip_idle)
pub(crate) fn pass_idle(state: &State) -> bool {
    let Some(names) = state.styles.names else { return true };
    let (links, sheets, queries) = (state.dom.tracked_count(names.link), state.dom.tracked_count(names.sheet), state.dom.tracked_count(names.query));
    let styles = &state.styles;
    styles.pass.state_roots.is_empty()
        && (links > 0) == styles.pass.live
        && links == styles.pass.last_link_count
        && sheets == styles.pass.last_sheet_count
        && (queries > 0) == styles.queries.live
        && (queries == 0 || queries == styles.queries.counted.len())
        && styles.pass.calm()
        && styles.queries.calm()
}

/// Runs the frame's style pass after [`pass_pending`] returned `true`.
pub(crate) fn pass_ready(engine: &Rc<Engine>) {
    run_pass_ready(engine, false);
}

/// A playing client's state pass, after the frame's PreRender handlers: the GuiState a layer's input stored this frame restyles
/// here, where the frame's pass left it (measured in a 0.747 client, ST4b st4_order, two sessions: the input's
/// MouseEnter and Changed "GuiState" run before the render-step bindings, which and RenderStepped read the styled values
/// of before, and StyledPropertiesChanged comes after RenderStepped, before Heartbeat; a script's change in a PreRender handler
/// waits for the next frames' pass, tools/parity/probes/style_signals.luau). Only those roots: the transitions running step
/// and the queries are checked at the frame's pass alone. One test while no layer stored a GuiState.
pub(crate) fn state_pass(engine: &Rc<Engine>) {
    {
        let state = engine.state.borrow();
        if state.styles.pass.state_roots.is_empty() && state.styles.pass.held.is_empty() {
            return;
        }
    }
    let run = {
        let mut state = engine.state.borrow_mut();
        let state = &mut *state;
        let was = std::mem::take(&mut state.styles.pass.state_was);
        if !state.styles.pass.live {
            state.styles.pass.state_roots.clear();
        } else if !was.is_empty()
            && let Some(names) = state.styles.names
        {
            // (a state the input stored and put back before this pass restyles nothing: measured in a 0.747 client, ST0
            // st_states, a selection dropped at once: two Changed "GuiState", no StyledPropertiesChanged)
            let dom = &state.dom;
            state.styles.pass.state_roots.retain(|id| was.get(id).is_none_or(|was| !dom.raw_get(*id, names.gui_state).unwrap_or(&Value::Nil).same(was)));
        }
        !state.styles.pass.state_roots.is_empty()
    };
    if run {
        run_pass_ready(engine, true);
    }
    release(engine);
}

/// A client's style signals for the frame, after its state pass: StyledPropertiesChanged once on each instance this frame's
/// passes restyled, then GetStyledPropertyChangedSignal for each name either changed (all on one that entered or left a link's
/// reach), the instances in tree order (measured in a 0.747 client, ST0 st_states and ree's ST4b st4_interact, two sessions
/// each: one StyledPropertiesChanged reading the frame's last values where the frame's pass and the input's state both
/// restyled a button; the objects an input moved, in tree order). Deferred, so the handlers run after the PreRender handlers (on a
/// playing client held there, after the tween step's events and before what the PreRender handlers deferred: scheduler.rs
/// `render`, tools/parity/probes/render_step_order.luau).
fn release(engine: &Rc<Engine>) {
    let mut state = engine.state.borrow_mut();
    let state = &mut *state;
    if state.styles.pass.held.is_empty() {
        return;
    }
    let mut held = std::mem::take(&mut state.styles.pass.held);
    state.styles.pass.held_at.clear();
    let Some(names) = state.styles.names else { return };
    if held.len() > 1 {
        let mut keyed: Vec<(Vec<u32>, HeldSignals)> = held.drain(..).map(|entry| (tree_path(state, entry.id), entry)).collect();
        keyed.sort_by(|a, b| a.0.cmp(&b.0));
        held.extend(keyed.into_iter().map(|(_, entry)| entry));
    }
    let styled = state.styles.styled.clone();
    let mut signal_buf: Vec<(NameId, crate::signal::SignalId)> = Vec::new();
    for entry in &held {
        let Some(instance) = state.dom.get(entry.id) else { continue };
        if !instance.has_cold() {
            continue;
        }
        let Some(signals) = instance.cold().signals.as_ref() else { continue };
        let class = instance.class;
        let styled_changed = signals.event(names.styled_changed);
        signal_buf.clear();
        if entry.reach || !entry.names.is_empty() {
            signal_buf.extend_from_slice(&signals.styled);
        }
        if let Some(signal) = styled_changed {
            core::fire(state, signal, Vec::new());
        }
        for &(name, signal) in &signal_buf {
            let target = if styled.as_ref().is_some_and(|s| s.is_legacy(name)) {
                styled.as_ref().and_then(|s| s.target(&engine.reflection, class, name)).map_or(name, |t| t.name)
            } else {
                name
            };
            if entry.reach || entry.names.contains(&super::view(&names, class, target)) {
                core::fire(state, signal, Vec::new());
            }
        }
    }
    held.clear();
    state.styles.pass.held = held;
}

/// An instance's place in the tree: its ancestors' places in their parents' children, the outermost first
fn tree_path(state: &State, id: InstanceId) -> Vec<u32> {
    let mut path = Vec::new();
    let mut at = Some(id);
    while let Some(here) = at {
        let Some(instance) = state.dom.get(here) else { break };
        path.push(state.dom.sibling_place(here));
        at = instance.parent;
    }
    path.reverse();
    path
}

fn run_pass_ready(engine: &Rc<Engine>, state_only: bool) {
    let (names, _muted) = {
        let state = engine.state.borrow();
        let Some(names) = state.styles.names else { return };
        (names, crate::scheduler::Muted::raise(&state.sched.muted))
    };
    let server = engine.options.server();
    let warnings = {
        let mut state = engine.state.borrow_mut();
        let state = &mut *state;
        let mut pass = std::mem::take(&mut state.styles.pass);
        // (a state pass restyles the stored states' roots alone: what the frame's pass is to do waits for it)
        let set_aside = state_only.then(|| {
            let roots = std::mem::replace(&mut pass.roots, std::mem::take(&mut pass.state_roots));
            (roots, std::mem::take(&mut pass.sheets), std::mem::take(&mut pass.selectors), std::mem::take(&mut pass.moved), std::mem::take(&mut pass.links_dirty), std::mem::take(&mut pass.full))
        });
        let styled = state.styles.styled.clone();
        let Some(styled) = styled else {
            state.styles.pass = pass;
            return;
        };
        let game = engine.world().game;
        if !state_only
            && !pass.live
            && pass.store.is_empty()
            && !pass.full
            && !pass.links_dirty
            && pass.roots.is_empty()
            && pass.sheets.is_empty()
            && !pass.moved
            && pass.running.is_empty()
            && state.styles.queries.calm()
            && !pass.selectors.is_empty()
        {
            let mut selectors = std::mem::take(&mut pass.selectors);
            let complex = run_selectors_only(engine, state, &names, &mut pass, game, server, &selectors);
            selectors.clear();
            if complex.is_empty() {
                pass.selectors = selectors;
                state.styles.pass = pass;
                return;
            }
            selectors.extend(complex);
            pass.selectors = selectors;
        }
        // (the pseudo-instances' classes' defaults, which GetStyled and a transition read: made once, when styles are first used)
        if !pass.defaults {
            pass.defaults = true;
            for name in selector::PSEUDO_CLASSES {
                if let Some(class) = engine.reflection.class_id(name) {
                    state.dom.defaults.ensure(&engine.reflection, class);
                }
            }
        }
        let mut buf = std::mem::take(&mut pass.scratch);
        buf.reset_for_pass();
        let mut cx = Cx {
            engine,
            reflection: &engine.reflection,
            names,
            styled: &styled,
            game,
            first_links: FxHashMap::default(),
            affected: FxHashSet::default(),
            composed: FxHashMap::default(),
            warnings: Vec::new(),
            changed: FxHashMap::default(),
            visited: FxHashSet::default(),
            matched: Matched::default(),
            buf,
            class_rules_cache: None,
            last_ni_default: (ClassId::MAX, false),
            any_cascade_states: false,
            applied: FxHashSet::default(),
            apply_all: pass.full,
            matched_any: false,
        };
        let will_run = pass.full || pass.links_dirty || !pass.roots.is_empty() || !pass.sheets.is_empty() || !pass.selectors.is_empty() || pass.moved;
        // (the transitions running step to this pass's time first: one this pass changes goes on from there, and one it starts
        // shows its start; measured, style_motion.luau "reversed after 6 frames" goes back from the 6th frame's 0.5)
        if !pass.running.is_empty() && !state_only {
            step(&mut cx, state, &mut pass, will_run);
        }
        if will_run {
            run(&mut cx, state, &mut pass);
        }
        // (the events: deferred, held on a server for after its Heartbeat handlers, scheduler.rs)
        if server {
            state.sched.hold(true);
        }
        // The queries: IsActive at this pass, the `@Name` matches it changed at the next
        if !state_only && !state.styles.queries.calm() {
            let mut queries = std::mem::take(&mut state.styles.queries);
            if queries.device.is_none() {
                queries.device = Some(super::query::Device::of(&engine.profile(), state, &engine.reflection));
            }
            let (restyle, set) = super::query::check(state, &engine.reflection, &names, game, server, &mut queries);
            state.styles.queries = queries;
            if pass.live {
                pass.roots.extend(restyle);
            }
            if !set.is_empty() {
                let hooks = engine.hooks.borrow();
                // (each side's own: no replication, the pass's hook passes it by)
                state.styled_write = true;
                for (query, active) in set {
                    core::raw_set(state, &engine.reflection, &hooks, query, names.is_active, Value::Bool(active));
                }
                state.styled_write = false;
            }
        }
        if !cx.composed.is_empty() {
            let selectors: Vec<InstanceId> = cx.composed.keys().copied().collect();
            cx.selector_errors(state, &mut pass.selectors_away, &mut pass.away_sheets, &selectors);
        }
        pass.full = false;
        pass.moved = false;
        pass.links_dirty = false;
        if let Some((roots, sheets, selectors, moved, links_dirty, full)) = set_aside {
            pass.roots.extend(roots);
            pass.sheets.extend(sheets);
            pass.selectors.extend(selectors);
            pass.moved |= moved;
            pass.links_dirty |= links_dirty;
            pass.full |= full;
        }
        let flips = interactable_flips(state, &names, &mut pass, &cx.buf);
        let release = !pass.live && pass.store.is_empty();
        // (the pass back in place before its changes are delivered: a layer's hook reads the styled values this pass gave,
        // `styles::styled` and `non_interactable` alike)
        state.styles.pass = pass;
        deliver(engine, state, &mut cx.buf, server);
        if server {
            state.sched.hold(false);
        }
        if release {
            cx.buf.release();
        }
        state.styles.pass.scratch = cx.buf;
        if !flips.is_empty() {
            let hooks = engine.hooks.borrow();
            for id in flips {
                super::flip_gui_state(state, &engine.reflection, &hooks, &names, id);
            }
        }
        std::mem::take(&mut cx.warnings)
    };
    for warning in warnings {
        engine.output("warn", warning, None);
    }
}

/// The GuiObjects this pass changed the styled Interactable of between false and not (`Pass::ni_off` follows): those whose
/// own Interactable and ancestors leave it to the style flip their GuiState
fn interactable_flips(state: &State, names: &Names, pass: &mut Pass, buf: &PassScratch) -> Vec<InstanceId> {
    let mut flips = Vec::new();
    for change in &buf.changes {
        if !change.names(&buf.change_names).contains(&names.interactable) {
            continue;
        }
        let id = change.id;
        let off = pass.store.get(&id).and_then(|entry| entry.get(names.interactable)).and_then(Value::as_bool) == Some(false);
        let was = if off { !pass.ni_off.insert(id) } else { pass.ni_off.remove(&id) };
        if was != off && state.dom.get(id).is_some() {
            flips.push(id);
        }
    }
    flips
}

/// Calls `emit` for each name whose styled value differs between two sorted lists (every name either holds when `all`).
#[inline]
fn diff_into(before: &[(NameId, Value)], after: &[(NameId, Value)], all: bool, mut emit: impl FnMut(NameId)) {
    let (mut i, mut j) = (0, 0);
    while i < before.len() && j < after.len() {
        let (bn, bv) = &before[i];
        let (an, av) = &after[j];
        match bn.cmp(an) {
            std::cmp::Ordering::Less => {
                emit(*bn);
                i += 1;
            }
            std::cmp::Ordering::Greater => {
                emit(*an);
                j += 1;
            }
            std::cmp::Ordering::Equal => {
                if all || !av.same(bv) {
                    emit(*bn);
                }
                i += 1;
                j += 1;
            }
        }
    }
    for (bn, _) in &before[i..] {
        emit(*bn);
    }
    for (an, _) in &after[j..] {
        emit(*an);
    }
}

/// Steps the running transitions to the pass's time, in the order they started; the values they move are this pass's changes
fn step(cx: &mut Cx, state: &State, pass: &mut Pass, will_run: bool) {
    let now = state.sched.now;
    let track_map = will_run || pass.running.multi_instance;
    let slots_len = pass.running.slots.len();
    for idx in 0..slots_len {
        let Some(running) = pass.running.slots[idx].as_mut() else { continue };
        let id = running.id;
        let of = running.pseudo;
        let name = running.name;
        let (value, done) = running.step(state, now);
        let gone = done && running.to.is_none();
        let Some(entry) = pass.store.get_mut(&id) else {
            pass.running.remove_slot(idx, (id, of, name));
            continue;
        };
        let Some(values) = entry.values_of_mut(of) else {
            pass.running.remove_slot(idx, (id, of, name));
            continue;
        };
        let mut mask_dirty = false;
        let changed = match values.binary_search_by_key(&name, |(held, _)| *held) {
            Ok(pos) => {
                let diff = !values[pos].1.same(&value);
                if gone {
                    values.remove(pos);
                    mask_dirty = true;
                } else {
                    values[pos].1 = value;
                }
                diff
            }
            Err(pos) => {
                if !gone {
                    values.insert(pos, (name, value));
                    mask_dirty = true;
                }
                true
            }
        };
        if mask_dirty && of.is_none() {
            entry.recompute_mask();
        }
        if done {
            pass.running.remove_slot(idx, (id, of, name));
        }
        if changed {
            cx.record_step(id, of, name, track_map);
        }
    }
    pass.running.maybe_compact();
}

fn run(cx: &mut Cx, state: &mut State, pass: &mut Pass) {
    let full = pass.full;
    let roots = std::mem::take(&mut pass.roots);
    let sheets = std::mem::take(&mut pass.sheets);
    let selectors = std::mem::take(&mut pass.selectors);
    let names = cx.names;
    let mut extra_roots: Vec<InstanceId> = Vec::new();
    let check_links = full || pass.links_dirty;
    if check_links {
        // Each parent's first link child, and each link's sheet now
        pass.first_links.clear();
        let links = state.dom.instances_of_class(names.link);
        for &link in &links {
            let Some(parent) = state.dom.at(link).parent else { continue };
            let place = state.dom.sibling_place(link);
            pass.first_links
                .entry(parent)
                .and_modify(|first| {
                    if place < state.dom.sibling_place(*first) {
                        *first = link;
                    }
                })
                .or_insert(link);
        }
        let mut now: FxHashMap<InstanceId, Option<InstanceId>> = FxHashMap::with_capacity_and_hasher(links.len(), Default::default());
        for &link in &links {
            let sheet = link_sheet(state, &names, link, cx.game);
            if pass.links.get(&link) != Some(&sheet)
                && let Some(parent) = state.dom.at(link).parent
            {
                extra_roots.push(parent);
                cx.applied.insert(link);
            }
            now.insert(link, sheet);
        }
        pass.links = now;
        pass.links_dirty = false;
    }
    // The cascades: those holding a changed sheet, or a sheet that left or entered the DataModel, are made again
    if full {
        pass.cascades.clear();
    } else if !sheets.is_empty() || pass.moved {
        let game = cx.game;
        pass.cascades.retain(|_, cascade| {
            !cascade.members.iter().any(|&(sheet, inside)| sheets.contains(&sheet) || (state.dom.get(sheet).is_some_and(|_| in_data_model(state, sheet, game)) != inside))
        });
    }
    // (a link whose cascade is made now restyles what it reaches)
    let rebuild_ancestors = full || check_links || !sheets.is_empty() || pass.moved;
    if rebuild_ancestors {
        let linked: Vec<(InstanceId, InstanceId)> = pass.links.iter().filter_map(|(&link, sheet)| sheet.map(|sheet| (link, sheet))).collect();
        for (link, sheet) in linked {
            if !pass.cascades.contains_key(&sheet) {
                cx.cascade(state, pass, sheet);
                cx.affected.insert(link);
            }
        }
        pass.rebuild_ancestor_bits(&state.dom, &names);
    }
    cx.first_links = std::mem::take(&mut pass.first_links);
    cx.any_cascade_states = pass.cascades.values().any(|cascade| cascade.states);
    // Every instance a link reaches on a full pass (and those the store held, which may have left)
    if full {
        let mut tops: Vec<InstanceId> = cx.first_links.keys().copied().collect();
        tops.retain(|&parent| {
            let mut at = state.dom.at(parent).parent;
            while let Some(here) = at {
                if cx.first_links.contains_key(&here) {
                    return false;
                }
                at = state.dom.at(here).parent;
            }
            true
        });
        let had_store = !pass.store.is_empty();
        let dedup = had_store || tops.len() > 1;
        for top in tops {
            cx.walk(state, pass, top, true, dedup);
        }
        if had_store {
            let held: Vec<InstanceId> = pass.store.keys().copied().collect();
            for id in held {
                if !cx.visited.contains(&id) {
                    cx.walk(state, pass, id, true, true);
                }
            }
        }
    } else {
        let total_walks = roots.len() + extra_roots.len() + cx.affected.len();
        let dedup = total_walks > 1;
        for root in roots.iter().copied().chain(extra_roots) {
            cx.walk(state, pass, root, true, dedup);
        }
        if !cx.affected.is_empty() {
            let affected: Vec<InstanceId> = cx.affected.iter().copied().collect();
            for link in affected {
                if let Some(parent) = state.dom.get(link).and_then(|instance| instance.parent) {
                    cx.walk(state, pass, parent, false, dedup);
                }
            }
        }
    }
    pass.first_links = std::mem::take(&mut cx.first_links);
    // SelectorError of the rules written, and of the rules nested in them, that no cascade composed
    if !selectors.is_empty() {
        let mut selectors = selectors;
        let mut rules = std::mem::take(&mut pass.rules);
        let mut stack: Vec<InstanceId> = Vec::new();
        for rule in selectors.drain() {
            stack.push(rule);
            while let Some(at) = stack.pop() {
                let Some(instance) = state.dom.get(at) else { continue };
                if instance.class != names.rule {
                    continue;
                }
                let has_children = !instance.children.is_empty();
                cx.selector(state, &mut rules, at);
                if has_children {
                    stack.extend(rules_of(state, at));
                }
            }
        }
        pass.rules = rules;
        pass.selectors = selectors;
    }
}

/// The pass's signals and the layers' hooks (hooks.property_changed with State::styled_write raised, on a client; a
/// pseudo-instance's value with State::styled_pseudo its class)
fn deliver(engine: &Engine, state: &mut State, buf: &mut PassScratch, server: bool) {
    if buf.changes.is_empty() {
        return;
    }
    let Some(names) = state.styles.names else { return };
    let styled = state.styles.styled.clone();
    let changes = &buf.changes;
    let change_names = &buf.change_names;
    let change_pseudo = &buf.change_pseudo;
    let signal_buf = &mut buf.signal_buf;
    for change in changes {
        let id = change.id;
        let Some(instance) = state.dom.get(id) else { continue };
        if !instance.has_cold() {
            continue;
        }
        let Some(signals) = instance.cold().signals.as_ref() else { continue };
        if !server {
            // (a client's signals wait for the frame's state pass, one set an instance: release)
            let changed = change.names(change_names);
            let pass = &mut state.styles.pass;
            let at = *pass.held_at.entry(id).or_insert_with(|| {
                pass.held.push(HeldSignals { id, reach: false, names: Vec::new() });
                pass.held.len() - 1
            });
            let entry = &mut pass.held[at];
            entry.reach |= change.reach;
            for &name in changed {
                if !entry.names.contains(&name) {
                    entry.names.push(name);
                }
            }
            continue;
        }
        let styled_changed = signals.event(names.styled_changed);
        let has_styled = if !signals.styled.is_empty() && (change.reach || change.names_len > 0) {
            signal_buf.clear();
            signal_buf.extend_from_slice(&signals.styled);
            true
        } else {
            false
        };
        let class = instance.class;
        if let Some(signal) = styled_changed {
            core::fire(state, signal, Vec::new());
        }
        if has_styled {
            let names_slice = change.names(change_names);
            for &(name, signal) in signal_buf.iter() {
                if change.reach {
                    core::fire(state, signal, Vec::new());
                } else {
                    let target = if styled.as_ref().is_some_and(|s| s.is_legacy(name)) {
                        styled.as_ref().and_then(|s| s.target(&engine.reflection, class, name)).map_or(name, |t| t.name)
                    } else {
                        name
                    };
                    if names_slice.contains(&super::view(&names, class, target)) {
                        core::fire(state, signal, Vec::new());
                    }
                }
            }
        }
    }
    if server {
        return;
    }
    let hooks = engine.hooks.borrow();
    state.styled_write = true;
    if hooks.has_unkeyed_property_hooks() {
        for change in changes {
            if state.dom.get(change.id).is_none() {
                continue;
            }
            for &name in change.names(change_names) {
                hooks.run_property_changed(state, change.id, name);
            }
            let pseudo_slice = change.pseudo(change_pseudo);
            if !pseudo_slice.is_empty() {
                for &(class, name) in pseudo_slice {
                    state.styled_pseudo = Some(class);
                    hooks.run_property_changed(state, change.id, name);
                }
                state.styled_pseudo = None;
            }
        }
    } else {
        let mut last_name = NameId::MAX;
        let mut last_mask = 0u32;
        for change in changes {
            let names_slice = change.names(change_names);
            let pseudo_slice = change.pseudo(change_pseudo);
            let mut checked_alive = false;
            let mut alive = true;
            for &name in names_slice {
                let mask = if name == last_name {
                    last_mask
                } else {
                    last_name = name;
                    last_mask = hooks.styled_write_mask(name);
                    last_mask
                };
                if mask != 0 {
                    if !checked_alive {
                        checked_alive = true;
                        alive = state.dom.get(change.id).is_some();
                    }
                    if !alive {
                        break;
                    }
                    hooks.run_property_changed(state, change.id, name);
                }
            }
            if !alive || pseudo_slice.is_empty() {
                continue;
            }
            let mut set_pseudo = false;
            for &(class, name) in pseudo_slice {
                let mask = if name == last_name {
                    last_mask
                } else {
                    last_name = name;
                    last_mask = hooks.styled_write_mask(name);
                    last_mask
                };
                if mask != 0 {
                    if !checked_alive {
                        checked_alive = true;
                        alive = state.dom.get(change.id).is_some();
                    }
                    if !alive {
                        break;
                    }
                    state.styled_pseudo = Some(class);
                    set_pseudo = true;
                    hooks.run_property_changed(state, change.id, name);
                }
            }
            if set_pseudo {
                state.styled_pseudo = None;
            }
        }
    }
    state.styled_write = false;
}
