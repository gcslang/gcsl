//! Checking blocks: their statements, bindings and scopes.
//!
//! A block, like a file, keeps two lists:
//!
//! - its **names**, which code in it can refer to;
//! - its **fields**, which the object it gives holds.
//!
//! `let x = …` adds a name, `x = …` a name and a field, and `...s` every
//! field of `s` but no names: names come only from declarations, so what a
//! name means never depends on what a spread happens to contain. A spread
//! does replace the values of fields declared above it, and their names
//! follow, so code after the spread sees the new values.
//!
//! A spread of a value of a type parameter, whose fields the checker cannot
//! list, gives the block every field the value has, whatever they are: the
//! block's type is then `{ ...T; … }`, with the fields declared after it.
//! A field declared above such a spread could be replaced by it, so it is
//! reported.
//!
//! A field can be declared with a key that is not a name, `[80] =
//! "http"`, or whose name is computed, `$name = 1`. A key known before the
//! program runs gives a field like any other, without a name to refer to
//! it by. One known only while it runs gives a field the block's type
//! cannot list, which a type for other fields describes, as in `{ [String]:
//! Int }`; that two such keys are the same is found only then.
//!
//! A block that declares or spreads fields gives an object of them.
//! Otherwise it gives its last expression's value, or the empty object,
//! `{}`, if it does not end in one.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use gcsl2_diagnostics::{Applicability, Diagnostic, Edit, FileId, Span, TextRange};
use gcsl2_runtime::ir::{FieldSource, NodeKind, ObjectNode};
use gcsl2_runtime::{Int, Sequence, Value};
use gcsl2_syntax::ast::{
    AssignOp, Assignment, Binding, Expr, ExprStmt, ListPatternItem, NameRef, Pattern, PrefixOp,
    Spread, Stmt, TypeAnnotation,
};
use gcsl2_syntax::green::GreenRef;
use gcsl2_syntax::{SyntaxKind, SyntaxToken, name};

use crate::expr::{Operand, Operands, quoted};
use crate::flow::Read;
use crate::suggest::{similar, splits};
use crate::ty::ObjectTy;
use crate::{Checker, SlotAt, Ty, Typed};

mod parallel;

/// Identifies a binding.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub(crate) struct BindingId(pub(crate) usize);

/// One value of a binding: its declaration's, or one an assignment, a
/// spread, a branch or a loop gave it. Each has a type of its own: a
/// binding whose type is inferred takes the type of whatever is assigned to
/// it.
#[derive(Clone, Debug)]
pub(crate) struct Version {
    /// The slot holding the value; `None` if the value is wrong.
    pub(crate) slot: Option<SlotAt>,
    /// When it was made: versions are numbered in the order they are made.
    pub(crate) seq: u64,
    /// Whether it is used.
    pub(crate) read: bool,
    /// Where it was given.
    pub(crate) span: Span,
    /// Its type.
    pub(crate) ty: Ty,
    /// The assignments that may have given it its value, so that a
    /// diagnostic about a use can point back at them. Empty for the
    /// declaration's value.
    pub(crate) assigned: Arc<[Assigned]>,
}

/// An assignment that may have given a binding its value: where it is, and
/// the type of the value it gave.
#[derive(Clone, Debug)]
pub(crate) struct Assigned {
    pub(crate) span: Span,
    pub(crate) ty: Ty,
}

/// The assignments of `lists` together, each once, in the order first
/// met.
pub(crate) fn join_assigned<'a>(
    lists: impl IntoIterator<Item = &'a [Assigned]>,
) -> Arc<[Assigned]> {
    let mut joined: Vec<Assigned> = Vec::new();
    for assigned in lists.into_iter().flatten() {
        if !joined.iter().any(|other| other.span == assigned.span) {
            joined.push(assigned.clone());
        }
    }
    joined.into()
}

/// A binding: what a declaration made a name refer to.
#[derive(Clone)]
pub(crate) struct BindingInfo {
    pub(crate) name: Arc<str>,
    /// Where the name is declared.
    pub(crate) name_span: Span,
    /// Whether it is a local, declared with `let`, rather than a field.
    pub(crate) local: bool,
    /// The `mut` that lets it change, and the space after it, if any.
    pub(crate) mut_range: Option<TextRange>,
    /// The type written for it, and where, if one was. A written type pins
    /// the binding: every value it takes must fit it, and has it.
    pub(crate) written: Option<(Ty, Span)>,
    /// The type of the value it was declared with.
    pub(crate) declared: Ty,
    /// Its current value.
    pub(crate) current: Version,
    /// Whether any of its values is used.
    pub(crate) read: bool,
    /// Whether it was ever assigned to.
    pub(crate) assigned: bool,
    /// The definition it names, if it is one.
    pub(crate) def: Option<crate::function::DefId>,
    /// If it is a call-only parameter, the hidden binding that holds the
    /// state its calls take and leave.
    pub(crate) call_only: Option<BindingId>,
    /// The type it names, if it names one.
    pub(crate) ty_binding: Option<crate::named::TypeBinding>,
    /// For a type, the definition of its name declared beside it, which
    /// calling the type calls.
    pub(crate) attached: Option<crate::function::DefId>,
}

/// Where a field of a block's object comes from.
#[derive(Clone)]
enum Source {
    /// A field declared in the block.
    Binding(BindingId),
    /// Field `field` of the block's spread `spread`.
    Spread { spread: usize, field: usize },
}

#[derive(Clone)]
struct FieldEntry {
    name: Arc<str>,
    /// The field's type, if a spread gave it; a declared field has its
    /// binding's.
    ty: Ty,
    source: Source,
    /// The binding that declared the field, if one did. A spread that
    /// replaces the field's value updates it.
    binding: Option<BindingId>,
    /// Where the block declared the field, if it did.
    declared: Option<Span>,
    /// The spread that last gave the field its value, if one did.
    spread: Option<usize>,
    /// Whether a spread whose fields the checker cannot list came after
    /// it, which may have replaced it: it is still made, but its type is
    /// not known.
    hidden: bool,
    /// The literal type of its key, if its key is not a name, as in `[80]
    /// = "http"`.
    key: Option<Ty>,
}

/// A definition of a kind other than `fn` that a block's object holds,
/// which is not one of its fields.
#[derive(Clone)]
struct DefinitionEntry {
    /// Its kinded key, as in `test@boots`.
    key: Arc<str>,
    /// The binding that declared it, if the block did; its value is the
    /// binding's.
    binding: Option<BindingId>,
    /// The spread that gave it, if one did, and its type there.
    spread: Option<usize>,
    ty: Ty,
    /// Where the block declared it, if it did.
    declared: Option<Span>,
}

#[derive(Clone)]
struct SpreadEntry {
    /// The slot holding the spread object; `None` if it is wrong.
    slot: Option<SlotAt>,
    span: Span,
    /// The spread expression's text, if it is short enough to read a
    /// field through, as in `base` or `config.defaults`.
    reference: Option<String>,
    /// Where the spread object's fields were written, if that is known.
    origins: Option<crate::ty::IndexedOrigins>,
}

#[derive(Clone)]
struct ReceiverField {
    binding: BindingId,
    expected: Ty,
    at: Span,
    /// If inherited, only a function copied by this spread or an
    /// earlier one can depend on the field's value at that point.
    spread: Option<usize>,
}

/// A block's names and fields. A definition enters the enclosing scopes
/// by moving them onto its own stack. Share their contents until a write
/// so checking each function doesn't copy every declaration in the file.
#[derive(Clone, Default)]
pub(crate) struct Scope(Arc<ScopeData>);

impl std::ops::Deref for Scope {
    type Target = ScopeData;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl std::ops::DerefMut for Scope {
    fn deref_mut(&mut self) -> &mut Self::Target {
        Arc::make_mut(&mut self.0)
    }
}

#[test]
fn entering_an_enclosing_scope_shares_names_until_a_checker_changes_them() {
    let mut scope = Scope::default();
    scope.names.insert("original".into(), BindingId(1));
    let mut copy = scope.clone();
    assert!(Arc::ptr_eq(&scope.0, &copy.0));
    copy.names.insert("local".into(), BindingId(2));
    assert_eq!(copy.names["original"], BindingId(1));
    assert!(!scope.names.contains_key("local"));
}

#[derive(Clone, Default)]
pub(crate) struct ScopeData {
    pub(crate) names: HashMap<Arc<str>, BindingId>,
    /// Each parameter's binding and position, including a call-only
    /// parameter's hidden state. Keep these with the parameter names so
    /// a nested definition sees them even when checked on demand.
    pub(crate) params: Vec<(BindingId, usize)>,
    /// Whether it is a unit's scope, whose files' top-level `let`s and
    /// imports are private to each: see [`crate::module`].
    pub(crate) unit: bool,
    /// In a unit's scope, the names private to each of its files.
    pub(crate) private: HashMap<FileId, HashMap<Arc<str>, BindingId>>,
    /// Whether a clash is possible, before looking up its first file.
    /// Only merged files need this index.
    private_names: std::sync::OnceLock<Arc<HashSet<Arc<str>>>>,
    declared: Vec<BindingId>,
    /// Whether the block is an object block: one that declares or spreads
    /// fields, whose definitions are fields too.
    pub(crate) object: bool,
    fields: Vec<FieldEntry>,
    /// A method can be called on the completed object. Mutable fields
    /// it reads must still satisfy the types it was checked against.
    receiver_fields: Vec<ReceiverField>,
    /// First visible position of each named field. Keep the vector as
    /// the source of field order. Short blocks need no index.
    field_index: std::sync::OnceLock<HashMap<Arc<str>, usize>>,
    /// The definitions of other kinds its object holds, in order, each key
    /// once.
    definitions: Vec<DefinitionEntry>,
    spreads: Vec<SpreadEntry>,
    /// Names already warned to differ from a spread's field.
    warned: HashSet<Arc<str>>,
    /// The spreads whose fields the checker cannot list, as those of a
    /// value of a type parameter, and the fields whose keys are computed,
    /// in order.
    dynamic: Vec<DynamicItem>,
    /// The type parameters those spreads hold the fields of.
    open_vars: Vec<Ty>,
    /// The fields those spreads are known to have, and their types.
    open_fields: Vec<(Arc<str>, Ty)>,
    /// The fields whose keys are not names that those spreads are known to
    /// have, and the types of their other fields.
    open_keyed: Vec<(Ty, Ty)>,
    open_rests: Vec<(Ty, Ty)>,
    /// Whether a spread in it is wrong, so that its object's type is not
    /// known.
    broken: bool,
    /// Where a computation that records facts keeps what it declares, if
    /// it does: see [`Checker::note_scope`].
    pub(crate) record: Option<u32>,
}

#[test]
fn cached_private_names_follow_scope_copies_and_statement_additions() {
    let mut original = Scope::default();
    let file = FileId::from_index(1);
    original.put_private(file, "first".into(), BindingId(1));
    assert!(original.has_private("first"));
    let mut copy = original.clone();
    copy.put_private(file, "second".into(), BindingId(2));
    assert!(copy.has_private("second"));
    assert!(!original.has_private("second"));
    let changes = copy.added_since(&original).unwrap();
    original.add(changes);
    assert!(original.has_private("second"));
}

impl ScopeData {
    fn has_private(&self, name: &str) -> bool {
        !self.private.is_empty()
            && self
                .private_names
                .get_or_init(|| {
                    Arc::new(
                        self.private
                            .values()
                            .flat_map(|names| names.keys().cloned())
                            .collect(),
                    )
                })
                .contains(name)
    }

    fn put_private(&mut self, file: FileId, name: Arc<str>, id: BindingId) {
        if let Some(names) = self.private_names.get_mut() {
            Arc::make_mut(names).insert(name.clone());
        }
        self.private.entry(file).or_default().insert(name, id);
    }
}

impl Scope {
    /// A spread has a field of this name, but a bare name reads a
    /// different binding. Rechecking a definition after such a spread
    /// could introduce a warning that didn't apply at its declaration.
    pub(crate) fn conflicting_spread(&self, name: &str, id: BindingId) -> Option<usize> {
        if self.spreads.is_empty() || self.warned.contains(name) {
            return None;
        }
        let field = &self.fields[self.field(name)?];
        field.spread.filter(|_| field.binding != Some(id))
    }

    fn field(&self, name: &str) -> Option<usize> {
        if self.fields.len() < 32 {
            return self
                .fields
                .iter()
                .position(|field| &*field.name == name && !field.hidden && field.key.is_none());
        }
        self.field_index
            .get_or_init(|| {
                let mut index = HashMap::with_capacity(self.fields.len());
                for (at, field) in self.fields.iter().enumerate() {
                    if !field.hidden && field.key.is_none() {
                        index.entry(field.name.clone()).or_insert(at);
                    }
                }
                index
            })
            .get(name)
            .copied()
    }

    /// Replacing a field keeps its name and position. For a new field
    /// update an existing index without rebuilding it on every insert.
    fn put_field(&mut self, existing: Option<usize>, entry: FieldEntry) {
        if let Some(at) = existing {
            debug_assert_eq!(self.fields[at].key, entry.key);
            debug_assert!(entry.key.is_some() || self.fields[at].name == entry.name);
            self.fields[at] = entry;
        } else {
            let at = self.fields.len();
            if !entry.hidden
                && entry.key.is_none()
                && let Some(index) = self.field_index.get_mut()
            {
                index.entry(entry.name.clone()).or_insert(at);
            }
            self.fields.push(entry);
        }
    }

    /// Adds `entry` to the definitions its object holds, in place of one of
    /// the same key.
    fn put_definition(&mut self, entry: DefinitionEntry) {
        match self
            .definitions
            .iter()
            .position(|definition| definition.key == entry.key)
        {
            Some(index) => self.definitions[index] = entry,
            None => self.definitions.push(entry),
        }
    }

    /// Every binding it refers to, by name or as a field's.
    pub(crate) fn bindings(&self) -> Vec<BindingId> {
        let mut found: Vec<BindingId> = self.names.values().copied().collect();
        found.extend(
            self.private
                .values()
                .flat_map(|names| names.values().copied()),
        );
        found.extend(self.declared.iter().copied());
        for field in &self.fields {
            found.extend(field.binding);
            if let Source::Binding(id) = field.source {
                found.push(id);
            }
        }
        found.extend(
            self.definitions
                .iter()
                .filter_map(|definition| definition.binding),
        );
        found.sort_unstable();
        found.dedup();
        found
    }

    /// Every slot it holds itself: of its spreads, and of its fields whose
    /// keys are computed.
    pub(crate) fn slots(&self) -> Vec<SlotAt> {
        let mut found: Vec<SlotAt> = self
            .spreads
            .iter()
            .filter_map(|spread| spread.slot)
            .collect();
        for item in &self.dynamic {
            if let DynamicItem::Entry { key, value, .. } = item {
                found.extend(key.iter().chain(value).copied());
            }
        }
        found
    }

    /// Whether a type it holds names a lambda checked at each call, whose
    /// instances only the computation that made it can check.
    pub(crate) fn mentions_lambda(&self) -> bool {
        self.fields.iter().any(|field| field.ty.mentions_lambda())
            || self
                .definitions
                .iter()
                .any(|definition| definition.ty.mentions_lambda())
            || self.dynamic.iter().any(|item| match item {
                DynamicItem::Entry {
                    key_ty, value_ty, ..
                } => key_ty.mentions_lambda() || value_ty.mentions_lambda(),
                DynamicItem::Spread { .. } => false,
            })
            || self.open_vars.iter().any(Ty::mentions_lambda)
            || self.open_fields.iter().any(|(_, ty)| ty.mentions_lambda())
            || self
                .open_keyed
                .iter()
                .chain(&self.open_rests)
                .any(|(key, value)| key.mentions_lambda() || value.mentions_lambda())
    }

    /// What it has that `before`, the same scope before one statement was
    /// checked, did not: the names it made, and the fields it declared,
    /// after those it had. `None` if the statement changed what was there,
    /// as a spread does, which replaces fields above it.
    pub(crate) fn added_since(&self, before: &Scope) -> Option<Scope> {
        let unchanged = self.fields.len() >= before.fields.len()
            && self
                .fields
                .iter()
                .zip(&before.fields)
                .all(|(now, then)| now.name == then.name && now.binding == then.binding)
            && self.definitions.len() >= before.definitions.len()
            && self
                .definitions
                .iter()
                .zip(&before.definitions)
                .all(|(now, then)| now.key == then.key && now.binding == then.binding)
            && self.spreads.len() == before.spreads.len()
            && self.dynamic.len() == before.dynamic.len()
            && self.open_vars.len() == before.open_vars.len()
            && self.open_fields.len() == before.open_fields.len()
            && self.open_keyed.len() == before.open_keyed.len()
            && self.open_rests.len() == before.open_rests.len()
            && self.broken == before.broken
            && self.declared.starts_with(&before.declared);
        if !unchanged {
            return None;
        }
        let mut added = ScopeData {
            unit: self.unit,
            object: self.object && !before.object,
            ..ScopeData::default()
        };
        for (name, id) in &self.names {
            if before.names.get(name) != Some(id) {
                added.names.insert(name.clone(), *id);
            }
        }
        for (file, names) in &self.private {
            for (name, id) in names {
                if before.private.get(file).and_then(|names| names.get(name)) != Some(id) {
                    added.put_private(*file, name.clone(), *id);
                }
            }
        }
        added.declared = self.declared[before.declared.len()..].to_vec();
        added.fields = self.fields[before.fields.len()..].to_vec();
        added.receiver_fields = self.receiver_fields[before.receiver_fields.len()..].to_vec();
        added.definitions = self.definitions[before.definitions.len()..].to_vec();
        added.warned = self.warned.difference(&before.warned).cloned().collect();
        Some(Scope(Arc::new(added)))
    }

    /// Adds what `added`, what one statement added to this unit's scope
    /// ([`added_since`](Self::added_since)), has.
    pub(crate) fn add(&mut self, added: Scope) {
        let added = Arc::unwrap_or_clone(added.0);
        self.names.extend(added.names);
        for (file, names) in added.private {
            for (name, id) in names {
                self.put_private(file, name, id);
            }
        }
        self.declared.extend(added.declared);
        for field in added.fields {
            self.put_field(None, field);
        }
        self.definitions.extend(added.definitions);
        self.receiver_fields.extend(added.receiver_fields);
        self.warned.extend(added.warned);
        self.object |= added.object;
    }

    /// It, with each binding it refers to given by `binding`, and each slot
    /// it holds by `slot`.
    pub(crate) fn mapped(
        mut self,
        binding: &dyn Fn(BindingId) -> BindingId,
        slot: &dyn Fn(SlotAt) -> SlotAt,
    ) -> Self {
        for id in self.names.values_mut() {
            *id = binding(*id);
        }
        for names in self.private.values_mut() {
            for id in names.values_mut() {
                *id = binding(*id);
            }
        }
        for id in &mut self.declared {
            *id = binding(*id);
        }
        for field in &mut self.receiver_fields {
            field.binding = binding(field.binding);
        }
        for field in &mut self.fields {
            field.binding = field.binding.map(binding);
            if let Source::Binding(id) = &mut field.source {
                *id = binding(*id);
            }
        }
        for definition in &mut self.definitions {
            definition.binding = definition.binding.map(binding);
        }
        for spread in &mut self.spreads {
            spread.slot = spread.slot.map(slot);
        }
        for item in &mut self.dynamic {
            if let DynamicItem::Entry { key, value, .. } = item {
                *key = key.map(slot);
                *value = value.map(slot);
            }
        }
        self
    }
}

/// What a block's object holds that the checker cannot list.
#[derive(Clone)]
enum DynamicItem {
    /// Every field of a spread, by its number, after `before` fields.
    Spread { spread: u32, before: u32 },
    /// A field whose key is computed while the program runs.
    Entry {
        /// The slots holding its key and its value, unless either is
        /// wrong.
        key: Option<SlotAt>,
        value: Option<SlotAt>,
        /// The types of its key and its value.
        key_ty: Ty,
        value_ty: Ty,
        /// How many fields come before it.
        before: u32,
        /// Whether a spread of a type parameter's value came after it, which
        /// may have replaced it.
        hidden: bool,
        /// Where its key is.
        key_span: Span,
    },
}

/// The bindings, and the scopes of the blocks being checked, innermost
/// last.
#[derive(Default)]
pub(crate) struct Scopes {
    pub(crate) scopes: Vec<Scope>,
    /// Every binding, by its identifier: the program's, then the
    /// computation's own.
    pub(crate) bindings: crate::layered::Table<BindingInfo>,
    /// The file the code being checked is in, whose private names a
    /// unit's scope offers.
    pub(crate) file: Option<FileId>,
}

/// Most trials begin without any spread warnings, even in deeply
/// nested scopes. Keep only the scopes with names to restore.
pub(crate) struct Warnings {
    depth: usize,
    sets: Vec<(usize, HashSet<Arc<str>>)>,
}

impl Scopes {
    pub(crate) fn push(&mut self) {
        self.scopes.push(Scope::default());
    }

    pub(crate) fn current(&mut self) -> &mut Scope {
        self.scopes.last_mut().expect("a block is being checked")
    }

    /// The binding `name` refers to, and the index of the scope it is in.
    pub(crate) fn lookup(&self, name: &str) -> Option<(BindingId, usize)> {
        self.scopes
            .iter()
            .enumerate()
            .rev()
            .find_map(|(index, scope)| Some((self.in_scope(scope, name)?, index)))
    }

    /// The binding `name` refers to in `scope`, from the current file: in
    /// a unit's scope, the file's private one, unless the file declared a
    /// public one after it.
    /// The binding `name` referred to just before `before`, in the scopes
    /// here: the latest declared before it, of the innermost scope that
    /// has one. One declared at or after `before`, in its file, which
    /// hides it here, is passed over. See [`crate::properties`].
    pub(crate) fn lookup_before(&self, name: &str, before: Span) -> Option<BindingId> {
        let earlier = |id: &BindingId| {
            let at = self.bindings[id.0].name_span;
            at.file != before.file || at.range.start() < before.range.start()
        };
        self.scopes.iter().rev().find_map(|scope| {
            scope
                .declared
                .iter()
                .rev()
                .find(|id| &*self.bindings[id.0].name == name && earlier(id))
                .copied()
                .or_else(|| self.in_scope(scope, name).filter(earlier))
        })
    }

    pub(crate) fn in_scope(&self, scope: &Scope, name: &str) -> Option<BindingId> {
        self.in_scope_from(scope, name, self.file)
    }

    pub(crate) fn in_scope_from(
        &self,
        scope: &Scope,
        name: &str,
        file: Option<FileId>,
    ) -> Option<BindingId> {
        let public = scope.names.get(name).copied();
        if !scope.unit {
            return public;
        }
        let private = file.and_then(|file| scope.private.get(&file)?.get(name).copied());
        match (public, private) {
            (Some(public), Some(private))
                if public > private && Some(self.bindings[public.0].name_span.file) == file =>
            {
                Some(public)
            }
            (public, None) => public,
            (_, private) => private,
        }
    }

    /// The names each scope has warned about, outermost first.
    pub(crate) fn warned(&self) -> Warnings {
        let sets = self
            .scopes
            .iter()
            .enumerate()
            .filter(|(_, scope)| !scope.warned.is_empty())
            .map(|(index, scope)| (index, scope.warned.clone()))
            .collect();
        Warnings {
            depth: self.scopes.len(),
            sets,
        }
    }

    /// Goes back to having warned about only `warned`, which
    /// [`warned`](Self::warned) gave while the same scopes were open.
    pub(crate) fn restore_warned(&mut self, warned: Warnings) {
        debug_assert_eq!(warned.depth, self.scopes.len(), "the same scopes are open");
        for scope in &mut self.scopes {
            scope.warned.clear();
        }
        for (index, names) in warned.sets {
            self.scopes[index].warned = names;
        }
    }

    fn names(&self) -> impl Iterator<Item = &str> {
        let file = self.file;
        self.scopes.iter().flat_map(move |scope| {
            let private = file
                .and_then(|file| scope.private.get(&file))
                .into_iter()
                .flat_map(|names| names.keys());
            scope.names.keys().chain(private).map(|name| &**name)
        })
    }
}

impl Checker<'_> {
    /// Makes `name` refer to binding `id` in the current scope: privately
    /// to the current file if `private` is set and the scope is a unit's.
    /// A name declared in one file of a unit, and publicly in another, is
    /// reported.
    pub(crate) fn declare_name(&mut self, name: Arc<str>, id: BindingId, private: bool) {
        let file = self.file;
        let unit = self.unit_at(self.scopes.scopes.len() - 1);
        let scope = self.scopes.scopes.last().expect("a block is being checked");
        if scope.unit {
            let clash = if private {
                scope
                    .names
                    .get(&name)
                    .copied()
                    .filter(|other| self.scopes.bindings[other.0].name_span.file != file)
            } else {
                // The first other file, in the unit's order, that declares
                // it privately, whatever the files are numbered.
                let files = unit.map_or(&[][..], |unit| &self.modules.unit(unit).files[..]);
                if files.len() < 2 || scope.has_private(&name) {
                    files
                        .iter()
                        .filter(|other| other.file != file)
                        .find_map(|other| scope.private.get(&other.file)?.get(&name).copied())
                } else {
                    None
                }
            };
            if let Some(other) = clash {
                let first = self.scopes.bindings[other.0].name_span;
                let span = self.scopes.bindings[id.0].name_span;
                let diagnostic = self
                    .declared_twice("the name", &name, span, first)
                    .with_note("a name declared with `let` or by an `import` is private to its file, but would hide this one there");
                self.report(diagnostic);
            }
        }
        self.insert_name(name, id, private);
    }

    /// Makes `name` refer to binding `id` in the current scope, as
    /// [`declare_name`](Self::declare_name) does, without reporting a
    /// clash: for a name declared again where it was declared before.
    pub(crate) fn insert_name(&mut self, name: Arc<str>, id: BindingId, private: bool) {
        if self.recorder.is_some() {
            self.note_name(&name, id, private);
        }
        let file = self.file;
        let scope = self.scopes.current();
        if private && scope.unit {
            scope.put_private(file, name, id);
        } else {
            scope.names.insert(name, id);
        }
    }
}

/// When answering for one statement, either find it in the whole block
/// or supply just that statement and its original position in the file.
#[derive(Clone, Copy)]
pub(crate) enum Selection {
    All,
    At(usize),
    Single {
        /// Some if this is the file's last statement, with whether the
        /// file declares fields.
        last: Option<bool>,
        previous_end: Option<gcsl2_diagnostics::TextSize>,
    },
}

impl Checker<'_> {
    /// Checks a block's statements, in a scope already pushed for it. If
    /// `control` is set, the block is where `break` and `continue` can be
    /// used: a loop's body, or a block in one.
    pub(crate) fn block(&mut self, statements: &[Stmt], span: Span, control: bool) -> Typed {
        self.block_with(statements, None, Selection::All, span, control)
            .0
    }

    /// Checks a unit's statements, each in the file paired with it, in its
    /// scope, which is the current one, and whose declarations are made
    /// already. Keeps the result of the file run, if any. The unit's
    /// object is built separately from the fields of all its files.
    pub(crate) fn unit_block(
        &mut self,
        statements: &[(FileId, Stmt)],
        span: Span,
        entry: Option<FileId>,
        selection: Selection,
    ) -> Vec<SlotAt> {
        let (value, guards) = match statements {
            [(file, statement)] => self.block_with(
                std::slice::from_ref(statement),
                Some((std::slice::from_ref(file), entry)),
                selection,
                span,
                false,
            ),
            _ => {
                let (files, statements): (Vec<_>, Vec<_>) = statements.iter().cloned().unzip();
                self.block_with(&statements, Some((&files, entry)), selection, span, false)
            }
        };
        if entry.is_some() {
            self.entry_value = Some(value);
        }
        guards
    }

    /// A unit's object, of every field its files declare, whose scope is
    /// the current one.
    pub(crate) fn unit_object(&mut self, span: Span) -> Typed {
        self.object(span)
    }

    /// The type of an object of the current block's fields that have
    /// names, without making one.
    pub(crate) fn fields_ty(&self) -> Ty {
        let scope = self.scopes.scopes.last().expect("a block is being checked");
        let fields: Vec<(Arc<str>, Ty)> = scope
            .fields
            .iter()
            .filter(|field| !field.hidden && field.key.is_none())
            .map(|field| (field.name.clone(), self.field_ty(field).clone()))
            .collect();
        let origins = self.block_origins(self.scopes.scopes.len() - 1, &fields);
        Ty::Object(Arc::new(ObjectTy::new(fields).with_origins(origins)))
    }

    /// Notes that each field of the current block's object, which were
    /// written where `origins` says, is reached where a rename could not
    /// follow it by each field of the block whose name is computed, which
    /// can be the same name.
    fn note_computed_names(&mut self, origins: &crate::ty::Origins) {
        let scope = self.scopes.scopes.last().expect("a block is being checked");
        let computed: Vec<Span> = scope
            .dynamic
            .iter()
            .filter_map(|item| match item {
                DynamicItem::Entry {
                    key_ty, key_span, ..
                } if key_ty.intersect(&Ty::String) != Ty::Never => Some(*key_span),
                _ => None,
            })
            .collect();
        for span in computed {
            let fields: Vec<crate::facts::SymbolKey> = origins
                .iter()
                .flat_map(|(_, places)| places.iter().cloned())
                .collect();
            self.note_cold_fields(fields, span, crate::facts::Cold::ComputedName);
        }
    }

    /// Where the fields `listed` of the object of the block whose scope is
    /// `scope` were written, if this checker records facts: each where the
    /// block declares it, or where the field of the last spread that gave
    /// it was.
    pub(crate) fn block_origins(
        &self,
        scope: usize,
        listed: &[(Arc<str>, Ty)],
    ) -> Option<crate::ty::Origins> {
        let previous = self
            .recorder
            .as_ref()?
            .last_this
            .as_ref()
            .and_then(|(_, object, _)| object.origins());
        let scope = self.scopes.scopes.get(scope)?;
        let spread_origins =
            |spread: &SpreadEntry, name: &str| spread.origins.as_ref()?.get(name).cloned();
        let mut origins: Vec<(Arc<str>, Arc<[crate::facts::SymbolKey]>)> = listed
            .iter()
            .enumerate()
            .filter_map(|(i, (name, _))| {
                // A receiver normally lists the visible fields in source
                // order. Computed, hidden or invalid fields can shift them.
                let field = scope
                    .fields
                    .get(i)
                    .filter(|f| !f.hidden && f.key.is_none() && f.name == *name)
                    .or_else(|| scope.field(name).map(|at| &scope.fields[at]));
                let places = match field {
                    Some(FieldEntry {
                        spread: Some(spread),
                        ..
                    }) => spread_origins(&scope.spreads[*spread], name)?,
                    Some(FieldEntry {
                        binding: Some(id), ..
                    }) => {
                        let key = self.binding_key(*id);
                        // Adjacent receivers often share thousands of
                        // declarations. The position is only a hint.
                        match previous.and_then(|entries| entries.get(i)) {
                            Some((_, saved)) if matches!(&**saved, [prior] if prior == &key) => {
                                saved.clone()
                            }
                            _ => Arc::from([key]),
                        }
                    }
                    Some(_) => return None,
                    // A field a spread whose fields the checker cannot list
                    // is known to have.
                    None => scope
                        .spreads
                        .iter()
                        .rev()
                        .find_map(|spread| spread_origins(spread, name))?,
                };
                Some((name.clone(), places))
            })
            .collect();
        // Definitions have a separate namespace. Their keys contain `@`,
        // so they can share the origin table without becoming fields.
        origins.extend(scope.definitions.iter().filter_map(|definition| {
            let places = match (definition.binding, definition.spread) {
                (Some(id), _) => Arc::from([self.binding_key(id)]),
                (_, Some(spread)) => spread_origins(&scope.spreads[spread], &definition.key)?,
                _ => return None,
            };
            Some((definition.key.clone(), places))
        }));
        Some(origins.into())
    }

    /// An independent check gives no answer once either flag is set.
    /// The checks that use it will check the code in place or retry it.
    fn abandoned_answer(&self) -> bool {
        self.answering && (self.unanswerable || self.stopped)
    }

    /// Checks a block's statements, or, if `files` is given, a unit's,
    /// each in the file `files` pairs with it. Returns the block's value
    /// or the entry file's, and the guards used to build a unit's object.
    fn block_with(
        &mut self,
        statements: &[Stmt],
        unit: Option<(&[FileId], Option<FileId>)>,
        selection: Selection,
        span: Span,
        control: bool,
    ) -> (Typed, Vec<SlotAt>) {
        let files = unit.map(|(files, _)| files);
        let entry = unit.and_then(|(_, entry)| entry);
        // Names declared before the statements can be used anywhere in
        // the block.
        let statement_before = self.note_statement(None);
        if files.is_none() {
            self.declare_types(statements);
            self.declare_definitions(statements);
            // A file's `impl`s are known before any of its code is
            // checked.
            if self.scopes.scopes.len() - 1 == self.file_scope && !self.traits_ready {
                self.collect_impls(statements);
                self.finish_traits();
            }
        }
        let file_ends = match files {
            Some(files) if !matches!(selection, Selection::Single { .. }) => {
                crate::module::file_ends(files.iter().copied().zip(statements))
            }
            _ => HashMap::new(),
        };
        let file_end = |file, index| match selection {
            Selection::Single { last, .. } => last,
            _ => file_ends
                .get(&file)
                .and_then(|&(at, fields)| (index == at).then_some(fields)),
        };
        let mut dotted_groups = self.dotted_groups(statements, files);
        let diverging_before = self.flow.diverging;
        let mut unreachable_reported = false;
        let mut exprs = Vec::new();
        let mut statement_guards = crate::StatementGuards::default();
        // The guards that run before the block gives its value, unless the
        // control plan runs them.
        let mut guards: Vec<SlotAt> = Vec::new();
        let mut deferred = Vec::new();
        let mut planned_cleanups = 0;
        // Where the narrowings that guards taught were added, and how many:
        // they hold only in this block, which runs its guards.
        let mut taught: Vec<(usize, usize)> = Vec::new();
        // Its ordered code's steps, which join its guards in the order
        // written; for a unit, each file's main line: see `crate::steps`.
        self.begin_steps(control);
        let mut lines: Vec<(FileId, crate::steps::FileLine)> = Vec::new();
        for (index, statement) in statements.iter().enumerate() {
            // Finish unwinding the block's steps and narrowings below,
            // without asking for more answers in the remaining statements.
            // A unit still needs to finish its files in order.
            if files.is_none() && self.abandoned_answer() {
                break;
            }
            if matches!(selection, Selection::At(at) if at != index) {
                continue;
            }
            if let Some(files) = files {
                self.switch_file(files[index]);
            }
            if control
                && index != 0
                && let Some(context) = self.flow.loops.last_mut()
                && context.callable
            {
                use crate::control::PlanItem;
                let plan = context.plan.last_mut().expect("a sequence is open");
                if matches!(
                    plan.last(),
                    Some(PlanItem::EndDefers(_) | PlanItem::Branch(..))
                ) {
                    plan.push(PlanItem::Boundary);
                }
            }
            let gathered = self.steps_gathered();
            let file = files.map(|files| files[index]);
            let at = self.span(statement.syntax());
            if self.recorder.is_some() {
                self.note_statement(Some(statement.syntax().text_range().end()));
            }
            if self.flow.diverging && !diverging_before && !unreachable_reported {
                let end = statements
                    .last()
                    .expect("there is this one")
                    .syntax()
                    .text_range()
                    .end();
                let start = statement.syntax().text_range().start();
                self.report(
                    Diagnostic::warning(
                        "this code never runs",
                        Span::new(self.file, TextRange::new(start, end)),
                    )
                    .with_note("it comes after a `break`, `continue` or `return` that always runs"),
                );
                unreachable_reported = true;
            }
            self.statement_properties(statement);
            // A part of a dotted declaration.
            if !dotted_groups.is_empty()
                && let Some(dotted) = self.dotted_part(statement)
            {
                self.dotted_statement(statement, dotted, index, &mut dotted_groups);
                let taken = self.take_steps(gathered);
                crate::steps::place(&mut guards, &mut lines, file, taken, true, at);
                continue;
            }
            match statement {
                Stmt::Binding(binding) => {
                    let mark = self.steps_mark();
                    let bindings_before = self.scopes.bindings.len();
                    // A binding's value is checked a level deeper.
                    const COST: usize = 4;
                    if self.nest(COST, binding.syntax()) {
                        self.binding(binding);
                        self.depth -= COST;
                    }
                    // An ordered `let` or field is a step, after those in
                    // its value.
                    if self.stepped_since(mark) {
                        let named = binding.name().map(|name| self.span(name.syntax()));
                        let last = self.scopes.bindings.len();
                        let slot = (last > bindings_before)
                            .then(|| &self.scopes.bindings[last - 1])
                            .filter(|info| Some(info.name_span) == named)
                            .and_then(|info| info.current.slot);
                        let taken = self.take_steps(gathered);
                        crate::steps::place(&mut guards, &mut lines, file, taken, true, at);
                        if let Some(slot) = slot
                            && !self.plan_guard(control, slot)
                        {
                            crate::steps::place(
                                &mut guards,
                                &mut lines,
                                file,
                                vec![slot],
                                true,
                                at,
                            );
                        }
                    }
                }
                Stmt::Assignment(assignment) => self.assignment(assignment),
                Stmt::Defer(stmt) => {
                    self.note_defer_evaluation(stmt);
                    let Some(expr) = stmt.expr() else { continue };
                    self.flow.control = false;
                    let branch =
                        self.branch(&[], |this| this.lazily(false, at, |this| this.expr(&expr)));
                    if !branch.ends.is_empty() {
                        self.report(
                            Diagnostic::error(
                                "a deferred expression cannot assign to an outside binding",
                                at,
                            )
                            .with_help("pass the value to a cleanup function instead"),
                        );
                    }
                    self.maybe_ordered();
                    let Some(node) = branch.value.node else {
                        continue;
                    };
                    let slot = self.slot(node);
                    self.builder.set_step(slot.body, slot.slot);
                    if let (true, Some(context)) = (control, self.flow.loops.last_mut()) {
                        let plan = context.plan.last_mut().expect("a sequence is open");
                        plan.push(crate::control::PlanItem::Defer(slot));
                        planned_cleanups += 1;
                    } else if let Some(file) = file {
                        crate::steps::place(
                            &mut guards,
                            &mut lines,
                            Some(file),
                            vec![slot],
                            true,
                            at,
                        );
                        let (_, line) = lines
                            .iter_mut()
                            .find(|(id, _)| *id == file)
                            .expect("just added");
                        line.deferred.push(line.slots.len() - 1);
                    } else {
                        deferred.push(guards.len());
                        guards.push(slot);
                    }
                }
                Stmt::Spread(spread) => self.spread(spread),
                Stmt::FnDef(def) => self.fn_def_statement(def),
                // Declared where its block begins.
                Stmt::TypeDecl(decl) => {
                    self.type_decl_statement(decl);
                    self.trait_statement(decl);
                }
                // Gathered where its file begins.
                Stmt::Impl(decl) => self.impl_statement(decl),
                Stmt::KindDef(def) => self.fn_def_statement(&def.definition()),
                Stmt::KindedDef(def) => self.fn_def_statement(&def.definition()),
                Stmt::Property(decl) => self.fn_def_statement(&decl.definition()),
                // At a unit's top level, bound before the unit is checked.
                Stmt::Import(import) => {
                    self.note_import_mention(import);
                    let bound = match files {
                        Some(_) => self
                            .unit_imports
                            .get(&self.span(import.syntax()))
                            .cloned()
                            .unwrap_or_default(),
                        None => self.bind_import(import),
                    };
                    if import.is_export() {
                        self.export_fields(&bound, files.is_some());
                    }
                }
                Stmt::Expr(stmt) => {
                    let bindings_before = self.scopes.bindings.len();
                    let changes_before = self.flow.changes.len();
                    let exits_before = self.exit_count();
                    self.flow.control = control;
                    self.begin_errors();
                    self.guard_facts = None;
                    self.statement_guards = Default::default();
                    let typed = stmt.expr().map_or(Typed::ERROR, |expr| self.expr(&expr));
                    // Only an `if` or an `assert` that is the statement
                    // itself teaches what holds after it: one inside
                    // another expression may never run.
                    let guard_facts = self.guard_facts.take().filter(|_| {
                        matches!(
                            stmt.expr()
                                .map(|expr| crate::function::unparenthesized(&expr)),
                            Some(Expr::If(_) | Expr::Assert(_))
                        )
                    });
                    let errors = self.end_errors();
                    self.flow.control = false;
                    let throws = errors.can_throw();
                    let ordered = errors.steps > 0;
                    self.merge_errors(errors);
                    // The steps in it run before it.
                    let taken = self.take_steps(gathered);
                    crate::steps::place(&mut guards, &mut lines, file, taken, true, at);
                    // A statement that changes a binding from outside it, or
                    // can leave a loop's iteration, is there for that,
                    // whatever its value.
                    let mut purposeful = self.exit_count() != exits_before
                        || self.flow.changes[changes_before..]
                            .iter()
                            .any(|(id, _)| id.0 < bindings_before);
                    // The last expression can be a result instead of a statement.
                    let scope = self.scopes.current();
                    let exports = !scope.fields.is_empty() || !scope.spreads.is_empty();
                    let is_value = match files {
                        // A file of a unit ends in its value, unless it
                        // declares fields.
                        Some(files) => file_end(files[index], index) == Some(false),
                        None => index + 1 == statements.len() && !exports,
                    };
                    // A loop that collects a list is a value like any
                    // other, and an error if it is not used, even if it can
                    // throw (the language design, section 8): computing the
                    // list computes none of its items.
                    let collecting = matches!(stmt.expr(), Some(Expr::For(_) | Expr::While(_)))
                        && !typed.ty.fits(&Ty::empty_object());
                    // Only an actual guard in a branch makes its selector
                    // required. An assignment can fail and still be lazy.
                    // An ordered statement is a step, which is never "never
                    // used": it ran.
                    let never = !self.flow.diverging
                        && typed.node.is_some()
                        && typed.ty.unfold() == &Ty::Never;
                    let mut inner_guards = self.statement_guards;
                    inner_guards.result |= never;
                    let guard = !is_value && !collecting && inner_guards.any();
                    if is_value {
                        statement_guards.merge(inner_guards);
                    } else if guard {
                        statement_guards.statements = true;
                    }
                    if let Some(node) = typed.node
                        && !is_value
                        && (ordered || guard)
                    {
                        purposeful = true;
                        if guard
                            && !ordered
                            && self.recorder.is_some()
                            && let Some(expr) = stmt.expr()
                        {
                            self.note_guard_evaluation(&expr, never);
                        }
                        // One that is a step already, an ordered call, is
                        // not made one again.
                        if !crate::steps::is_step(self, typed.node) {
                            let slot = self.slot(node);
                            if !self.plan_guard(control, slot) {
                                let slots = vec![slot];
                                crate::steps::place(
                                    &mut guards,
                                    &mut lines,
                                    file,
                                    slots,
                                    ordered,
                                    at,
                                );
                            }
                        }
                        if let Some(facts) = guard_facts {
                            taught.push((self.flow.narrowings.len(), facts.len()));
                            self.assume(&facts);
                        }
                    }
                    if ordered {
                        purposeful = true;
                    }
                    let abort_hint = !is_value
                        && !purposeful
                        && typed.node.is_some()
                        && stmt
                            .expr()
                            .is_some_and(|expr| self.calls_direct_abort(&expr));
                    // "No effect" would be wrong of a loop whose body can
                    // throw: what it collects is what nothing needs.
                    let hint = if collecting && throws {
                        Unused::Collects
                    } else if abort_hint {
                        Unused::Aborts
                    } else {
                        Unused::Plain
                    };
                    exprs.push((index, stmt.clone(), typed, purposeful, hint));
                }
            }
            let taken = self.take_steps(gathered);
            crate::steps::place(&mut guards, &mut lines, file, taken, true, at);
        }
        let unplaced = self.end_steps();
        debug_assert!(unplaced.is_empty(), "a block's steps are placed");
        self.note_statement(statement_before);

        let scope = self.scopes.current();
        let exports = !scope.fields.is_empty() || !scope.spreads.is_empty();
        let value_index = statements
            .len()
            .checked_sub(1)
            .filter(|last| !exports && matches!(statements[*last], Stmt::Expr(_)));

        let mut value = None;
        for (index, stmt, typed, purposeful, hint) in exprs {
            let file = files.map(|files| files[index]);
            if let Some(file) = file {
                self.switch_file(file);
            }
            let is_file_value = file.is_some_and(|file| file_end(file, index) == Some(false));
            if is_file_value {
                if file == entry {
                    value = Some(typed);
                }
            } else if files.is_none() && Some(index) == value_index {
                value = Some(typed);
            } else if typed.node.is_some() && !purposeful && !stmt.has_error() {
                let previous_end = match selection {
                    Selection::Single { previous_end, .. } => previous_end,
                    _ => index
                        .checked_sub(1)
                        .filter(|previous| {
                            files.is_none_or(|files| files[*previous] == files[index])
                        })
                        .map(|previous| statements[previous].syntax().text_range().end()),
                };
                let last = match (files, file) {
                    (Some(_), Some(file)) => file_end(file, index).is_some(),
                    _ => index + 1 == statements.len(),
                };
                self.unused_value(&stmt, &typed.ty, previous_end, last, hint);
            }
        }

        self.statement_guards = statement_guards;
        if files.is_some() {
            // Each file whose top level does something ordered has a main
            // line, which runs before the effects of the files that
            // mention it: see `crate::steps`.
            for (file, line) in lines {
                if line.first.is_some() {
                    self.file_lines.insert(file, line);
                }
            }
            let Some(file) = entry else {
                return (Typed::ERROR, guards);
            };
            // Resolve exports for the whole unit, including siblings.
            if !file_ends.is_empty()
                && let Some(unit) = self.unit_stack.last().copied()
            {
                let exports = self.units[unit.index()].exports.clone();
                self.resolve_exports(&exports);
            }
            let span = Span::new(file, self.root(file).text_range());
            let mut result = value.unwrap_or_else(|| self.file_object(span));
            if file_ends.contains_key(&file) {
                result = self.guarded(result, &guards, span);
            }
            return (result, guards);
        }
        let typed = if self.abandoned_answer() {
            // The fields checked so far do not make a complete object.
            Typed::ERROR
        } else if exports {
            self.object(span)
        } else if let Some(value) = value {
            value
        } else {
            self.object(span)
        };
        // Its guards run before it gives its value.
        if planned_cleanups > 0 {
            // A final throw or abort leaves the block before the normal
            // continuation. It must remain primary if cleanup also fails.
            if !self.flow.diverging
                && typed.ty.unfold() == &Ty::Never
                && let Some(node) = typed.node
            {
                let failure = self.slot(node);
                self.plan_guard(true, failure);
            }
            let context = self.flow.loops.last_mut().expect("a control plan is open");
            context
                .plan
                .last_mut()
                .expect("a sequence is open")
                .push(crate::control::PlanItem::EndDefers(planned_cleanups));
        }
        let mut typed = self.guarded_scope(typed, &guards, &deferred, span);
        // A block that always leaves a loop's iteration gives no value.
        if self.flow.diverging && !diverging_before {
            typed.ty = Ty::Never;
        }
        // What its guards taught holds only in it: code after it may run
        // though it never does.
        for (start, count) in taught.into_iter().rev() {
            if start + count <= self.flow.narrowings.len() {
                self.flow.narrowings.drain(start..start + count);
            }
        }
        (typed, Vec::new())
    }

    /// Wrap only the suffix after each registration. A failure before
    /// registration must not cause a later cleanup to run.
    pub(crate) fn guarded_scope(
        &mut self,
        mut typed: Typed,
        guards: &[SlotAt],
        deferred: &[usize],
        span: Span,
    ) -> Typed {
        let mut end = guards.len();
        for &at in deferred.iter().rev() {
            typed = self.guarded(typed, &guards[at + 1..end], span);
            if let Some(body) = typed.node {
                let cleanup = self.load(guards[at], span);
                typed.node = Some(self.add(NodeKind::Defer { body, cleanup }, span));
            }
            end = at;
        }
        self.guarded(typed, &guards[..end], span)
    }

    /// `typed`, given once each of `guards` has run.
    pub(crate) fn guarded(&mut self, mut typed: Typed, guards: &[SlotAt], span: Span) -> Typed {
        if !guards.is_empty()
            && let Some(node) = typed.node
        {
            let mut nodes: Vec<gcsl2_runtime::ir::NodeId> =
                guards.iter().map(|slot| self.load(*slot, span)).collect();
            nodes.push(node);
            typed.node = Some(self.add(NodeKind::Guarded(nodes), span));
        }
        typed
    }

    /// The type of `field`, a field of the current block, now. A declared
    /// field has its binding's current type, so a `mut` field's type is
    /// its type when its block ends.
    fn field_ty<'a>(&'a self, field: &'a FieldEntry) -> &'a Ty {
        match field.binding {
            Some(id) => &self.scopes.bindings[id.0].current.ty,
            None => &field.ty,
        }
    }

    /// Makes binding `id`, a definition named `name` declared at `span`, a
    /// field of the current block.
    pub(crate) fn add_field(&mut self, name: Arc<str>, id: BindingId, span: Span) {
        let scope = self.scopes.current();
        let entry = FieldEntry {
            name: name.clone(),
            ty: Ty::Error,
            source: Source::Binding(id),
            binding: Some(id),
            declared: Some(span),
            spread: None,
            hidden: false,
            key: None,
        };
        scope.put_field(scope.field(&name), entry);
    }

    /// Makes binding `id`, a definition of a kind other than `fn` whose
    /// kinded key is `key`, declared at `span`, one the current block's
    /// object holds. It replaces one of the same key above it.
    pub(crate) fn add_definition(&mut self, key: Arc<str>, id: BindingId, span: Span) {
        let entry = DefinitionEntry {
            key,
            binding: Some(id),
            spread: None,
            ty: Ty::Error,
            declared: Some(span),
        };
        self.scopes.current().put_definition(entry);
    }

    /// The type of `definition`, as the block's object holds it.
    fn definition_ty(&self, definition: &DefinitionEntry) -> Ty {
        match definition.binding {
            Some(id) => self.scopes.bindings[id.0].current.ty.clone(),
            None => definition.ty.clone(),
        }
    }

    /// The fields of the block whose scope is `scope`, so far: each one's
    /// name, its type widened, and where its value is, as a function in the
    /// block's object reads them. A field whose value is wrong is left out.
    pub(crate) fn this_fields(
        &self,
        scope: usize,
    ) -> impl Iterator<Item = (Arc<str>, Ty, ThisField)> {
        let scope_info = &self.scopes.scopes[scope];
        scope_info
            .fields
            .iter()
            .filter(|field| !field.hidden)
            .filter_map(move |field| {
                let place = match field.source {
                    Source::Binding(id) => {
                        ThisField::Slot(self.scopes.bindings[id.0].current.slot?, id)
                    }
                    Source::Spread { spread, field } => ThisField::Spread {
                        object: scope_info.spreads[spread].slot?,
                        hint: u32::try_from(field).expect("fewer than 2 ** 32 fields"),
                    },
                };
                Some((field.name.clone(), self.field_ty(field).widen(), place))
            })
    }

    /// The fields of the current unit declared by the file run.
    fn file_object(&mut self, span: Span) -> Typed {
        let file = span.file;
        let scope: &mut ScopeData = self.scopes.current();
        let spreads = &scope.spreads;
        let fields = std::mem::take(&mut scope.fields);
        let field_index = std::mem::take(&mut scope.field_index);
        let definitions = std::mem::take(&mut scope.definitions);
        let dynamic = std::mem::take(&mut scope.dynamic);
        let open_vars = std::mem::take(&mut scope.open_vars);
        let open_fields = std::mem::take(&mut scope.open_fields);
        let open_keyed = std::mem::take(&mut scope.open_keyed);
        let open_rests = std::mem::take(&mut scope.open_rests);
        let own = |declared: Option<Span>, spread: Option<usize>| {
            declared
                .or_else(|| spread.map(|at| spreads[at].span))
                .is_some_and(|span| span.file == file)
        };
        scope.fields = fields
            .iter()
            .filter(|item| own(item.declared, item.spread))
            .cloned()
            .collect();
        scope.definitions = definitions
            .iter()
            .filter(|item| own(item.declared, item.spread))
            .cloned()
            .collect();
        let typed = self.object(span);
        let scope = self.scopes.current();
        scope.fields = fields;
        scope.field_index = field_index;
        scope.definitions = definitions;
        scope.dynamic = dynamic;
        scope.open_vars = open_vars;
        scope.open_fields = open_fields;
        scope.open_keyed = open_keyed;
        scope.open_rests = open_rests;
        typed
    }

    /// Remember the mutable fields this method can observe when bound.
    pub(crate) fn require_receiver_field(&mut self, scope: usize, id: BindingId, at: Span) {
        let binding = &self.scopes.bindings[id.0];
        if binding.local || binding.mut_range.is_none() {
            return;
        }
        let block = &self.scopes.scopes[scope];
        if block
            .field(&binding.name)
            .and_then(|i| block.fields[i].binding)
            != Some(id)
        {
            return;
        }
        let expected = binding.current.ty.widen();
        self.scopes.scopes[scope]
            .receiver_fields
            .push(ReceiverField {
                binding: id,
                expected,
                at,
                spread: None,
            });
    }

    fn check_receiver_fields(&mut self) {
        let scope = self.scopes.scopes.last().expect("a block");
        if scope.receiver_fields.is_empty() {
            return;
        }
        let mut reports = Vec::new();
        let mut reported = HashSet::new();
        let first_method = std::cell::OnceCell::new();
        for field in &scope.receiver_fields {
            let binding = &self.scopes.bindings[field.binding.0];
            let value = &binding.current;
            if value.ty.fits(&field.expected) || reported.contains(&field.binding) {
                continue;
            }
            // The last spread or declaration may have replaced all
            // the functions. Only look for one if a field changed type,
            // and only once even for a wide object.
            if let Some(index) = field.spread {
                let first = first_method.get_or_init(|| {
                    scope
                        .fields
                        .iter()
                        .filter_map(|entry| {
                            let spread = entry.spread?;
                            (!entry.hidden && has_function(self.field_ty(entry))).then_some(spread)
                        })
                        .min()
                });
                if first.is_none_or(|first| first > index) {
                    continue;
                }
            }
            reported.insert(field.binding);
            reports.push(
                Diagnostic::error(
                    format!(
                        "{} must still fit `{}` when the object is made, but its final value is {}",
                        quoted(&binding.name),
                        field.expected,
                        value.ty.with_article()
                    ),
                    value.span,
                )
                .with_label(
                    field.at,
                    "a function can read this field from the finished object",
                ),
            );
        }
        for report in reports {
            self.report(report);
        }
    }

    /// The object of the current block's fields, which may have none.
    fn object(&mut self, span: Span) -> Typed {
        self.check_receiver_fields();
        let scope = self.scopes.scopes.last().expect("a block is being checked");
        // The fields known: those of spreads the checker cannot list, then
        // the block's own, which replace them.
        let visible: Vec<(Arc<str>, Ty)> = scope
            .fields
            .iter()
            .filter(|field| !field.hidden && field.key.is_none())
            .map(|field| (field.name.clone(), self.field_ty(field).clone()))
            .collect();
        let own_keyed: Vec<(Ty, Ty)> = scope
            .fields
            .iter()
            .filter(|field| !field.hidden)
            .filter_map(|field| Some((field.key.clone()?, self.field_ty(field).clone())))
            .collect();
        let mut keyed: Vec<(Ty, Ty)> = scope
            .open_keyed
            .iter()
            .filter(|(key, _)| !own_keyed.iter().any(|(own, _)| own == key))
            .cloned()
            .collect();
        keyed.extend(own_keyed);
        let mut rests: Vec<(Ty, Ty)> = scope.open_rests.clone();
        rests.extend(scope.dynamic.iter().filter_map(|item| match item {
            DynamicItem::Entry {
                key_ty,
                value_ty,
                hidden: false,
                ..
            } => Some((key_ty.clone(), value_ty.clone())),
            _ => None,
        }));
        let mut listed: Vec<(Arc<str>, Ty)> = scope
            .open_fields
            .iter()
            .filter(|(name, _)| !visible.iter().any(|(field, _)| field == name))
            .cloned()
            .collect();
        listed.extend(visible);
        let origins = self.block_origins(self.scopes.scopes.len() - 1, &listed);
        if let Some(origins) = &origins {
            self.note_computed_names(origins);
        }
        let scope = self.scopes.scopes.last().expect("a block is being checked");
        // The definitions of other kinds it holds, each where its value is.
        // One whose value is wrong is left out.
        let mut definitions: Vec<(Arc<str>, gcsl2_runtime::ir::DefinitionSource)> = Vec::new();
        let mut definition_tys: Vec<(Arc<str>, Ty)> = Vec::new();
        for definition in &scope.definitions {
            let source = match (definition.binding, definition.spread) {
                (Some(id), _) => self.scopes.bindings[id.0]
                    .current
                    .slot
                    .map(|slot| gcsl2_runtime::ir::DefinitionSource::Slot(self.slot_ref(slot))),
                (None, Some(spread)) => scope.spreads[spread].slot.map(|_| {
                    gcsl2_runtime::ir::DefinitionSource::Spread(
                        u32::try_from(spread).expect("fewer than 2 ** 32 spreads"),
                    )
                }),
                (None, None) => None,
            };
            let ty = self.definition_ty(definition);
            if let Some(source) = source
                && ty != Ty::Error
            {
                definitions.push((definition.key.clone(), source));
                definition_tys.push((definition.key.clone(), ty));
            }
        }
        let ty = ObjectTy::keyed(scope.open_vars.clone(), listed, keyed, rests)
            .with_definitions(definition_tys)
            .with_origins(origins);
        let mut keys: Vec<Option<(SlotAt, Span)>> = Vec::new();
        let mut dynamic: Vec<Option<gcsl2_runtime::ir::Dynamic>> = Vec::new();
        for item in &scope.dynamic {
            dynamic.push(match item {
                DynamicItem::Spread { spread, before } => {
                    Some(gcsl2_runtime::ir::Dynamic::Spread {
                        spread: *spread,
                        before: *before,
                    })
                }
                DynamicItem::Entry {
                    key,
                    value,
                    before,
                    key_span,
                    ..
                } => {
                    let index = u32::try_from(keys.len()).expect("fewer than 2 ** 32 keys");
                    keys.push(key.map(|key| (key, *key_span)));
                    value.map(|value| gcsl2_runtime::ir::Dynamic::Entry {
                        key: index,
                        value: self.slot_ref(value),
                        before: *before,
                    })
                }
            });
        }
        let shape = Arc::new(gcsl2_runtime::Shape::new(
            scope
                .fields
                .iter()
                .map(|field| match &field.key {
                    Some(key) => crate::ty::key_field_name(key),
                    None => crate::ty::field_name(&field.name),
                })
                .collect::<Vec<_>>(),
        ));
        let mut sources = Vec::with_capacity(scope.fields.len());
        for field in &scope.fields {
            sources.push(match field.source {
                Source::Binding(id) => self.scopes.bindings[id.0]
                    .current
                    .slot
                    .map(|slot| FieldSource::Slot(self.slot_ref(slot))),
                Source::Spread { spread, field } => {
                    scope.spreads[spread].slot.map(|_| FieldSource::Spread {
                        spread: u32::try_from(spread).expect("fewer than 2 ** 32 spreads"),
                        field: u32::try_from(field).expect("fewer than 2 ** 32 fields"),
                    })
                }
            });
        }
        let spread_slots: Option<Vec<SlotAt>> =
            scope.spreads.iter().map(|spread| spread.slot).collect();
        let ty = if scope.broken {
            Ty::Error
        } else {
            Ty::Object(Arc::new(ty))
        };
        let (Some(fields), Some(spread_slots), Some(keys), Some(dynamic)) = (
            sources.into_iter().collect::<Option<Vec<_>>>(),
            spread_slots,
            keys.into_iter().collect::<Option<Vec<_>>>(),
            dynamic.into_iter().collect::<Option<Vec<_>>>(),
        ) else {
            return Typed { node: None, ty };
        };
        let spreads = spread_slots
            .into_iter()
            .map(|slot| self.load(slot, span))
            .collect();
        let keys = keys
            .into_iter()
            .map(|(slot, key_span)| {
                let key = self.load(slot, key_span);
                self.key_by(key, key_span)
            })
            .collect();
        let node = self.add(
            NodeKind::Object(ObjectNode {
                keys,
                dynamic,
                shape,
                spreads,
                fields,
                definitions: (!definitions.is_empty()).then(|| Box::new(definitions)),
            }),
            span,
        );
        Typed::new(node, ty)
    }

    /// Reports an expression statement, of type `ty`, whose value nothing
    /// uses.
    fn unused_value(
        &mut self,
        stmt: &ExprStmt,
        ty: &Ty,
        previous_end: Option<gcsl2_diagnostics::TextSize>,
        last: bool,
        hint: Unused,
    ) {
        let span = self.span(stmt.syntax());
        let mut diagnostic = match hint {
            // Its body may throw, so "no effect" would be wrong: it is
            // what it collects that nothing needs.
            Unused::Collects => {
                let item = ty.as_list().unwrap_or(Ty::Any);
                Diagnostic::error("this loop collects a list that is never used", span)
                    .with_note(format!(
                        "its body gives {}, so the loop makes a list of them, `{ty}`, and \
                         nothing needs the list's items, so its body never runs",
                        item.with_article()
                    ))
                    .with_help(
                        "to run the body for what it does, make it give `{}`: end it with a \
                         statement, such as an `assert` about its value, or use the list",
                    )
            }
            Unused::Aborts => Diagnostic::error("this value is never used", span)
                .with_note("it has no effect, so it would never be computed")
                .with_note("to run this for its abort, declare it to return `Never`"),
            Unused::Plain => Diagnostic::error("this value is never used", span)
                .with_note("it has no effect, so it would never be computed"),
        };
        if last {
            diagnostic = diagnostic.with_note(
                "a block that has fields gives an object of them, not its last expression",
            );
        }
        // A line starting with `-` meant to continue the line before.
        if let (Some(Expr::Prefix(prefix)), Some(end)) = (stmt.expr(), previous_end)
            && let Some((PrefixOp::Neg, minus)) = prefix.op()
            && let Some(operand) = prefix.operand()
            && let Some(first) = first_token(operand.syntax())
        {
            let between = self.text(TextRange::new(end, minus.text_range().start()));
            if between.contains('\n') || between.contains('\r') {
                // Move only the operator. A comment or a line break
                // between it and its operand must survive the edit.
                let after = self.text(TextRange::new(
                    minus.text_range().end(),
                    first.text_range().start(),
                ));
                let after = after.trim_start_matches([' ', '\t']);
                let replacement = format!(" -{between}{after}{}", first.text());
                diagnostic = diagnostic.with_edits(
                    "to subtract, end the line before with `-`",
                    vec![Edit::new(
                        Span::new(self.file, TextRange::new(end, first.text_range().end())),
                        replacement,
                    )],
                    Applicability::Possible,
                );
            }
        }
        self.report(diagnostic);
    }

    /// Whether an unused call names a definition whose body visibly
    /// ends in an abort without a return. Used only for the diagnostic.
    fn calls_direct_abort(&self, expr: &Expr) -> bool {
        use crate::function::unparenthesized;
        let Expr::Call(call) = unparenthesized(expr) else {
            return false;
        };
        let Some(Expr::Name(name)) = call.callee().as_ref().map(unparenthesized) else {
            return false;
        };
        let Some(def) = name
            .text()
            .and_then(|text| self.scopes.lookup(&text))
            .and_then(|(binding, _)| self.scopes.bindings[binding.0].def)
        else {
            return false;
        };
        let Some(body) = self.def_syntax(def).body() else {
            return false;
        };
        let Some(Stmt::Expr(last)) = body.statements().last() else {
            return false;
        };
        matches!(
            last.expr().as_ref().map(unparenthesized),
            Some(Expr::Abort(_))
        ) && !GreenRef::of(body.syntax())
            .descendants()
            .any(|node| node.kind() == SyntaxKind::ReturnExpr)
    }

    /// Ends the current block's scope, reporting bindings declared in it
    /// that are never used or never changed.
    pub(crate) fn pop_scope(&mut self) {
        let scope = self.scopes.scopes.pop().expect("a block is being checked");
        for &id in &scope.declared {
            let binding = &self.scopes.bindings[id.0];
            let name = &binding.name;
            // Only walk back to the enclosing block for a potential warning.
            let valid = || !self.near_syntax_error(binding.name_span);
            if binding.local && !binding.read {
                // A binding whose value is wrong has been reported already.
                if name.starts_with('_') || binding.current.slot.is_none() || !valid() {
                    continue;
                }
                let mut warning = Diagnostic::warning(
                    format!("{} is never used", quoted(name)),
                    binding.name_span,
                )
                .with_note("so it is never computed");
                // In `let { x } = item`, changing the name to `_x`
                // would ask the object for a different field.
                if self
                    .name_owner(binding.name_span)
                    .is_none_or(|owner| owner.kind() != SyntaxKind::ObjectPattern)
                {
                    warning = warning.with_possible_suggestion(
                        "if that is deliberate, start the name with `_`",
                        binding.name_span,
                        name::display(&format!("_{name}")),
                    );
                }
                self.report(warning);
            } else if let Some(mut_range) = binding.mut_range
                && !binding.assigned
                && valid()
            {
                // In the file of its name, which is not the current one for
                // a unit's top level.
                let mut_span = Span::new(binding.name_span.file, mut_range);
                self.report(
                    Diagnostic::warning(
                        format!("{} never changes", quoted(name)),
                        binding.name_span,
                    )
                    .with_label(mut_span, "it is declared `mut`")
                    .with_suggestion("remove `mut`", mut_span, ""),
                );
            } else if binding.local && binding.assigned && !binding.current.read && valid() {
                self.report(
                    Diagnostic::warning(
                        format!("this value of {} is never used", quoted(name)),
                        binding.current.span,
                    )
                    .with_note("so it is never computed"),
                );
            }
        }
    }

    /// Whether the block around the name declared at `span` has a syntax
    /// error in it. The parser may then have lost code that uses or changes
    /// the binding, so it is not reported as unused or unchanged.
    fn near_syntax_error(&self, span: Span) -> bool {
        let Some(errors) = self.syntax_errors.get(&span.file) else {
            return false;
        };
        let Some(source) = self.try_root(span.file) else {
            return false;
        };
        let block = source
            .covering_element(span.range)
            .ancestors()
            .find(|node| matches!(node.kind(), SyntaxKind::BlockExpr | SyntaxKind::Root));
        let range = block.map_or_else(|| source.text_range(), |block| block.text_range());
        // The errors are in order of where they start: look only at those
        // that start in the block.
        let first = errors.partition_point(|error| error.start() < range.start());
        errors[first..]
            .iter()
            .take_while(|error| error.start() <= range.end())
            .any(|error| range.contains_range(*error))
    }

    /// `x = 1`, `let x = 1`, and their `mut` forms.
    fn binding(&mut self, binding: &Binding) {
        if binding.key().is_some() || binding.computed().is_some() {
            const COST: usize = 8;
            if self.nest(COST, binding.syntax()) {
                self.keyed_entry(binding);
                self.depth -= COST;
            }
            return;
        }
        if let Some(pattern) = binding.pattern() {
            self.destructure(binding, &pattern);
            return;
        }
        // The value first, so that a name in it refers to an earlier
        // binding: `let x = x + 1` uses the `x` from before.
        let declaring = binding.name().and_then(|name| name.text()).map(Arc::from);
        let outer = std::mem::replace(&mut self.declaring, declaring);
        // A field whose value is a function of the block named alone, as
        // `g = boots` beside `fn boots`, is one of the block's functions,
        // which a spread of its object copies to read the copy's fields.
        let outer_bindable = self.bindable_ok;
        if binding.let_token().is_none()
            && let Some(Expr::Name(name)) = binding
                .value()
                .map(|value| crate::function::unparenthesized(&value))
        {
            let scope = self.scopes.scopes.len() - 1;
            self.bindable_ok = Some((name.syntax().text_range(), Some(scope)));
        }
        let (value, annotation) = self.annotated_value(binding);
        self.bindable_ok = outer_bindable;
        self.declaring = outer;
        let (Some(name_node), Some(value_expr)) = (binding.name(), binding.value()) else {
            return;
        };
        let Some(name) = name_node.text() else {
            return;
        };
        let name: Arc<str> = name.into();
        let name_span = self.span(name_node.syntax());
        let value_span = self.span(value_expr.syntax());
        let local = binding.let_token().is_some();

        // The type it must have: as written, or as a spread gave the field
        // it replaces.
        let replaced = if local {
            None
        } else {
            self.scopes.current().field(&name)
        };
        if let Some(index) = replaced
            && let Some(first) = self.scopes.current().fields[index].declared
        {
            let diagnostic = self.declared_twice("the field", &name, name_span, first);
            self.report(diagnostic);
            return;
        }
        // A replacement must fit the field's type, widened: `mode =
        // "release"` can replace `mode = "debug"`.
        let spread_ty = replaced
            .map(|index| {
                let field = &self.scopes.scopes.last().expect("a block").fields[index];
                self.field_ty(field).widen()
            })
            .or_else(|| {
                // A field of a type parameter's value, whose bound says
                // what it is.
                let scope = self.scopes.scopes.last().expect("a block");
                if local || scope.open_vars.is_empty() {
                    return None;
                }
                ObjectTy::spreading(scope.open_vars.clone(), scope.open_fields.clone())
                    .lookup(&name)
                    .map(|ty| ty.widen())
            });

        let mut typed = value;
        if let Some((Some(expected), ty_span)) = &annotation {
            self.note_expected(&value_expr, expected);
            match self.convert(typed.clone(), expected, value_span) {
                Some(converted) => {
                    typed = Typed {
                        ty: expected.clone(),
                        ..converted
                    }
                }
                None => {
                    let written = self.written_type(expected, *ty_span);
                    let mut diagnostic = Diagnostic::error(
                        format!(
                            "{} is declared as `{written}`, but its value is {}",
                            quoted(&name),
                            typed.ty.with_article()
                        ),
                        value_span,
                    )
                    .with_label(*ty_span, format!("declared as `{written}` here"));
                    if let Some(note) = crate::ty::callable_note(&typed.ty, expected) {
                        diagnostic = diagnostic.with_note(note);
                    }
                    self.report(diagnostic);
                    typed = Typed {
                        node: None,
                        ty: expected.clone(),
                    };
                }
            }
        } else if let Some((None, _)) = annotation {
            typed.node = None;
        }
        if let Some(expected) = &spread_ty {
            match self.replacement_value(&typed, expected, value_span, annotation.is_some()) {
                Some(converted) => typed = converted,
                None => {
                    let spread = replaced
                        .and_then(|index| self.scopes.current().fields[index].spread)
                        .map(|spread| self.scopes.current().spreads[spread].span);
                    let mut diagnostic = Diagnostic::error(
                        format!(
                            "{} replaces a field that is {}, but its value is {}",
                            quoted(&name),
                            expected.with_article(),
                            typed.ty.with_article()
                        ),
                        value_span,
                    )
                    .with_note(
                        "a field can only be replaced by a value of its type, so that code using it stays correct",
                    );
                    if let Some(spread) = spread {
                        diagnostic =
                            diagnostic.with_label(spread, "the field comes from this spread");
                    }
                    self.report(diagnostic);
                    typed = Typed {
                        node: None,
                        ty: expected.clone(),
                    };
                }
            }
        }

        let mut_range = binding
            .mut_token()
            .map(|token| with_following_space(&token));
        // An inferred type keeps its literal types: `{ kind = "git" }` has
        // the type `{ kind: "git" }`. A written type pins the binding.
        let written = match &annotation {
            Some((Some(expected), ty_span)) => Some((expected.clone(), *ty_span)),
            _ => None,
        };
        let ty = written
            .as_ref()
            .map_or_else(|| typed.ty.clone(), |(written, _)| written.clone());
        let id = BindingId(self.scopes.bindings.len());
        let slot = typed.node.map(|node| self.slot(node));
        let current = self.version(slot, ty.clone(), value_span);
        // A binding a definition read too early has been reported already.
        let read = self.excused.contains(&name_span);
        // Its value, if it is a constant that a property's argument can
        // name: one declared `mut` is not, nor one whose value is wrong.
        let constant = match typed.node {
            Some(node) if mut_range.is_none() && self.may_name_constant() => {
                self.binding_constant(&value_expr, node, &ty, written.is_some())
            }
            _ => None,
        };
        self.scopes.bindings.push(BindingInfo {
            name: name.clone(),
            name_span,
            local,
            mut_range,
            written,
            declared: ty.clone(),
            current,
            read,
            assigned: false,
            def: None,
            call_only: None,
            ty_binding: None,
            attached: None,
        });
        if let Some(constant) = constant {
            self.constants.insert(id, constant);
        }
        self.note_binding(id, true);
        self.declare_name(name.clone(), id, local);
        let scope = self.scopes.current();
        scope.declared.push(id);
        if local {
            return;
        }
        // A spread can bring in a method that reads this field through
        // the copy. After a local reassignment the method will still
        // expect the type that the spread promised.
        if mut_range.is_some()
            && let Some(expected) = spread_ty
            && let Some(index) = replaced.and_then(|i| scope.fields[i].spread)
        {
            let at = scope.spreads[index].span;
            scope.receiver_fields.push(ReceiverField {
                binding: id,
                expected,
                at,
                spread: Some(index),
            });
        }
        let entry = FieldEntry {
            name,
            ty,
            source: Source::Binding(id),
            binding: Some(id),
            declared: Some(name_span),
            spread: None,
            hidden: false,
            key: None,
        };
        scope.put_field(replaced, entry);
    }

    /// Declares the names in `pattern`, whose value is held in `slot` and
    /// has type `ty`, as locals of the current scope. Each name gets a slot
    /// of its own, so a pattern stays as lazy as the value it takes apart:
    /// a list pattern checks the list's length only when one of its names
    /// is first needed.
    pub(crate) fn declare_pattern(&mut self, pattern: &Pattern, slot: Option<SlotAt>, ty: Ty) {
        let span = self.span(pattern.syntax());
        match pattern {
            Pattern::Name(name) => {
                let Some(text) = name.text() else {
                    return;
                };
                self.declare_local(text.into(), span, slot, ty);
            }
            Pattern::Object(object) => {
                let is_object = match ty.widen() {
                    Ty::Error => false,
                    _ if ty.is_object() => true,
                    other => {
                        self.report(
                            Diagnostic::error(
                                format!(
                                    "`{{ … }}` takes fields from an object, not from {}",
                                    other.with_article()
                                ),
                                span,
                            )
                            .with_primary_label(format!("this takes {}", other.with_article())),
                        );
                        false
                    }
                };
                for name in object.names() {
                    let Some(text) = name.text() else {
                        continue;
                    };
                    let name_span = self.span(name.syntax());
                    let (field_slot, field_ty) = if !is_object {
                        (None, Ty::Error)
                    } else if let Some(field_ty) = ty.field(&text) {
                        // The name reads the field, as well as declaring a
                        // local.
                        if self.recorder.is_some() {
                            let origins = ty.field_origins(&text);
                            self.note_field_origins(name_span, origins, crate::facts::Access::Read);
                        }
                        let field_slot = slot.map(|slot| {
                            let object = self.load(slot, name_span);
                            let node = self.add(
                                NodeKind::FieldNamed {
                                    object,
                                    name: text.as_str().into(),
                                    hint: field_hint(&ty, &text),
                                    bind: has_function(&field_ty),
                                },
                                name_span,
                            );
                            self.slot(node)
                        });
                        (field_slot, field_ty)
                    } else {
                        self.missing_field_in_pattern(&ty, &text, name_span);
                        (None, Ty::Error)
                    };
                    self.declare_local(text.into(), name_span, field_slot, field_ty);
                }
            }
            Pattern::List(list) => {
                let element = match ty.as_list() {
                    Some(element) => Some(element),
                    None if ty.widen() == Ty::Error => None,
                    None => {
                        let other = ty.widen();
                        self.report(
                            Diagnostic::error(
                                format!(
                                    "`[…]` takes items from a list, not from {}",
                                    other.with_article()
                                ),
                                span,
                            )
                            .with_primary_label(format!("this takes {}", other.with_article())),
                        );
                        None
                    }
                };
                let items: Vec<ListPatternItem> = list.items().collect();
                let count = items
                    .iter()
                    .filter(|item| matches!(item, ListPatternItem::Pattern(_)))
                    .count();
                let rest = items.len() > count;
                // A rest anywhere but last, or more than one, has been
                // reported by the parser.
                let well_formed = items.len() <= count + 1
                    && items[..count]
                        .iter()
                        .all(|item| matches!(item, ListPatternItem::Pattern(_)));
                // A tuple's length is known: a pattern of the wrong length is
                // reported now, and needs no check when the program runs.
                let tuple = match &ty {
                    Ty::Tuple(tuple_items) => Some(tuple_items.clone()),
                    _ => None,
                };
                let mut fits = true;
                if let Some(tuple_items) = &tuple
                    && well_formed
                {
                    let len = tuple_items.len();
                    if len < count || (len > count && !rest) {
                        let wanted = if rest {
                            format!("at least {count}")
                        } else {
                            count.to_string()
                        };
                        let had = match len {
                            1 => "1 item".to_owned(),
                            len => format!("{len} items"),
                        };
                        let mut diagnostic =
                            Diagnostic::error("this pattern does not fit the list", span)
                                .with_primary_label(format!(
                                    "this takes {wanted} items, but the list has {had}"
                                ))
                                .with_note(format!("the list is `{ty}`"));
                        if len > count && !rest {
                            diagnostic = diagnostic.with_help(
                                "to take the items left as a list, end the pattern with `...rest`",
                            );
                        }
                        self.report(diagnostic);
                        fits = false;
                    }
                }
                let checked = match (&element, slot) {
                    (Some(_), Some(slot)) if well_formed && fits && tuple.is_some() => Some(slot),
                    (Some(_), Some(slot)) if well_formed && fits => {
                        let list = self.load(slot, span);
                        let node = self.add(NodeKind::CheckLength { list, count, rest }, span);
                        Some(self.slot(node))
                    }
                    _ => None,
                };
                let element = if fits {
                    element.unwrap_or(Ty::Error)
                } else {
                    Ty::Error
                };
                let mut position: usize = 0;
                for item in items {
                    match item {
                        ListPatternItem::Pattern(pattern) => {
                            let item_span = self.span(pattern.syntax());
                            let index = i64::try_from(position).expect("fewer than 2 ** 63 items");
                            let item_slot = checked.map(|checked| {
                                let list = self.load(checked, item_span);
                                let index = self
                                    .add(NodeKind::Const(Value::Int(Int::from(index))), item_span);
                                // The list's length is known, or checked
                                // above, so the item is there.
                                let node = self.add_known_index(
                                    NodeKind::Index(Sequence::List, list, index),
                                    item_span,
                                );
                                self.slot(node)
                            });
                            let item_ty = match &tuple {
                                Some(tuple_items) if fits => tuple_items[position].clone(),
                                _ => element.clone(),
                            };
                            self.declare_pattern(&pattern, item_slot, item_ty);
                            position += 1;
                        }
                        ListPatternItem::Rest(rest) => {
                            let Some(name) = rest.name() else {
                                continue;
                            };
                            let Some(text) = name.text() else {
                                continue;
                            };
                            let rest_span = self.span(rest.syntax());
                            let start = i64::try_from(position).expect("fewer than 2 ** 63 items");
                            let rest_slot = checked.map(|checked| {
                                let list = self.load(checked, rest_span);
                                let start = self
                                    .add(NodeKind::Const(Value::Int(Int::from(start))), rest_span);
                                let range = self.add(
                                    NodeKind::Range {
                                        start: Some(start),
                                        end: None,
                                        inclusive: false,
                                    },
                                    rest_span,
                                );
                                let node = self
                                    .add(NodeKind::Slice(Sequence::List, list, range), rest_span);
                                self.slot(node)
                            });
                            let name_span = self.span(name.syntax());
                            let rest_ty = match &tuple {
                                Some(tuple_items) if fits => {
                                    Ty::Tuple(tuple_items[position..].iter().cloned().collect())
                                }
                                _ => Ty::List(Arc::new(element.clone())),
                            };
                            self.declare_local(text.into(), name_span, rest_slot, rest_ty);
                        }
                    }
                }
            }
        }
    }

    /// Reports a field an object pattern names that the object, of type
    /// `ty`, lacks.
    fn missing_field_in_pattern(&mut self, ty: &Ty, name: &str, span: Span) {
        let mut diagnostic =
            Diagnostic::error(format!("this object has no field {}", quoted(name)), span)
                .with_note(format!("the object is `{ty}`"));
        let mut names: Vec<&str> = Vec::new();
        let members = ty.test_members();
        for member in members.iter() {
            if let Ty::Object(object) = member {
                names.extend(object.fields().iter().map(|(name, _)| &**name));
            }
        }
        if let Some(similar) = similar(name, names) {
            diagnostic = diagnostic.with_possible_suggestion(
                format!("a field with a similar name exists: {}", quoted(similar)),
                span,
                name::display(similar),
            );
        }
        self.report(diagnostic);
    }

    /// `let pattern = value`, which takes the value apart.
    fn destructure(&mut self, binding: &Binding, pattern: &Pattern) {
        let value = binding
            .value()
            .map_or(Typed::ERROR, |value| self.expr(&value));
        let pattern_span = self.span(pattern.syntax());
        let mut ok = true;
        if binding.let_token().is_none() {
            // `mut [a] = …` meant locals too: `let` replaces the `mut`.
            let (at, replacement) = match binding.mut_token() {
                Some(token) => (token.text_range(), "let"),
                None => (
                    TextRange::empty(binding.syntax().text_range().start()),
                    "let ",
                ),
            };
            self.report(
                Diagnostic::error("only `let` can take a value apart", pattern_span)
                    .with_note("a field needs a name of its own")
                    .with_suggestion(
                        "to declare locals, start with `let`",
                        Span::new(self.file, at),
                        replacement,
                    ),
            );
            ok = false;
        } else if let Some(token) = binding.mut_token() {
            let mut_span = Span::new(self.file, with_following_space(&token));
            self.report(
                Diagnostic::error("a pattern cannot be `mut`", mut_span)
                    .with_note(
                        "to change a name it gives, declare a `let mut` binding with its value",
                    )
                    .with_suggestion("remove `mut`", mut_span, ""),
            );
            ok = false;
        }
        if let Some(ty) = binding.ty() {
            let ty_span = self.span(ty.syntax());
            self.report(
                Diagnostic::error("a pattern cannot have a type", ty_span).with_suggestion(
                    "remove the type",
                    ty_span,
                    "",
                ),
            );
            ok = false;
        }
        let slot = value.node.filter(|_| ok).map(|node| self.slot(node));
        self.declare_pattern(pattern, slot, value.ty);
    }

    /// Declares the local `name`, declared at `name_span`, whose value is
    /// held in `slot` and has type `ty`.
    pub(crate) fn declare_local(
        &mut self,
        name: Arc<str>,
        name_span: Span,
        slot: Option<SlotAt>,
        ty: Ty,
    ) {
        let id = BindingId(self.scopes.bindings.len());
        let current = self.version(slot, ty.clone(), name_span);
        self.scopes.bindings.push(BindingInfo {
            name: name.clone(),
            name_span,
            local: true,
            mut_range: None,
            written: None,
            declared: ty,
            current,
            read: false,
            assigned: false,
            def: None,
            call_only: None,
            ty_binding: None,
            attached: None,
        });
        self.note_binding(id, true);
        self.declare_name(name, id, true);
        self.scopes.current().declared.push(id);
    }

    /// A written field type pins the value even when a spread has
    /// already supplied the field. Converting a second time would put
    /// a float in a binding that promises its readers an integer.
    fn replacement_value(
        &mut self,
        value: &Typed,
        expected: &Ty,
        span: Span,
        written: bool,
    ) -> Option<Typed> {
        if written {
            value.ty.fits(expected).then(|| value.clone())
        } else {
            self.promote(value.clone(), expected, span)
        }
    }

    /// A lambda needs the written type while its body is checked, as
    /// when given directly to a call. Otherwise check the initializer
    /// before the annotation, in the usual diagnostic order.
    fn annotated_value(&mut self, binding: &Binding) -> (Typed, Option<(Option<Ty>, Span)>) {
        let Some(value) = binding.value() else {
            return (Typed::ERROR, None);
        };
        let Some(annotation) = binding.ty() else {
            return (self.expr(&value), None);
        };
        let span = annotation.ty().map_or_else(
            || self.span(annotation.syntax()),
            |ty| self.span(ty.syntax()),
        );
        let (typed, ty) = if matches!(crate::function::unparenthesized(&value), Expr::Lambda(_)) {
            let ty = self.annotation(&annotation);
            let typed = match &ty {
                Some(ty) => self.expr_expecting(&value, ty),
                None => self.expr(&value),
            };
            (typed, ty)
        } else {
            (self.expr(&value), self.annotation(&annotation))
        };
        // A value reported for a misspelt field is wrong, and says no more.
        if let Some(ty) = &ty
            && self.report_misspelt_field(&value, &typed.ty, ty, Some(span))
        {
            return (Typed::ERROR, Some((Some(ty.clone()), span)));
        }
        (typed, Some((ty, span)))
    }

    /// The type an annotation names; `None`, having reported it, if it
    /// names none.
    pub(crate) fn annotation(&mut self, annotation: &TypeAnnotation) -> Option<Ty> {
        let ty = annotation.ty()?;
        self.type_expr(&ty, true)
    }

    /// The syntax declaring this name, for fixes that depend on how it
    /// was bound. Look it up only when proposing an edit.
    fn name_owner(&self, declared: Span) -> Option<gcsl2_syntax::SyntaxNode> {
        let root = self.try_root(declared.file)?;
        if declared.range.is_empty() || !root.text_range().contains_range(declared.range) {
            return None;
        }
        let name = root.covering_element(declared.range).parent()?;
        if name.kind() != SyntaxKind::Name || name.text_range() != declared.range {
            return None;
        }
        name.parent()
    }

    /// `x := 1` and compound assignments such as `x += 1`.
    pub(crate) fn assignment(&mut self, assignment: &Assignment) {
        let value = assignment
            .value()
            .map_or(Typed::ERROR, |value| self.expr(&value));
        let (Some(target), Some((op, op_token)), Some(value_expr)) =
            (assignment.target(), assignment.op(), assignment.value())
        else {
            return;
        };
        let Some(name) = target.text() else {
            return;
        };
        let target_span = self.span(target.syntax());
        let Some((id, found)) = self.lookup(&name) else {
            self.unknown_name(&target, &name);
            return;
        };
        self.note_occurrence(target_span, id, crate::facts::Access::Write);
        // A built-in type is the language's, declared nowhere that could
        // say `mut`, wherever it is changed from.
        let built_in = self.place_of(id).is_none();
        if !self.may_change(id, found) {
            let shown = quoted(&name);
            let declared = |diagnostic: Diagnostic| match self.place_of(id) {
                Some(place) => diagnostic.with_label(place, "declared here"),
                None => diagnostic,
            };
            let diagnostic = if built_in {
                built_in_changed(&shown, target_span)
            } else if self.changed_across_parallel(found) {
                declared(Diagnostic::error(
                    format!(
                        "a `parallel` branch cannot change {shown}, which is declared outside it"
                    ),
                    target_span,
                ))
                .with_help("return the new value as a named result and assign it after the block")
            } else if self.changed_across_try(found) {
                declared(Diagnostic::error(
                    format!("a `try` cannot change {shown}, which is declared outside it"),
                    target_span,
                ))
                .with_note(
                    "if the `try` failed part of the way through, the change would be half made",
                )
                .with_help(
                    "give the `try`'s value to the binding instead, as in `x := try … catch …`",
                )
            } else {
                declared(Diagnostic::error(
                    format!("a function cannot change {shown}, which is declared outside it"),
                    target_span,
                ))
                .with_note(
                    "a function's body runs when it is called, not where it is written, so it cannot change the bindings around it",
                )
                .with_note(
                    "only a lambda given to a call-only parameter runs in place, and can change them",
                )
            };
            self.report(diagnostic);
            let binding = &mut self.scopes.bindings[id.0];
            binding.assigned = true;
            binding.read = true;
            binding.current.read = true;
            return;
        }

        // A top-level binding of a unit changes only in its own file: the
        // files and directories that read it are checked in any order.
        let binding = &self.scopes.bindings[id.0];
        if self.unit_at(found).is_some() && binding.name_span.file != self.file {
            let shown = quoted(&name);
            self.report(
                Diagnostic::error(
                    format!("{shown} can only be changed in the file that declares it"),
                    target_span,
                )
                .with_label(binding.name_span, "declared here")
                .with_note("the files of a module read each other's values, in any order, so a value declared in one file never changes in another"),
            );
            // Its author meant it to change, so it is not reported as never
            // changing.
            self.scopes.bindings[id.0].assigned = true;
            let value_span = self.span(value_expr.syntax());
            self.failed_assignment(id, value_span);
            return;
        }
        let binding = &self.scopes.bindings[id.0];
        if binding.mut_range.is_none() {
            let shown = quoted(&name);
            let diagnostic = match self.place_of(id) {
                Some(declared) => {
                    let mut diagnostic = Diagnostic::error(
                        format!("{shown} cannot be changed"),
                        Span::new(self.file, op_token.text_range()),
                    )
                    .with_label(target_span, format!("{shown} is not declared `mut`"))
                    .with_label(declared, "declared here");
                    // Only ordinary bindings accept `mut`. Parameters,
                    // patterns and definitions also have binding IDs.
                    if let Some(Stmt::Binding(binding)) =
                        self.name_owner(declared).and_then(Stmt::cast)
                        && binding.prefix().is_none()
                    {
                        diagnostic = diagnostic.with_suggestion(
                            format!("to let {shown} change, declare it `mut`"),
                            Span::new(declared.file, TextRange::empty(declared.range.start())),
                            "mut ",
                        );
                    }
                    diagnostic
                }
                None => built_in_changed(&shown, target_span),
            };
            self.report(diagnostic);
            let value_span = self.span(value_expr.syntax());
            self.failed_assignment(id, value_span);
            return;
        }
        let (written, slot) = (binding.written.clone(), binding.current.slot);
        let span = self.span(assignment.syntax());
        let value_span = self.span(value_expr.syntax());
        // Even if the assignment is wrong, its author meant `x` to change.
        self.scopes.bindings[id.0].assigned = true;

        let typed = match op {
            AssignOp::Replace => value,
            AssignOp::Compound(op) => {
                // What is known about the value here counts: in `if x is
                // Int { x += 1 }`, `x` is an `Int`.
                let ty = self.narrowed(id);
                self.reads.insert(
                    self.span(target.syntax()),
                    Read::of(&self.scopes.bindings[id.0].current, id, ty.clone()),
                );
                let binding = &mut self.scopes.bindings[id.0];
                binding.read = true;
                binding.current.read = true;
                let (Some(slot), Some(right)) = (slot, value.node) else {
                    self.failed_assignment(id, value_span);
                    return;
                };
                let left = Operand {
                    node: self.load(slot, target_span),
                    ty,
                    span: target_span,
                };
                let right = Operand {
                    node: right,
                    ty: value.ty,
                    span: value_span,
                };
                self.binary_op(op, &Operands { left, right }, span)
            }
        };
        // A written type pins the binding. One that is inferred takes the
        // type of whatever is assigned to it.
        let typed = match &written {
            None => typed,
            Some((expected, ty_span)) => match self.convert(typed.clone(), expected, value_span) {
                Some(converted) => converted,
                None => {
                    let written_text = self.written_type(expected, *ty_span);
                    self.report(
                        Diagnostic::error(
                            format!(
                                "{} is declared as `{written_text}`, so it cannot become {}",
                                quoted(&name),
                                typed.ty.with_article()
                            ),
                            if matches!(op, AssignOp::Replace) {
                                value_span
                            } else {
                                span
                            },
                        )
                        .with_label(*ty_span, format!("declared as `{written_text}` here"))
                        .with_note(
                            "a binding with a written type keeps it, so that code using it stays correct",
                        ),
                    );
                    self.failed_assignment(id, value_span);
                    return;
                }
            },
        };

        let binding = &self.scopes.bindings[id.0];
        // A value given before the branch or loop this assignment is in may
        // be used on another path through it.
        if binding.local
            && !binding.current.read
            && slot.is_some()
            && binding.current.seq >= self.flow.branch_start
            && !self.near_syntax_error(binding.name_span)
        {
            let shown = quoted(&name);
            let span = binding.current.span;
            self.report(
                Diagnostic::warning(format!("this value of {shown} is never used"), span)
                    .with_note(format!("{shown} is changed before it is used")),
            );
        }
        // The name assigned has the type the binding has after it.
        if self.recorder.is_some() {
            self.note_type(target_span, &typed.ty);
        }
        let slot = typed.node.map(|node| self.slot(node));
        let mut version = self.version(slot, typed.ty.clone(), value_span);
        version.assigned = Arc::new([Assigned { span, ty: typed.ty }]);
        self.set_version(id, version);
    }

    /// Gives binding `id` a wrong value, given at `span`, after an
    /// assignment to it that is wrong: its author meant it to change, and
    /// what uses it after should not be reported again.
    fn failed_assignment(&mut self, id: BindingId, span: Span) {
        let ty = self.scopes.bindings[id.0]
            .written
            .as_ref()
            .map_or(Ty::Error, |(written, _)| written.clone());
        let mut version = self.version(None, ty, span);
        version.read = true;
        self.set_version(id, version);
    }

    /// `...base`: every field of `base` becomes a field of the block. Each
    /// that replaces a field declared above it gives that field's name its
    /// value.
    fn spread(&mut self, spread: &Spread) {
        let Some(value_expr) = spread.value() else {
            return;
        };
        let typed = self.expr(&value_expr);
        let span = self.span(spread.syntax());
        if self.open_spread(&typed, &value_expr, span) {
            return;
        }
        let object_ty = match (typed.ty.as_object(), &typed.ty) {
            (Some(object_ty), _) => object_ty,
            (None, Ty::Error) => return,
            (None, other) if let Some(items) = spread_items(other) => {
                self.spread_items(typed.node, items, span);
                return;
            }
            (None, other) => {
                let value_span = self.span(value_expr.syntax());
                let diagnostic = Diagnostic::error(
                    format!(
                        "`...` copies the fields of an object, or of each of a list of objects, not of {}",
                        other.with_article()
                    ),
                    value_span,
                )
                .with_primary_label(format!("this is {}", other.with_article()));
                self.report(self.blame(diagnostic, &[value_span]));
                return;
            }
        };
        let slot = typed.node.map(|node| self.slot(node));
        let reference = matches!(value_expr, Expr::Name(_) | Expr::Field(_))
            .then(|| value_expr.syntax().text().to_string());
        let index = self.scopes.current().spreads.len();
        self.scopes.current().spreads.push(SpreadEntry {
            slot,
            span,
            reference,
            origins: object_ty.indexed_origins(),
        });

        // It copies the definitions of other kinds the object holds, each in
        // place of one of the same key. A name the block declared one with
        // still names its own.
        for (key, ty) in object_ty.definitions() {
            self.scopes.current().put_definition(DefinitionEntry {
                key: key.clone(),
                binding: None,
                spread: Some(index),
                ty: ty.clone(),
                declared: None,
            });
        }

        for (field_index, (name, ty)) in object_ty.fields().iter().enumerate() {
            let existing = self.scopes.current().field(name);
            let Some(existing) = existing else {
                self.scopes.current().put_field(
                    None,
                    FieldEntry {
                        name: name.clone(),
                        ty: ty.clone(),
                        source: Source::Spread {
                            spread: index,
                            field: field_index,
                        },
                        binding: None,
                        declared: None,
                        spread: Some(index),
                        hidden: false,
                        key: None,
                    },
                );
                continue;
            };

            // A replacement must fit the field's type, widened. The new
            // object's field has the new value's type.
            let entry = &self.scopes.scopes.last().expect("a block").fields[existing];
            let replaced = self.field_ty(entry).widen();
            if !ty.fits(&replaced) {
                let message = format!(
                    "this spread replaces {}, which is {}, with {}",
                    quoted(name),
                    replaced.with_article(),
                    ty.with_article()
                );
                let mut diagnostic = Diagnostic::error(message, span).with_note(
                    "a field can only be replaced by a value of its type, so that code using it stays correct",
                );
                if let Some(declared) = entry.declared {
                    diagnostic = diagnostic.with_label(declared, "declared here");
                }
                self.report(diagnostic);
                continue;
            }

            let entry = &mut self.scopes.current().fields[existing];
            entry.spread = Some(index);
            match entry.binding {
                // A declared field: its name follows the new value.
                Some(id) => {
                    // The function and the field it reads can arrive
                    // together, replacing an earlier declaration.
                    let binding = &self.scopes.bindings[id.0];
                    if binding.mut_range.is_some() || binding.written.is_some() {
                        self.scopes.current().receiver_fields.push(ReceiverField {
                            binding: id,
                            expected: ty.widen(),
                            at: span,
                            spread: Some(index),
                        });
                    }
                    let new_slot = slot.map(|slot| {
                        let object = self.load(slot, span);
                        let hint = u32::try_from(field_index).expect("fewer than 2 ** 32 fields");
                        let node = self.add(
                            NodeKind::FieldNamed {
                                object,
                                name: name.clone().into(),
                                hint,
                                bind: false,
                            },
                            span,
                        );
                        self.slot(node)
                    });
                    let ty = self.scopes.bindings[id.0]
                        .written
                        .as_ref()
                        .map_or_else(|| ty.clone(), |(written, _)| written.clone());
                    let version = self.version(new_slot, ty, span);
                    self.set_version(id, version);
                }
                None => {
                    entry.ty = ty.clone();
                    entry.source = Source::Spread {
                        spread: index,
                        field: field_index,
                    };
                }
            }
        }
    }

    /// `[key] = value` or `$name = value`: a field whose key is not a name,
    /// or is computed. A key known before the program runs gives a field of
    /// the block's object like any other, but no name; one known only
    /// while it runs gives a field the object's type cannot list, which its
    /// type for other fields describes.
    fn keyed_entry(&mut self, binding: &Binding) {
        let computed = binding.computed();
        let key_expr = match (binding.key(), &computed) {
            (Some(key), _) => key.expr(),
            (None, Some(computed)) => computed.expr(),
            (None, None) => None,
        };
        let key = key_expr.as_ref().map_or(Typed::ERROR, |key| self.expr(key));
        let (mut value, annotation) = self.annotated_value(binding);
        let written = annotation.is_some();
        let (Some(key_expr), Some(value_expr)) = (key_expr, binding.value()) else {
            return;
        };
        let span = self.span(binding.syntax());
        let key_span = self.span(key_expr.syntax());
        let value_span = self.span(value_expr.syntax());
        if let Some((expected, ty_span)) = annotation {
            match expected {
                Some(expected) => match self.convert(value.clone(), &expected, value_span) {
                    Some(converted) => {
                        value = Typed {
                            ty: expected,
                            ..converted
                        }
                    }
                    None => {
                        let written = self.written_type(&expected, ty_span);
                        self.report(
                            Diagnostic::error(
                                format!(
                                    "this field is declared as `{written}`, but its value is {}",
                                    value.ty.with_article()
                                ),
                                value_span,
                            )
                            .with_label(ty_span, format!("declared as `{written}` here")),
                        );
                        value = Typed::ERROR;
                    }
                },
                None => value = Typed::ERROR,
            }
        }
        if key.ty == Ty::Error {
            return;
        }
        if computed.is_some() && !key.ty.is_string() {
            self.report(
                Diagnostic::error(
                    format!(
                        "`$` computes a field's name from a string, not from {}",
                        key.ty.with_article()
                    ),
                    key_span,
                )
                .with_help("for a field whose key is not a name, write it in brackets, as in `[key] = value`"),
            );
            return;
        }
        if let Some(member) = crate::keys::not_a_key(&key.ty) {
            self.report(
                Diagnostic::error(
                    format!(
                        "a key is a value that can be compared, not {}",
                        member.with_article()
                    ),
                    key_span,
                )
                .with_primary_label(format!("this is {}", key.ty.with_article())),
            );
            return;
        }
        let Some(literal) = crate::keys::literal_key(&key.ty) else {
            // Known only while the program runs.
            let key_slot = key.node.map(|node| self.slot(node));
            let value_slot = value.node.map(|node| self.slot(node));
            let scope = self.scopes.current();
            let before = u32::try_from(scope.fields.len()).expect("fewer than 2 ** 32 fields");
            scope.dynamic.push(DynamicItem::Entry {
                key: key_slot,
                value: value_slot,
                key_ty: key.ty,
                value_ty: value.ty,
                before,
                hidden: false,
                key_span,
            });
            return;
        };
        // Known before the program runs: a field like any other, without a
        // name to refer to it by.
        let (name, field_key): (Arc<str>, Option<Ty>) = match &literal {
            Ty::Literal(crate::ty::Literal::String(name)) => (name.clone(), None),
            other => (format!("[{other}]").into(), Some(other.clone())),
        };
        let scope = self.scopes.current();
        let existing = match &field_key {
            None => scope.field(&name),
            Some(key) => scope
                .fields
                .iter()
                .position(|field| field.key.as_ref() == Some(key) && !field.hidden),
        };
        if let Some(index) = existing {
            if let Some(first) = scope.fields[index].declared {
                self.report(
                    Diagnostic::error(
                        format!(
                            "this object has the key {} twice",
                            if field_key.is_some() {
                                format!("`{name}`")
                            } else {
                                quoted(&name)
                            }
                        ),
                        key_span,
                    )
                    .with_label(first, "first declared here"),
                );
                return;
            }
            // A replacement must fit the field's widened type.
            let field = self.scopes.current().fields[index].clone();
            let replaced = self.field_ty(&field).widen();
            if let Some(converted) = self.replacement_value(&value, &replaced, value_span, written)
            {
                value = converted;
            } else if value.ty != Ty::Error {
                self.report(
                    Diagnostic::error(
                        format!(
                            "this replaces a field that is {}, but its value is {}",
                            replaced.with_article(),
                            value.ty.with_article()
                        ),
                        value_span,
                    )
                    .with_note(
                        "a field can only be replaced by a value of its type, so that code using it stays correct",
                    ),
                );
                return;
            }
        }
        let id = BindingId(self.scopes.bindings.len());
        let slot = value.node.map(|node| self.slot(node));
        let mut current = self.version(slot, value.ty.clone(), value_span);
        current.read = true;
        self.scopes.bindings.push(BindingInfo {
            name: name.clone(),
            name_span: key_span,
            local: false,
            mut_range: None,
            written: None,
            declared: value.ty.clone(),
            current,
            read: true,
            assigned: false,
            def: None,
            call_only: None,
            ty_binding: None,
            attached: None,
        });
        let entry = FieldEntry {
            name,
            ty: value.ty,
            source: Source::Binding(id),
            binding: Some(id),
            declared: Some(span),
            spread: None,
            hidden: false,
            key: field_key,
        };
        self.scopes.current().put_field(existing, entry);
    }

    /// `...value`, if `typed`, the value, has fields the checker cannot
    /// list, as a value of a type parameter does: every field it has,
    /// whatever they are, becomes a field of the block. Returns whether
    /// it was one.
    fn open_spread(&mut self, typed: &Typed, value_expr: &Expr, span: Span) -> bool {
        let (vars, known, keyed, rests, origins) = match typed.ty.unfold() {
            Ty::Var(var) => {
                if !var.is_spread() && !var.bound().is_object() {
                    let value_span = self.span(value_expr.syntax());
                    self.report(
                        Diagnostic::error(
                            format!(
                                "`...` copies the fields of an object, but {} can be any type",
                                quoted(&var.name)
                            ),
                            value_span,
                        )
                        .with_help(format!(
                            "give {} an object type as its bound, or spread it in the definition's types, as in `{{ ...{}; … }}`",
                            quoted(&var.name),
                            name::display(&var.name)
                        )),
                    );
                    self.scopes.current().broken = true;
                    return true;
                }
                (
                    vec![typed.ty.clone()],
                    Vec::new(),
                    Vec::new(),
                    Vec::new(),
                    None,
                )
            }
            // An object whose type has fields whose keys are not names, or a
            // type for its other fields, is copied whole too.
            _ => match typed.ty.as_object() {
                Some(object) if !object.is_plain() => (
                    object.spreads().to_vec(),
                    object.fields().to_vec(),
                    object.keyed_fields().to_vec(),
                    object.rests().to_vec(),
                    object.indexed_origins(),
                ),
                _ => return false,
            },
        };
        self.add_open_spread(
            typed.node,
            OpenFields {
                vars,
                known,
                keyed,
                rests,
                origins,
            },
            span,
        );
        true
    }

    /// `...value`, where `value` is `none` or a list of objects, or may be
    /// either or an object, whose items are `items`: it adds the fields of
    /// each object in turn, or none, so which fields it adds is not known,
    /// and each of the objects' fields may be one. An item that is a type
    /// parameter's value can have any fields.
    fn spread_items(&mut self, node: Option<gcsl2_runtime::ir::NodeId>, items: Items, span: Span) {
        if items.objects.is_empty() && items.vars.is_empty() {
            return;
        }
        let mut fields = OpenFields {
            vars: items.vars,
            ..OpenFields::default()
        };
        for object in &items.objects {
            fields.vars.extend(object.spreads().iter().cloned());
            fields
                .rests
                .extend(object.fields().iter().map(|(name, ty)| {
                    (
                        Ty::Literal(crate::ty::Literal::String(name.clone())),
                        ty.clone(),
                    )
                }));
            fields.rests.extend(object.keyed_fields().iter().cloned());
            fields.rests.extend(object.rests().iter().cloned());
        }
        let node = node.map(|node| self.add(NodeKind::SpreadItems(node), span));
        self.add_open_spread(node, fields, span);
    }

    /// Adds to the block a spread of the value `node` computes, whose
    /// fields the checker cannot list, as `fields` describes them.
    fn add_open_spread(
        &mut self,
        node: Option<gcsl2_runtime::ir::NodeId>,
        fields: OpenFields,
        span: Span,
    ) {
        let OpenFields {
            vars,
            known,
            keyed,
            rests,
            origins,
        } = fields;
        // What the spread could replace: anything, if it holds a type
        // parameter's value, or the fields its type lists or describes.
        let any = !vars.is_empty();
        let replaces_name = |name: &Arc<str>| {
            any || known.iter().any(|(field, _)| field == name)
                || rests
                    .iter()
                    .any(|(key, _)| Ty::Literal(crate::ty::Literal::String(name.clone())).fits(key))
        };
        let replaces_key = |key: &Ty| {
            any || keyed.iter().any(|(listed, _)| listed == key)
                || rests.iter().any(|(rest, _)| key.fits(rest))
        };
        let replaced = |field: &FieldEntry| match &field.key {
            None => replaces_name(&field.name),
            Some(key) => replaces_key(key),
        };
        // A field declared above could be replaced, and its name would not
        // say which value it has.
        let declared_above = self
            .scopes
            .current()
            .fields
            .iter()
            .find(|field| {
                field.binding.is_some() && field.key.is_none() && !field.hidden && replaced(field)
            })
            .and_then(|field| field.declared);
        if let Some(declared) = declared_above {
            let label = if any {
                "this spread can have any fields"
            } else {
                "this spread can have a field of this name"
            };
            self.report(
                Diagnostic::error(
                    "a field declared above this spread could be replaced by it, and its name would not say which value it has",
                    declared,
                )
                .with_label(span, label)
                .with_help("declare the field after the spread"),
            );
        }
        // A field that only the spread's types for other fields may replace
        // is there either way: it keeps its place in the type, holding its
        // own type or one of theirs. Theirs must fit its type widened, as a
        // certain replacement's must. A type parameter's value may replace
        // it with anything, so then it is not known.
        let mut kept: Vec<(Option<Ty>, Arc<str>, Ty)> = Vec::new();
        let mut unfit: Vec<(String, Ty, Ty, bool)> = Vec::new();
        if !any {
            let scope = self.scopes.scopes.last().expect("a block is being checked");
            // Those of earlier such spreads first, so that a field the block
            // lists after them is the one kept.
            let listed: Vec<(Option<Ty>, Arc<str>, Ty)> = scope
                .open_fields
                .iter()
                .map(|(name, ty)| (None, name.clone(), ty.clone()))
                .chain(
                    scope
                        .open_keyed
                        .iter()
                        .map(|(key, ty)| (Some(key.clone()), Arc::from(""), ty.clone())),
                )
                .chain(
                    scope
                        .fields
                        .iter()
                        .filter(|field| !field.hidden)
                        .filter(|field| field.binding.is_none() || field.key.is_some())
                        .map(|field| {
                            (
                                field.key.clone(),
                                field.name.clone(),
                                self.field_ty(field).clone(),
                            )
                        }),
                )
                .collect();
            for (key, name, own) in listed {
                let certain = match &key {
                    None => known
                        .iter()
                        .find(|(field, _)| *field == name)
                        .map(|(_, value)| value),
                    Some(key) => keyed
                        .iter()
                        .find(|(listed, _)| listed == key)
                        .map(|(_, value)| value),
                };
                let shown = match &key {
                    None => quoted(&name),
                    Some(key) => format!("`[{key}]`"),
                };
                if let Some(value) = certain {
                    if !value.fits(&own.widen()) {
                        unfit.push((shown, own.widen(), value.clone(), true));
                    }
                    continue;
                }
                let literal = key
                    .clone()
                    .unwrap_or_else(|| Ty::Literal(crate::ty::Literal::String(name.clone())));
                let Some(value) = crate::ty::replaced_by_rests(&rests, &literal) else {
                    continue;
                };
                if !value.fits(&own.widen()) {
                    unfit.push((shown, own.widen(), value.clone(), false));
                }
                kept.push((key, name, Ty::union([own, value])));
            }
        }
        for (shown, widened, value, certain) in unfit {
            let verb = if certain { "replaces" } else { "could replace" };
            self.report(
                Diagnostic::error(
                    format!(
                        "this spread {verb} {shown}, which is {}, with {}",
                        widened.with_article(),
                        value.with_article()
                    ),
                    span,
                )
                .with_note(
                    "a field can only be replaced by a value of its type, so that code using it stays correct",
                ),
            );
        }
        let slot = node.map(|node| self.slot(node));
        let scope = self.scopes.current();
        scope.field_index.take();
        for field in &mut scope.fields {
            if replaced(field) {
                field.hidden = true;
            }
        }
        // A type parameter's value may replace any field an earlier spread
        // gave, with a value of any type.
        if any {
            scope.open_fields.clear();
            scope.open_keyed.clear();
            scope.open_rests.clear();
        }
        for (key, name, ty) in kept {
            match key {
                None => match scope
                    .open_fields
                    .iter_mut()
                    .find(|(field, _)| *field == name)
                {
                    Some(entry) => entry.1 = ty,
                    None => scope.open_fields.push((name, ty)),
                },
                Some(key) => match scope
                    .open_keyed
                    .iter_mut()
                    .find(|(listed, _)| *listed == key)
                {
                    Some(entry) => entry.1 = ty,
                    None => scope.open_keyed.push((key, ty)),
                },
            }
        }
        let index = scope.spreads.len();
        scope.spreads.push(SpreadEntry {
            slot,
            span,
            reference: None,
            origins,
        });
        let position = u32::try_from(scope.fields.len()).expect("fewer than 2 ** 32 fields");
        // A field with a computed key is described by a type for other
        // fields, which stays true beside the spread's own: only a type
        // parameter's value, or a field the spread certainly has, takes it
        // away.
        for item in &mut scope.dynamic {
            if let DynamicItem::Entry { hidden, key_ty, .. } = item
                && (any || keyed.iter().any(|(listed, _)| listed.fits(key_ty)))
            {
                *hidden = true;
            }
        }
        scope.dynamic.push(DynamicItem::Spread {
            spread: u32::try_from(index).expect("fewer than 2 ** 32 spreads"),
            before: position,
        });
        scope.open_vars.extend(vars);
        scope
            .open_fields
            .retain(|(name, _)| !known.iter().any(|(field, _)| field == name));
        scope.open_fields.extend(known);
        scope
            .open_keyed
            .retain(|(key, _)| !keyed.iter().any(|(listed, _)| listed == key));
        scope.open_keyed.extend(keyed);
        scope.open_rests.extend(rests);
    }

    /// A name used in an expression.
    pub(crate) fn name_ref(&mut self, name_ref: &NameRef) -> Typed {
        let Some(name) = GreenRef::of(name_ref.syntax()).name() else {
            return Typed::ERROR;
        };
        let span = self.span(name_ref.syntax());
        let Some((id, found)) = self.lookup(name) else {
            self.unknown_name(name_ref, name);
            return Typed::ERROR;
        };
        self.note_mention(id, span);
        if let Some(imported) = self.imported.get(&id).cloned() {
            self.scopes.bindings[id.0].read = true;
            let typed = self.imported_value(imported, span);
            self.note_imported_use(span, id);
            return typed;
        }
        self.read_binding(id, Some(found), name, span)
    }

    /// A read, at `span`, of binding `id`, named `name`, found in scope
    /// `found`, or, if it is `None`, in another unit's.
    pub(crate) fn read_binding(
        &mut self,
        id: BindingId,
        found: Option<usize>,
        name: &str,
        span: Span,
    ) -> Typed {
        self.note_occurrence(span, id, crate::facts::Access::Read);
        if let Some(found) = found {
            self.warn_if_spread_differs(name, id, found, span);
        }
        if let Some(binding) = self.scopes.bindings[id.0].ty_binding.clone() {
            self.scopes.bindings[id.0].read = true;
            // Calling a type calls the definition of its name beside it.
            if self.generic_ok == Some(span.range)
                && !matches!(binding, crate::named::TypeBinding::StaticParameter)
            {
                return match self.scopes.bindings[id.0].attached {
                    Some(def) => self.def_ref(def, span),
                    None => {
                        self.report(
                            Diagnostic::error(
                                format!("{} is a type, which has no function to call", quoted(name)),
                                span,
                            )
                            .with_note(format!(
                                "calling a type calls the function of its name declared beside it, `fn {}(…)`",
                                name::display(name)
                            ))
                            .with_help(format!(
                                "to make a value of it, write `{}{{ … }}`",
                                name::display(name)
                            )),
                        );
                        Typed::ERROR
                    }
                };
            }
            return self.type_name_value(&binding, name, span);
        }
        if let Some(def) = self.scopes.bindings[id.0].def {
            self.scopes.bindings[id.0].read = true;
            // Whether it is called, as it was before the definition was
            // checked, which can check calls of its own.
            let generic_ok = self.generic_ok == Some(span.range);
            let typed = self.def_ref(def, span);
            if let Ty::Function(function) = &typed.ty
                && !function.type_params.is_empty()
                && !generic_ok
            {
                self.report(
                    Diagnostic::error(
                        format!(
                            "{} is generic, so it can only be called, or given its types",
                            quoted(name)
                        ),
                        span,
                    )
                    .with_note(format!("it is `{function}`"))
                    .with_help(format!(
                        "give it its types, as in `{}<…>`",
                        name::display(name)
                    )),
                );
                return Typed::ERROR;
            }
            return typed;
        }
        if let Some(found) = found {
            if self.scopes.bindings[id.0].call_only.is_some()
                && self.misused_call_only(name, id, found, span.range)
            {
                self.scopes.bindings[id.0].read = true;
                return Typed::ERROR;
            }
            // A bare name must still resolve to this binding at the
            // declaration, even when its value comes from `this`.
            self.note_outer_read(name, id, found, span);
            if let Some(typed) = self.field_through_this(name, id, found, span) {
                self.scopes.bindings[id.0].read = true;
                return typed;
            }
        }
        let ty = self.narrowed(id);
        let read = Read::of(&self.scopes.bindings[id.0].current, id, ty.clone());
        self.reads.insert(span, read);
        let binding = &mut self.scopes.bindings[id.0];
        binding.read = true;
        binding.current.read = true;
        match binding.current.slot {
            // A value whose type is not known, as a lambda's parameter's is
            // where each call decides it, is wrong, so what uses it is not
            // reported. On trial, it is read, so that its use is noted.
            Some(_) if ty == Ty::Error && self.probe.is_none() => Typed { node: None, ty },
            Some(slot) => {
                let mut node = self.narrowed_load(id, &ty, slot, span);
                // A field that holds a function, as `g = boots` does, read
                // by name anywhere but as another field of its own block:
                // kept to its own block's fields, as the function is when
                // named itself. A union may hold that same function.
                if !self.scopes.bindings[id.0].local
                    && has_function(&ty)
                    && !self.stays_bindable(span, found, name, id)
                {
                    node = self.add(NodeKind::KeepOwn(node), span);
                }
                Typed::new(node, ty)
            }
            None => Typed { node: None, ty },
        }
    }

    /// Warns if a spread in a block between this use of `name` and the
    /// binding it refers to has a field `name` that the binding is not:
    /// someone reading the code could take one for the other.
    fn warn_if_spread_differs(&mut self, name: &str, id: BindingId, found: usize, span: Span) {
        for index in found..self.scopes.scopes.len() {
            let scope = &self.scopes.scopes[index];
            let Some(spread) = scope.conflicting_spread(name, id) else {
                continue;
            };
            let spread = &scope.spreads[spread];
            let (spread_span, reference) = (spread.span, spread.reference.clone());
            let binding = &self.scopes.bindings[id.0];
            let refers_to = if binding.local && found == index {
                "the local declared here"
            } else {
                "the binding declared here"
            };
            let shown = quoted(name);
            let mut diagnostic = Diagnostic::warning(
                format!("{shown} here is not the field {shown} from the spread above"),
                span,
            )
            .with_label(spread_span, format!("this spread has a field {shown}"));
            if let Some(declared) = self.place_of(id) {
                diagnostic =
                    diagnostic.with_label(declared, format!("{shown} refers to {refers_to}"));
            }
            let mut diagnostic = diagnostic
                .with_note("a spread adds fields, but never names: only declarations add names");
            if let Some(reference) = reference {
                diagnostic = diagnostic.with_possible_suggestion(
                    "to use the spread's field, read it from the spread object",
                    span,
                    format!("{reference}.{}", name::display(name)),
                );
            }
            self.scopes.scopes[index].warned.insert(name.into());
            self.report(diagnostic);
            return;
        }
    }

    /// Reports a name that refers to nothing, suggesting what it may have
    /// meant.
    fn unknown_name(&mut self, name_ref: &NameRef, name: &str) {
        let span = self.span(name_ref.syntax());
        if let Some(at) = self
            .callables
            .iter()
            .rev()
            .find_map(|scope| scope.parallel.as_ref()?.get(name).copied())
        {
            self.report(
                Diagnostic::error(
                    format!("{} is a result of this `parallel` block", quoted(name)),
                    span,
                )
                .with_label(at, "this result is available after the block finishes")
                .with_help("move the work that needs this result after the block"),
            );
            return;
        }
        if let Some(declared) = self.declared_later(name) {
            let shown = quoted(name);
            self.report(
                Diagnostic::error(format!("{shown} is used before its value is made"), span)
                    .with_label(declared, format!("{shown} is declared here"))
                    .with_note("the values of a directory's files are made so that each comes after those it uses, and this one and that one need each other, directly or through others")
                    .with_help("make one of them not need the other"),
            );
            return;
        }
        let mut diagnostic = Diagnostic::error(format!("{} is not defined", quoted(name)), span);

        // `i+1` meant as `i + 1`: only a plain name can be split.
        let found = if name_ref.token().kind() == SyntaxKind::Ident {
            splits(name, |part| {
                self.scopes.lookup(part).is_some()
                    || self.modules.prelude_suggestions.contains(&part)
            })
        } else {
            Default::default()
        };
        if !found.suggestions.is_empty() {
            diagnostic = diagnostic.with_note(format!(
                "names can contain `-` and `+`, so {} is one name",
                quoted(name)
            ));
        }
        // A binding the author most likely meant is used, as far as warnings
        // about unused bindings go: they would only add noise.
        let mut typo = None;
        match &found.suggestions[..] {
            [] => {
                let names = self
                    .scopes
                    .names()
                    .chain(self.modules.prelude_suggestions.iter().copied());
                if let Some(similar) = similar(name, names) {
                    diagnostic = diagnostic.with_possible_suggestion(
                        format!("a binding with a similar name exists: {}", quoted(similar)),
                        span,
                        name::display_binding(similar, name::BindingSite::Expression),
                    );
                    typo = Some(similar.to_owned());
                }
            }
            [only] => {
                diagnostic = diagnostic.with_suggestion(
                    "to use the operators, add spaces around them",
                    span,
                    only,
                );
            }
            several => {
                for split in several {
                    diagnostic = diagnostic.with_possible_suggestion(
                        format!("perhaps `{split}`"),
                        span,
                        split,
                    );
                }
            }
        }
        diagnostic = self.explain_undeclared(name, diagnostic);
        if self.declaring.as_deref() == Some(name) {
            diagnostic = diagnostic.with_note(format!(
                "a binding cannot use itself: {} is only defined after its value",
                quoted(name)
            ));
        }
        for name in found.words.into_iter().chain(typo.as_deref()) {
            if let Some((id, _)) = self.scopes.lookup(name) {
                self.scopes.bindings[id.0].read = true;
            }
        }
        self.report(diagnostic);
    }
}

/// Where a field of a block is, as a function in the block's object reads
/// it.
pub(crate) enum ThisField {
    /// In a slot, as binding `BindingId`'s value.
    Slot(SlotAt, BindingId),
    /// In the object of a spread, which is in a slot.
    Spread { object: SlotAt, hint: u32 },
}

/// Whether a value of type `ty` can be a callable, which a field read can
/// bind to its object.
pub(crate) fn has_function(ty: &Ty) -> bool {
    ty.test_members()
        .iter()
        .any(|member| matches!(member, Ty::Callable | Ty::Function(_) | Ty::Any))
}

/// Where the field `name` usually is in objects of type `ty`: where its
/// first object member has it.
pub(crate) fn field_hint(ty: &Ty, name: &str) -> u32 {
    let index = ty
        .test_members()
        .iter()
        .find_map(|member| match member {
            Ty::Object(object) => object.field(name).map(|(index, _)| index),
            _ => None,
        })
        .unwrap_or(0);
    u32::try_from(index).expect("objects have fewer than 2 ** 32 fields")
}

/// The first token of `node` that is not trivia.
fn first_token(node: &gcsl2_syntax::SyntaxNode) -> Option<SyntaxToken> {
    node.descendants_with_tokens()
        .filter_map(|element| element.into_token())
        .find(|token| !token.kind().is_trivia())
}

/// `token`'s range and that of the whitespace after it, if any: what to
/// remove to remove a keyword cleanly.
pub(crate) fn with_following_space(token: &SyntaxToken) -> TextRange {
    match token.next_token() {
        Some(next)
            if next.kind() == SyntaxKind::Whitespace && !next.text().contains(['\n', '\r']) =>
        {
            token.text_range().cover(next.text_range())
        }
        _ => token.text_range(),
    }
}

/// What a spread whose fields the checker cannot list holds.
#[derive(Default)]
struct OpenFields {
    /// The type parameters it holds the fields of.
    vars: Vec<Ty>,
    /// The fields it is known to have, and their types.
    known: Vec<(Arc<str>, Ty)>,
    /// The fields whose keys are not names that it is known to have.
    keyed: Vec<(Ty, Ty)>,
    /// The types of its other fields: of their keys and of their values.
    rests: Vec<(Ty, Ty)>,
    /// Where the fields it is known to have were written, if that is
    /// known.
    origins: Option<crate::ty::IndexedOrigins>,
}

/// What a spread of a value that may be `none` or a list adds the fields
/// of: see [`spread_items`].
struct Items {
    /// The object types of the items, or of the value itself.
    objects: Vec<Arc<ObjectTy>>,
    /// The type parameters whose values are among them, which can have any
    /// fields.
    vars: Vec<Ty>,
}

impl Items {
    /// Adds `ty`, the type of an item; `None` if a value of it can be other
    /// than an object.
    fn add(&mut self, ty: &Ty) -> Option<()> {
        if let Ty::Var(var) = ty.unfold() {
            if !var.is_spread() && !var.bound().is_object() {
                return None;
            }
            self.vars.push(ty.clone());
            return Some(());
        }
        self.objects.push(ty.as_object()?);
        Some(())
    }
}

/// The items whose fields a spread of a value of type `ty` adds, if it is
/// `none`, a list of objects, or a union of those and objects: each item's
/// fields, in turn, or none. `None` if a value of it can be anything else.
fn spread_items(ty: &Ty) -> Option<Items> {
    let mut items = Items {
        objects: Vec::new(),
        vars: Vec::new(),
    };
    for member in ty.members().iter() {
        if matches!(member.unfold(), Ty::None) {
            continue;
        }
        if items.add(member).is_some() {
            continue;
        }
        let element = member.element()?;
        for item in element.members().iter() {
            items.add(item)?;
        }
    }
    Some(items)
}

/// What changing `shown`, a built-in type, at `span` reports: it is the
/// language's, declared nowhere, so nothing can let it change.
fn built_in_changed(shown: &str, span: Span) -> Diagnostic {
    Diagnostic::error(
        format!("{shown} is a built-in type, and cannot be changed"),
        span,
    )
    .with_help("declare a binding of another name")
}

/// What more to say of a statement whose value nothing uses.
#[derive(Clone, Copy)]
enum Unused {
    Plain,
    /// It calls a definition whose body visibly ends in an abort.
    Aborts,
    /// It is a loop that collects a list, whose body can throw.
    Collects,
}
