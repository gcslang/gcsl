//! Conservative dependency discovery before checking a function or unit.
//! Visit names in source order so the engine can request other answers
//! first without depending on the order in which jobs happen to run.

use std::collections::{HashMap, HashSet};
use std::hash::Hash;

use gcsl2_syntax::SyntaxKind;
use gcsl2_syntax::green::GreenRef;

use super::DefId;
use crate::{Definition, UnitId};

/// How many methods of one name [`Declared::callees`] lists, at most: a
/// name more `impl`s give than this is left for checking to ask for.
///
/// [`Declared::callees`]: crate::Declared::callees
const MAX_CALLEE_METHODS: usize = 8;

/// Deduplicate without changing encounter order. Most definitions use
/// very few names. A large generated body, however, can have thousands
/// of distinct identifiers and should not scan the prefix for each one.
struct Ordered<T> {
    items: Vec<T>,
    seen: Option<HashSet<T>>,
}

impl<T: Copy + Eq + Hash> Ordered<T> {
    fn new() -> Self {
        Self {
            items: Vec::new(),
            seen: None,
        }
    }

    fn add(&mut self, item: T) {
        let new = if self.items.len() < 16 {
            !self.items.contains(&item)
        } else {
            self.seen
                .get_or_insert_with(|| self.items.iter().copied().collect())
                .insert(item)
        };
        if new {
            self.items.push(item);
        }
    }
}

impl crate::Declared {
    /// The other units unit `unit`'s statements may read a field of, found
    /// from the names they read, which declaring found, without checking
    /// them: a unit read through an import of it, as in `near.total`, and a
    /// directory above whose statements bind a name they read. In the order
    /// first named. Its definitions' bodies are not looked at: they have
    /// callees of their own, and [`units_reached`](Self::units_reached)
    /// adds what they read. A computation that checks the statements alone asks for these
    /// units' answers first, so that one not known yet costs it no checking.
    pub fn units_read(&self, unit: UnitId) -> Vec<UnitId> {
        let reads = &self.units[unit.index()].declarations.reads;
        if reads.is_empty() {
            return Vec::new();
        }
        let files = &self.modules.unit(unit).files;
        let mut found = Ordered::new();
        let mut chain = Vec::new();
        let mut at = Some(unit);
        while let Some(owner) = at {
            // Look across the files in order, taking the first private
            // binding of each name. A single file already has this map.
            let private = self.units[owner.index()].scope.as_ref().and_then(|scope| {
                if scope.private.is_empty() {
                    return None;
                }
                if let [file] = files.as_slice() {
                    return scope
                        .private
                        .get(&file.file)
                        .map(std::borrow::Cow::Borrowed);
                }
                let mut first = HashMap::new();
                for file in files {
                    if let Some(bindings) = scope.private.get(&file.file) {
                        for (name, &binding) in bindings {
                            first.entry(name.clone()).or_insert(binding);
                        }
                    }
                }
                Some(std::borrow::Cow::Owned(first))
            });
            chain.push((owner, private));
            at = self.modules.unit(owner).parent;
        }
        let mut add = |other: UnitId| {
            if other != unit {
                found.add(other);
            }
        };
        for name in reads {
            for &(owner, ref private) in &chain {
                let state = &self.units[owner.index()];
                let binding = private
                    .as_ref()
                    .and_then(|names| names.get(name))
                    .or_else(|| state.scope.as_ref()?.names.get(name));
                if let Some(binding) = binding {
                    if let Some(crate::module::Imported::Unit(imported)) =
                        self.imported.get(binding)
                    {
                        add(*imported);
                    }
                    break;
                }
                if state.public.contains_key(name) {
                    add(owner);
                    break;
                }
            }
        }
        found.items
    }

    /// The other top-level definitions `definition` may use, found from its
    /// syntax alone, without checking it: those that each name it reads
    /// means at its unit's top level, its own unit's or one above it,
    /// directly or through an import; those named by a field read through
    /// an import of a unit; and the methods of each name it reads that
    /// fewer than `MAX_CALLEE_METHODS` `impl`s give. In the order they
    /// are first named, without `definition` itself.
    ///
    /// It can list one it does not use, as one whose name a local hides,
    /// and leave out one it does, as a method of a name many `impl`s give.
    /// A computation that checks `definition` alone asks for these first,
    /// before it checks anything: so that one its engine cannot compute
    /// inside it, which it must give up for, costs it no checking. See
    /// [`crate::Declared::check_definition`].
    pub fn callees(&self, definition: Definition) -> Vec<Definition> {
        self.callees_and_units(definition).0
    }

    /// The callees of `definition`, as [`callees`](Self::callees) finds
    /// them, and the other units whose fields its body may read, as
    /// [`units_read`](Self::units_read) finds a unit's statements', with a
    /// unit a name it reads is imported from: found in one walk of its
    /// body.
    pub(crate) fn callees_and_units(
        &self,
        definition: Definition,
    ) -> (Vec<Definition>, Vec<UnitId>) {
        let def = &self.defs[definition.0];
        let Some(unit) = def.unit else {
            return (Vec::new(), Vec::new());
        };
        let mut units = Ordered::new();
        let file = def.syntax.span().file;
        let mut chain = Vec::new();
        let mut at = Some(unit);
        while let Some(unit) = at {
            chain.push((unit, &self.units[unit.index()]));
            at = self.modules.unit(unit).parent;
        }
        // As `Scopes::in_scope` finds a name at a unit's top level, from
        // `file`.
        let lookup = |name: &str| {
            chain.iter().find_map(|(_, state)| {
                let scope = state.scope.as_ref()?;
                let public = scope.names.get(name).copied();
                let private = scope
                    .private
                    .get(&file)
                    .and_then(|names| names.get(name))
                    .copied();
                match (public, private) {
                    (Some(public), Some(private))
                        if public > private && self.bindings[public.0].name_span.file == file =>
                    {
                        Some(public)
                    }
                    (public, None) => public,
                    (_, private) => private,
                }
            })
        };
        let declared_in = |unit: UnitId, name: &str| {
            let binding = self.units[unit.index()]
                .scope
                .as_ref()?
                .names
                .get(name)
                .copied()?;
            self.bindings[binding.0].def
        };
        let mut found = Ordered::new();
        let mut add = |id: DefId| {
            if id.0 != definition.0 && self.defs[id.0].is_top_level() {
                found.add(Definition(id.0));
            }
        };
        let root = self.files[&file].syntax();
        let node = def.syntax.ptr.to_node(&root);
        // Borrow names from the tree. Qualified field reads contribute
        // their callees first, then the direct reads in encounter order.
        let mut names = Ordered::new();
        for each in GreenRef::of(&node).descendants() {
            match each.kind() {
                SyntaxKind::NameRef => {
                    if let Some(name) = each.name() {
                        names.add(name);
                    }
                }
                // A field read through an import of a unit.
                SyntaxKind::FieldExpr => {
                    let mut children = each.children_with_field_names();
                    let Some((object, false)) = children.next() else {
                        continue;
                    };
                    if object.kind() == SyntaxKind::NameRef
                        && let Some(binding) = object.name().and_then(lookup)
                        && let Some(crate::module::Imported::Unit(unit)) =
                            self.imported.get(&binding)
                        && let Some((field, _)) = children.find(|(_, field)| *field)
                        && let Some(id) = field.name().and_then(|name| declared_in(*unit, name))
                    {
                        add(id);
                    }
                }
                _ => {}
            }
        }
        for name in names.items {
            // The unit whose field the name may be, as `units_read` finds a
            // statement's, or the one it is imported from.
            for &(owner, state) in &chain {
                let binding = state.scope.as_ref().and_then(|scope| {
                    scope
                        .private
                        .get(&file)
                        .and_then(|names| names.get(name))
                        .or_else(|| scope.names.get(name))
                });
                if let Some(binding) = binding {
                    if let Some(
                        crate::module::Imported::Unit(other)
                        | crate::module::Imported::Name(other, _),
                    ) = self.imported.get(binding)
                    {
                        units.add(*other);
                    }
                    break;
                }
                if state.public.contains_key(name) {
                    units.add(owner);
                    break;
                }
            }
            if let Some(binding) = lookup(name) {
                if let Some(id) = self.bindings[binding.0].def {
                    add(id);
                } else if let Some(crate::module::Imported::Name(unit, name)) =
                    self.imported.get(&binding)
                    && let Some(id) = declared_in(*unit, name)
                {
                    add(id);
                }
            }
            let methods = self.methods.get(name).map_or(&[][..], Vec::as_slice);
            if methods.len() <= MAX_CALLEE_METHODS {
                for method in methods {
                    add(method.source);
                }
            }
            let statics = self.statics.get(name).map_or(&[][..], Vec::as_slice);
            if statics.len() <= MAX_CALLEE_METHODS {
                for &index in statics {
                    for method in &self.impls[index].methods {
                        if *method.name == *name {
                            add(method.source);
                        }
                    }
                }
            }
        }
        (found.items, units.items)
    }
}
