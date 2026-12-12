//! Programs of many files: modules, their directories, and imports.
//!
//! A program is the file that is run and everything it needs. The checker
//! is given all of it at once, as [`Modules`], and checks it as one
//! program: a fragment of it for each unit, one set of types and `impl`s,
//! and one set of diagnostics, each pointing into the file it is about.
//!
//! # Units
//!
//! A [`Unit`] is what has one scope of names: a directory of a module,
//! whose files are merged into that scope, or a file that stands alone. A
//! directory's unit has a parent, the directory above it in its module,
//! unless it is the module's top; a module nested inside another is a
//! tree of its own, whose top has no parent. Nothing here knows about the
//! disk: the `gcsl2` crate finds the files, and gives the checker the
//! units, parsed, with where each import's path leads.
//!
//! # What is parsed, declared and checked, and when
//!
//! - **Parsed:** the file run, then, following imports by their syntax,
//!   every unit an import anywhere in a loaded file names, with the
//!   directories above each up to its module's top. The `gcsl2` crate does
//!   this. Nothing else is read, so a module's other directories cost
//!   nothing.
//! - **Declared:** before any code is checked, every loaded unit's types,
//!   definitions, `impl`s and top-level imports are declared, in its own
//!   scope. So every `impl` is known before any code is checked, and what
//!   each trait means never changes while checking, as for one file.
//! - **Checked:** a unit's statements are checked when something needs
//!   them: the unit of the file run first, then any unit one of whose
//!   names is read, as a definition is checked at its first use. A unit
//!   nothing reads is never checked, so its values cost nothing.
//!
//! # Values
//!
//! Each unit is a fragment of the program, built from its own root body:
//! see [`gcsl2_runtime::ir`]. Its top-level bindings are slots of that
//! body, as a block's are of the body it is in, and its definitions'
//! bodies are inside it. A name read from another unit is read through a
//! global, which names the slot. So is a definition of another unit,
//! through a function of it made once, in its own unit's root body, from
//! the slots it reads there; a method of another unit is then bound to
//! the value it is called on. An imported directory, used as a value, is
//! an object of its fields, made once. So nothing is computed until it is
//! needed, a directory is evaluated at most once however it is reached,
//! and the runtime's lazy values stay a tree.
//!
//! The prelude's declarations, and the code that gives an error's
//! message, are in a fragment of their own, the builder's first.
//!
//! A slot can only read slots made before it, and a global only a slot
//! made before it, so the order in which units are checked orders their
//! values. A unit is checked before the code that first reads it, which is
//! checked after. Two top-level values, in different files, that each need
//! the other cannot be ordered: that is reported, as `x = y; y = x` in one
//! file is. Definitions can still refer to each other across files and
//! directories in any way, since a reference to a definition makes its
//! function anew from the slots it reads, or reads a function of it made
//! where it is declared.
//!
//! # Scopes
//!
//! The scopes of the blocks being checked are a stack. Its bottom two are
//! the built-in types and the prelude. Above them is the chain of the unit
//! being checked: its module's top, each directory down to it, and it, at
//! positions that depend only on how deep each is. A unit's scope that is
//! not on the stack is kept with the unit. To check another unit, the
//! checker keeps the part of the stack that the two chains share, puts
//! aside the rest, with the scopes of the blocks being checked above it,
//! and puts the other unit's chain in its place: see
//! [`Checker::enter_chain`]. The rest of the checker's state about the
//! code being checked is put aside too, as it is for a definition checked
//! at its first use.
//!
//! A name that is declared at the top level of a unit with `let`, or by an
//! `import`, is private to its file: a unit's scope keeps those apart, by
//! file. Two files of one unit that declare the same name publicly, or one
//! publicly and the other privately, are reported.
//!
//! # Files merged into one scope
//!
//! The files of a unit are checked as one block, a statement at a time,
//! each in its own file. Within a file, statements keep their order. Across
//! files, a statement that reads a name another file declares comes after
//! that declaration: before checking, each statement's names are found from
//! its syntax, and the files' statements are interleaved so that each
//! comes after what it reads, where that can be done. See [`order`].
//!
//! Each file has a value of its own, which running it gives: an object of
//! the fields it declares, or, if it declares none, its last expression.
//! Only the file run's is made. A unit's value, which importing it gives,
//! is an object of every field its files declare. It is made the first
//! time something needs it as a value, not when the unit is checked, with
//! the fields its `export`s share: a directory that exports one below it,
//! whose files read its names, is checked while that one is, and neither
//! object can be made until both are checked. An object cannot hold
//! itself: a directory that exports itself by name, or two that export
//! each other by name, is reported when one of the objects is first
//! needed. A name read through an import, as in `helpers.join`, is read
//! from the unit's scope, which needs no object.
//!
//! # Effects
//!
//! The file is the unit for effects: a file's top-level effects run at most
//! once, before those of any file that mentions something it declares, and
//! a file that nothing mentions does not run. Where a unit is checked, each
//! file's top-level steps and guards, in the order written, are its main
//! line, apart from the unit's guards; the files each file mentions are
//! recorded as its code is checked; and the main lines of the files that
//! run come before the value of the file run, each after those of the
//! files it mentions. See [`crate::steps`].

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use gcsl2_diagnostics::{Diagnostic, FileId, Span, TextRange};
use gcsl2_syntax::ast::{Expr, Import, ImportPath, Stmt};
use gcsl2_syntax::green::GreenRef;
use gcsl2_syntax::{Parse, SyntaxKind, SyntaxNode};

use crate::block::{BindingId, BindingInfo, Scope};
use crate::shared::{Export, Member, Shared};
use crate::{Checker, SlotAt, Typed};

/// Identifies a [`Unit`] of [`Modules`].
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub struct UnitId(u32);

impl UnitId {
    /// Its position among the units, which are numbered in the order they
    /// are added.
    pub fn index(self) -> usize {
        self.0 as usize
    }
}

/// A file of a unit, parsed.
#[derive(Clone, Debug)]
pub struct UnitFile {
    /// The file, in the source map its diagnostics are shown from.
    pub file: FileId,
    /// Its syntax tree.
    pub parse: Parse,
    /// A unit whose every public name the file sees, as if it imported
    /// them all: the prelude a host gives files of its extension.
    pub prelude: Option<UnitId>,
}

/// What has one scope of names: a directory of a module, whose files are
/// merged, or a file that stands alone.
#[derive(Clone, Debug)]
pub struct Unit {
    /// How diagnostics name it, as `libs/helpers`.
    pub name: String,
    /// Its files, in the order they are checked in when nothing decides
    /// otherwise: a module's marker file first.
    pub files: Vec<UnitFile>,
    /// The directory above it, in the same module; `None` for a module's
    /// top and for a file that stands alone.
    pub parent: Option<UnitId>,
    /// Whether it is a directory of a module, rather than a file that
    /// stands alone. A directory's object holds every public declaration
    /// of its files; a file that stands alone gives its block's value.
    pub directory: bool,
    /// What its files declare, if it is known already, as a remembered
    /// answer is: found from their syntax when the program is checked
    /// otherwise. See [`declarations`].
    pub declarations: Option<Arc<Declarations>>,
    /// What it shares, with what its `export`s add, if it is known
    /// already. A unit with no `export` shares what it declares, and needs
    /// none. If a unit with one has none, what every unit shares is worked
    /// out at once when the program is checked. See
    /// [`Shared`].
    pub shared: Option<Arc<Shared>>,
}

/// A program's units, and where its imports lead.
#[derive(Clone, Debug, Default)]
pub struct Modules {
    units: Vec<Unit>,
    /// The language's prelude, a module of its own, which every file sees
    /// around its own scope: see [`Modules::set_prelude`].
    prelude: Option<UnitId>,
    /// Public names the loader left out because the program never reads
    /// them exactly. They can still be useful for spelling suggestions.
    pub(crate) prelude_suggestions: Arc<[&'static str]>,
    standard_modules: Vec<UnitId>,
    pub(crate) standard_replacements: Vec<(UnitId, UnitId)>,
    /// The module's name, separately from the directory's display name.
    names: HashMap<UnitId, Arc<str>>,
    /// The unit each import's path leads to, by where the path is written.
    targets: HashMap<Span, UnitId>,
    /// A missing dependency can leave a private name in scope before
    /// the host has fetched it. Keep the loader's diagnostic for a read.
    missing: HashMap<Span, Diagnostic>,
    /// The unit each file is in, worked out the first time it is asked for
    /// after the units last changed: see [`Modules::unit_of`].
    files: std::sync::OnceLock<HashMap<FileId, UnitId>>,
    /// A property declared in one unit can read a constant from another.
    /// Share this answer across the checkers working on the same program.
    has_properties: std::sync::OnceLock<bool>,
    /// The program's files in the order they were found, and each file's
    /// place in it, its first if it is there twice: see
    /// [`Modules::set_order`].
    order: Arc<(Vec<FileId>, HashMap<FileId, u32>)>,
}

impl Modules {
    /// Makes unit `prelude` the language's prelude: a module like any
    /// other, which can import, whose names every file sees, around its own
    /// scope and its directories', without an import. Its first file is
    /// the language's own, [`PRELUDE`](crate::PRELUDE); the others are the
    /// library's, as `print`. Its scope is around every unit's chain, and
    /// its own chain is empty.
    pub fn set_prelude(&mut self, prelude: UnitId) {
        self.prelude = Some(prelude);
    }

    /// Offer names of unloaded prelude files in spelling suggestions.
    /// This does not make any binding visible or load its dependencies.
    pub fn set_prelude_suggestions(&mut self, names: impl Iterator<Item = &'static str>) {
        self.prelude_suggestions = names.collect();
    }

    /// The language's prelude: see [`Modules::set_prelude`].
    pub fn prelude(&self) -> Option<UnitId> {
        self.prelude
    }

    /// Whether `file` is one of the prelude's files written in the
    /// library, not its first, the language's own.
    pub(crate) fn is_library_prelude_file(&self, file: FileId) -> bool {
        self.prelude.is_some_and(|prelude| {
            let files = &self.unit(prelude).files;
            files.iter().skip(1).any(|unit_file| unit_file.file == file)
        })
    }

    /// Whether `file` is one of the prelude's files.
    pub(crate) fn is_prelude_file(&self, file: FileId) -> bool {
        self.prelude.is_some_and(|prelude| {
            self.unit(prelude)
                .files
                .iter()
                .any(|unit_file| unit_file.file == file)
        })
    }

    /// Whether unit `unit`'s definitions are the library's, the prelude's
    /// or a standard module's, rather than the program's own: checked only
    /// when something uses them.
    pub(crate) fn is_library(&self, unit: UnitId) -> bool {
        self.prelude == Some(unit)
            || (self.standard_modules.contains(&unit) && !self.is_standard_contract(unit))
    }

    /// Records a standard module that programs can import.
    pub fn add_standard_module(&mut self, module: UnitId) {
        self.standard_modules.push(module);
    }

    pub(crate) fn inspects(&self) -> bool {
        self.standard_modules
            .iter()
            .any(|unit| self.module_name(*unit) == Some("inspect"))
    }

    pub(crate) fn is_standard_module(&self, unit: UnitId) -> bool {
        self.standard_modules.contains(&unit)
            || self
                .standard_replacements
                .iter()
                .any(|&(_, replacement)| replacement == unit)
    }

    /// Records a replacement and the standard unit it must match.
    pub fn set_standard_replacement(&mut self, standard: UnitId, replacement: UnitId) {
        let pair = (standard, replacement);
        if !self.standard_replacements.contains(&pair) {
            self.standard_replacements.push(pair);
        }
    }

    pub(crate) fn is_standard_contract(&self, unit: UnitId) -> bool {
        self.standard_replacements
            .iter()
            .any(|&(standard, _)| standard == unit)
    }

    /// Records the name of the module containing `unit`.
    pub fn set_module_name(&mut self, unit: UnitId, name: Arc<str>) {
        self.names.insert(unit, name);
    }

    /// The import name of the module containing `unit`, if it has one.
    pub fn module_name(&self, unit: UnitId) -> Option<&str> {
        self.names.get(&unit).map(AsRef::as_ref)
    }

    /// A program with no units yet.
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds `unit`, and returns its identifier.
    ///
    /// # Panics
    ///
    /// If there are `u32::MAX` units.
    pub fn add(&mut self, unit: Unit) -> UnitId {
        let id = UnitId(u32::try_from(self.units.len()).expect("fewer than 2 ** 32 units"));
        self.units.push(unit);
        self.files = std::sync::OnceLock::new();
        self.has_properties = std::sync::OnceLock::new();
        id
    }

    /// The unit `id` identifies.
    pub fn unit(&self, id: UnitId) -> &Unit {
        &self.units[id.index()]
    }

    /// The unit `id` identifies, to change.
    pub fn unit_mut(&mut self, id: UnitId) -> &mut Unit {
        self.files = std::sync::OnceLock::new();
        self.has_properties = std::sync::OnceLock::new();
        &mut self.units[id.index()]
    }

    /// Whether any file can need a constant for an argument or a default.
    pub(crate) fn has_properties(&self) -> bool {
        *self.has_properties.get_or_init(|| {
            self.units
                .iter()
                .flat_map(|unit| &unit.files)
                .any(|file| file.parse.has_properties())
        })
    }

    /// The unit `file` is a file of, if it is one's.
    pub fn unit_of(&self, file: FileId) -> Option<UnitId> {
        self.files
            .get_or_init(|| {
                self.units()
                    .flat_map(|(id, unit)| unit.files.iter().map(move |found| (found.file, id)))
                    .collect()
            })
            .get(&file)
            .copied()
    }

    /// Records `order`, the program's files in the order they were found,
    /// which is the order a reader of the program meets them in, and the
    /// order its diagnostics are shown in. Where the checker chooses
    /// between places in different files, or puts them in an order, it
    /// follows this one, so that what it reports depends on the files and
    /// not on how they are numbered. A file not in it, such as the
    /// language's prelude, comes after every file that is.
    pub fn set_order(&mut self, order: Vec<FileId>) {
        let mut places = HashMap::with_capacity(order.len());
        for (place, file) in order.iter().enumerate() {
            places
                .entry(*file)
                .or_insert(u32::try_from(place).expect("fewer than 2 ** 32 files"));
        }
        self.order = Arc::new((order, places));
    }

    /// The program's files in the order they were found: see
    /// [`set_order`](Self::set_order).
    pub fn order(&self) -> &[FileId] {
        &self.order.0
    }

    /// Where `file` comes in the order the program's files were found, as
    /// a key to sort by: see [`set_order`](Self::set_order).
    pub fn place(&self, file: FileId) -> (u32, FileId) {
        (self.order.1.get(&file).copied().unwrap_or(u32::MAX), file)
    }

    /// Every unit, with its identifier.
    pub fn units(&self) -> impl Iterator<Item = (UnitId, &Unit)> {
        self.units
            .iter()
            .enumerate()
            .map(|(index, unit)| (UnitId(index as u32), unit))
    }

    /// Records that the import path written at `path` leads to `target`.
    pub fn set_target(&mut self, path: Span, target: UnitId) {
        self.targets.insert(path, target);
    }

    /// Whether `other` is the same program as this: the same units, with
    /// the same files, whose syntax trees are the same trees, not equal
    /// ones, the same declarations and shares, imports that lead to the
    /// same units, and files found in the same order. Comparing trees by
    /// identity costs one comparison of addresses a file.
    pub fn same(&self, other: &Self) -> bool {
        self.same_layout(
            other,
            |a, b| std::ptr::eq(&**a.parse.green(), &**b.parse.green()),
            true,
        )
    }

    /// Compare file positions and all loader decisions. Body edits can
    /// move a public name without changing declaration order.
    pub(crate) fn same_layout(
        &self,
        other: &Self,
        mut files_match: impl FnMut(&UnitFile, &UnitFile) -> bool,
        exact: bool,
    ) -> bool {
        fn same_arc<T: PartialEq>(a: Option<&Arc<T>>, b: Option<&Arc<T>>) -> bool {
            match (a, b) {
                (None, None) => true,
                (Some(a), Some(b)) => Arc::ptr_eq(a, b) || a == b,
                _ => false,
            }
        }
        self.units.len() == other.units.len()
            && self.units.iter().zip(&other.units).all(|(a, b)| {
                a.name == b.name
                    && a.parent == b.parent
                    && a.directory == b.directory
                    && (same_arc(a.declarations.as_ref(), b.declarations.as_ref())
                        || (!exact
                            && matches!((&a.declarations, &b.declarations),
                            (Some(x), Some(y)) if x.order == y.order && x.exports == y.exports &&
                                x.public_names().eq(y.public_names()))))
                    && same_arc(a.shared.as_ref(), b.shared.as_ref())
                    && a.files.len() == b.files.len()
                    && a.files.iter().zip(&b.files).all(|(a, b)| {
                        a.file == b.file && a.prelude == b.prelude && files_match(a, b)
                    })
            })
            && self.targets == other.targets
            && self.missing == other.missing
            && self.names == other.names
            && self.prelude == other.prelude
            && self.prelude_suggestions == other.prelude_suggestions
            && self.standard_modules == other.standard_modules
            && self.standard_replacements == other.standard_replacements
            && (Arc::ptr_eq(&self.order, &other.order) || self.order.0 == other.order.0)
    }

    /// The unit the import path written at `path` leads to, if it leads to
    /// one.
    pub fn target(&self, path: Span) -> Option<UnitId> {
        self.targets.get(&path).copied()
    }

    /// Keep a missing target's diagnostic until a name needs it. Return
    /// the report to the loader when the import itself needs the target:
    /// exports and stars must discover what the directory shares, and
    /// dotted bindings must assemble their object from all its parts.
    #[must_use]
    pub fn defer_missing_import(
        &mut self,
        import: &Import,
        path: &ImportPath,
        diagnostic: Diagnostic,
    ) -> Option<Diagnostic> {
        if import.is_export()
            || import.star().is_some()
            || (!import.has_from()
                && import.alias().is_none()
                && crate::shared::bound_name(path, false).is_none_or(|name| name.contains('.')))
        {
            return Some(diagnostic);
        }
        self.missing.insert(diagnostic.primary.span, diagnostic);
        None
    }

    /// Every import path that leads to a unit, with the unit.
    pub fn targets(&self) -> impl Iterator<Item = (Span, UnitId)> {
        self.targets.iter().map(|(path, target)| (*path, *target))
    }

    /// The units above `id`, its module's top first, then it.
    pub(crate) fn chain(&self, id: UnitId) -> Vec<UnitId> {
        // The prelude's scope is around every chain, its own empty.
        if self.prelude == Some(id) {
            return Vec::new();
        }
        let mut chain = vec![id];
        let mut at = id;
        while let Some(parent) = self.unit(at).parent {
            chain.push(parent);
            at = parent;
        }
        chain.reverse();
        chain
    }
}

/// What a binding an import makes refers to.
#[derive(Clone, Debug)]
pub(crate) enum Imported {
    /// A unit, as `import libs/helpers` binds `helpers`: its names are read
    /// through it, as in `helpers.join`, and it is an object of its fields
    /// as a value.
    Unit(UnitId),
    /// A name a unit declares publicly, as `import join from libs/helpers`
    /// binds `join`.
    Name(UnitId, Arc<str>),
    /// No target. The path identifies a deferred diagnostic, if any.
    Nothing(Span),
}

/// A public name after following exports. Statements supply their
/// bindings later than the declaration pass that records imports.
pub(crate) enum UnitName {
    Bound(BindingId),
    Pending { name: Arc<str>, span: Span },
}

/// How far checking a unit has got.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Progress {
    Unchecked,
    Checking,
    Checked,
}

/// Replaying a unit checks definitions without their own answer again,
/// in the unit's final scope. Keep the binding and version that each
/// name resolved to in a definition, even inside nested functions.
pub(crate) struct UnitCapture {
    file: FileId,
    name: Arc<str>,
    binding: BindingId,
    seq: Option<u64>,
}

/// What the checker keeps about a unit. Each independent definition
/// takes its own copy when entering the unit. Share the declaration
/// tables and the lazy index of bound names across those copies.
#[derive(Clone)]
pub(crate) struct UnitState {
    /// The root body of its fragment of the program, whose slots are its
    /// top-level bindings.
    pub(crate) root: gcsl2_runtime::ir::BodyId,
    /// Its scope, while it is not on the stack.
    pub(crate) scope: Option<Scope>,
    pub(crate) progress: Progress,
    /// Its object, once it is made: the slot holding it and its type,
    /// unless it is wrong, as when an `export` is, which has been
    /// reported then, once.
    pub(crate) object: Option<Option<(SlotAt, crate::Ty)>>,
    /// Whether its object is being made: then what its `export`s share
    /// needs the object itself.
    pub(crate) making: bool,
    /// The names its files declare publicly at their top level, found
    /// from their syntax, and where, with those its `export`s share: those
    /// a read can find once it is checked.
    pub(crate) public: Arc<HashMap<Arc<str>, Span>>,
    /// The names its files declare themselves, without those its exports
    /// share: they hide names an `import *` brings.
    pub(crate) declared: Arc<HashSet<Arc<str>>>,
    /// The names its top-level bindings bind, publicly or privately:
    /// those that only checking its statements declares. Found the first
    /// time a computation that answers for one definition needs them: see
    /// [`Checker::unit_binds`].
    pub(crate) bound: Arc<std::sync::OnceLock<HashSet<Arc<str>>>>,
    /// The statement order and names read, shared with the loader.
    pub(crate) declarations: Arc<Declarations>,
    /// Whether the unit itself declares a definition a host can list.
    pub(crate) kinded: bool,
    /// The guards at its top level, which run before its object is given,
    /// once it is checked.
    pub(crate) guards: Vec<SlotAt>,
    /// The bindings its `export`s made, which are fields of its object
    /// whose values are found when the object is made: a directory that
    /// exports one below it, which reads its names, is checked while that
    /// one is.
    pub(crate) exports: Vec<BindingId>,
}

/// A cycle can send every statement of a unit to a different checker.
/// Build its dependency index just once for the declared program, including
/// a negative answer for a unit that cannot be split. Programs without
/// cycles need no per-unit storage for this.
#[derive(Default)]
pub(crate) struct SplitIndex(std::sync::OnceLock<Box<[SplitCell]>>);

type SplitCell = std::sync::OnceLock<Option<Box<SplitSyntax>>>;

struct SplitSyntax {
    /// For the value and unused-expression rules, even when a statement
    /// is checked alone.
    file_ends: HashMap<FileId, (usize, bool)>,
    /// Dotted imports can join across files and need the whole block.
    grouped: bool,
    /// The name each statement binds, if any, and the names it reads.
    statements: Vec<SplitStatement>,
    /// All declarations of each binding in statement order. A repeated
    /// name disqualifies its own statements, but a read still needs the
    /// nearest preceding declaration when looking up its answer.
    bindings: HashMap<Arc<str>, Vec<usize>>,
    /// A change anywhere can affect the type of a read.
    changed: HashSet<Arc<str>>,
    /// The last declaration of each definition.
    defs: HashMap<Arc<str>, usize>,
}

struct SplitStatement {
    place: crate::Place,
    bound: Option<Arc<str>>,
    reads: HashSet<Arc<str>>,
}

/// What the unit log records, to undo when checking on trial is undone.
pub(crate) enum Logged {
    /// A unit was begun, and had this scope before.
    Begun(UnitId, Scope),
    /// A separately checked answer replaced a scope or added a statement.
    Taken {
        unit: UnitId,
        scope: Scope,
        root: gcsl2_runtime::ir::BodyId,
        exports: usize,
        statement: Option<usize>,
        first: bool,
    },
    /// A binding declared before checking acquired a value from an answer.
    Replaced(BindingId, Box<BindingInfo>),
    /// First marked as belonging to another computation.
    Imported(BindingId),
    /// A discarded global's index can be reused for a different kind of link.
    External(gcsl2_runtime::ir::GlobalId),
    /// A unit's object was made.
    Made(UnitId),
}

/// The position on the stack of scopes of the first unit of a chain: the
/// built-in types and the prelude are below it.
pub(crate) const CHAIN_START: usize = 2;

/// The part of the stack of scopes that [`Checker::enter_chain`] put
/// aside, to put back with [`Checker::leave_chain`].
pub(crate) struct Entered {
    /// How many units of the chain the two shared.
    shared: usize,
    /// The units above those, whose scopes went back to them.
    units: Vec<UnitId>,
    /// The scopes of the blocks above the chain.
    blocks: Vec<Scope>,
}

/// The checker's state about the code being checked, put aside while a
/// unit is checked: see [`Checker::suspend`].
pub(crate) struct Suspended {
    /// The bodies open, of whichever fragment was being built.
    bodies: Vec<gcsl2_runtime::ir::BodyId>,
    file: FileId,
    declaring: Option<Arc<str>>,
    flow: crate::flow::Flow,
    callables: Vec<crate::function::Callable>,
    probe: Option<crate::function::Probe>,
    call: SuspendedCall,
    implicit_scope: Option<crate::Ty>,
    in_prelude: bool,
    file_scope: usize,
    throwing: Vec<crate::failure::Errors>,
    trying: bool,
    last_given: Option<crate::failure::GivenArg>,
    guard_facts: Option<Vec<crate::flow::Fact>>,
}

/// A call being resolved belongs to one expression. Even the same
/// text range can name an unrelated expression in another file.
pub(super) struct SuspendedCall {
    call_only_ok: Option<gcsl2_diagnostics::TextRange>,
    prechecked: Vec<(gcsl2_diagnostics::TextRange, Typed)>,
    generic_ok: Option<gcsl2_diagnostics::TextRange>,
    bindable_ok: Option<(gcsl2_diagnostics::TextRange, Option<usize>)>,
    callee_binding: Option<crate::block::BindingId>,
    method_callee: Option<Span>,
    operation_used: Option<(Span, crate::operation::Provider)>,
    callee_operation: Option<crate::operation::Provider>,
    callee_shown: Option<String>,
}

/// A unit's statements, in the order they are checked: each file's in
/// order, and, across files, each after the statements of other files
/// that declare a name it reads, where that can be done. Definitions and
/// types are declared before any statement is checked, so only the names
/// of fields order statements; a definition orders a statement that
/// names it by the names its body reads.
///
/// Each is given by its file's place among `files`, and its place among
/// that file's statements.
pub(crate) fn order(files: &[(FileId, Vec<Stmt>)]) -> (Vec<(u32, u32)>, Vec<Arc<str>>) {
    // No other file can supply a prerequisite. In particular, a chain
    // of functions needs no transitive walk of the bodies here.
    let mut populated = files
        .iter()
        .enumerate()
        .filter(|(_, (_, stmts))| !stmts.is_empty());
    if let Some((file, (_, statements))) = populated.next()
        && populated.next().is_none()
    {
        let mut seen = HashSet::new();
        let reads = statements
            .iter()
            .filter(|stmt| reads_at_top_level(stmt))
            .flat_map(|stmt| name_references(stmt.syntax()))
            .filter(|&name| seen.insert(name))
            .map(Arc::from)
            .collect();
        return (
            (0..place(statements.len()))
                .map(|index| (place(file), index))
                .collect(),
            reads,
        );
    }
    // Walk backwards from fields to the definitions that depend on
    // them. A chain of calls with no field reads costs only one scan,
    // even when every definition in the chain is a statement here.
    let mut callers: HashMap<Arc<str>, Vec<Arc<str>>> = HashMap::new();
    let mut record = |name: Arc<str>, syntax: &SyntaxNode| {
        for read in name_references(syntax) {
            callers
                .entry(Arc::from(read))
                .or_default()
                .push(name.clone());
        }
    };
    for (_, statements) in files {
        for statement in statements {
            let def = match statement {
                Stmt::FnDef(def) => Some(def.clone()),
                Stmt::KindDef(def) => Some(def.definition()),
                Stmt::Property(decl) => Some(decl.definition()),
                _ => None,
            };
            if let Some(def) = def
                && def.prefix().is_none()
                && let Some(name) = def.name().and_then(|name| name.text())
            {
                record(name.into(), def.syntax());
            }
            if let Stmt::Impl(implementation) = statement {
                for value in implementation
                    .members()
                    .iter()
                    .flat_map(|members| members.static_values())
                {
                    if let (Some(name), Some(initializer)) =
                        (value.name().and_then(|name| name.text()), value.value())
                    {
                        record(name.into(), initializer.syntax());
                    }
                }
            }
        }
    }
    // Statements in one file run in order. Only its last required
    // statement matters. Visit the fields backwards, so the first
    // visit to a name settles it for this file, including in cycles.
    let mut requires: HashMap<Arc<str>, Vec<(usize, usize)>> = HashMap::new();
    let mut pending = Vec::new();
    for (file, (_, statements)) in files.iter().enumerate() {
        for (index, statement) in statements.iter().enumerate().rev() {
            if let Some(name) = field_declared(statement) {
                pending.push(name);
                while let Some(name) = pending.pop() {
                    let places = requires.entry(name.clone()).or_default();
                    if places.last().is_some_and(|&(other, _)| other == file) {
                        continue;
                    }
                    places.push((file, index));
                    if let Some(users) = callers.get(&name) {
                        pending.extend(users.iter().cloned());
                    }
                }
            }
        }
    }
    // The names the statements that are not definitions read, each once.
    let mut read: Vec<Arc<str>> = Vec::new();
    let mut read_set = HashSet::new();
    // What each statement needs first, from other files.
    let needs: Vec<Vec<Vec<(usize, usize)>>> = files
        .iter()
        .enumerate()
        .map(|(file, (_, statements))| {
            statements
                .iter()
                .map(|statement| {
                    let top_level = reads_at_top_level(statement);
                    let mut needs = HashSet::new();
                    for name in name_references(statement.syntax()) {
                        if top_level && read_set.insert(name) {
                            read.push(Arc::from(name));
                        }
                        if let Some(places) = requires.get(name) {
                            needs
                                .extend(places.iter().copied().filter(|&(other, _)| other != file));
                        }
                    }
                    needs.into_iter().collect()
                })
                .collect()
        })
        .collect();
    let mut next = vec![0; files.len()];
    let mut ordered = Vec::new();
    let total: usize = files.iter().map(|(_, statements)| statements.len()).sum();
    let mut first = 0;
    while ordered.len() < total {
        // An exhausted file stays exhausted. In the common case of
        // independent files this keeps the merge linear.
        while next[first] == files[first].1.len() {
            first += 1;
        }
        let done = |file: usize, index: usize| next[file] > index;
        let ready = (first..files.len()).find(|&file| {
            next[file] < files[file].1.len()
                && needs[file][next[file]]
                    .iter()
                    .all(|&(other, index)| done(other, index))
        });
        // Statements that need each other cannot be ordered: the first
        // file's goes first, and checking reports what it reads too soon.
        let file = ready.unwrap_or(first);
        ordered.push((place(file), place(next[file])));
        next[file] += 1;
    }
    (ordered, read)
}

#[test]
fn ordering_keeps_file_positions_and_first_reads() {
    let parse = |file, text| {
        let file = FileId::from_index(file);
        let tree = gcsl2_syntax::parse(file, text);
        assert!(tree.diagnostics().is_empty());
        (file, tree.root().statements().collect())
    };
    let marker = parse(5, "");
    let functions = parse(2, "fn f() { z }\nfn g() { f() }\nx = g() + y + g()");
    let (places, reads) = order(&[marker.clone(), functions.clone()]);
    assert_eq!(places, [(1, 0), (1, 1), (1, 2)]);
    assert_eq!(reads, [Arc::from("g"), Arc::from("y")]);
    let fields = parse(0, "y = 1\nz = 2");
    let (places, reads) = order(&[marker, functions, fields]);
    assert_eq!(places, [(2, 0), (2, 1), (1, 0), (1, 1), (1, 2)]);
    assert_eq!(reads, [Arc::from("g"), Arc::from("y")]);

    // Both functions need the last field, even around the cycle. The
    // final unrelated statement of that file can still be checked last.
    let call = parse(0, "x = first()");
    let cycle = parse(
        1,
        "fn first() { a + second() }\nfn second() { b + first() }",
    );
    let bindings = parse(2, "a = 1\nb = 2\nc = 3");
    let (places, reads) = order(&[call, cycle, bindings]);
    assert_eq!(places, [(2, 0), (2, 1), (0, 0), (1, 0), (1, 1), (2, 2)]);
    assert_eq!(reads, [Arc::from("first")]);
}

/// `index` as a place in a list.
fn place(index: usize) -> u32 {
    u32::try_from(index).expect("fewer than 2 ** 32 files and statements")
}

/// What a unit's files declare at their top level, found from their
/// syntax alone, as [`declarations`] gives it: what the checker needs of
/// a unit before any code is checked.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct Declarations {
    /// The names its files declare publicly at their top level, and where:
    /// the last place of each name, in the order of those places.
    pub(crate) public: Vec<(Arc<str>, Span)>,
    /// Its statements in the order they are checked, each as its file's
    /// place among the unit's files, and its place among that file's
    /// statements: see [`order`].
    pub(crate) order: Vec<(u32, u32)>,
    /// Whether any of its statements is an `export`, so that it may share
    /// more than it declares: see [`shared`](crate::shared).
    pub(crate) exports: bool,
    /// The names its statements that are not definitions read, each once,
    /// in the order first read: see `Declared::units_read`.
    pub(crate) reads: Vec<Arc<str>>,
}

impl Declarations {
    /// Whether any of the unit's statements is an `export`, so that it may
    /// share more than its files declare.
    pub fn exports(&self) -> bool {
        self.exports
    }

    /// The names its files declare publicly at their top level.
    pub fn public_names(&self) -> impl Iterator<Item = &Arc<str>> {
        self.public.iter().map(|(name, _)| name)
    }

    /// Whether its files declare `name` publicly at their top level.
    pub fn declares(&self, name: &str) -> bool {
        self.public.iter().any(|(declared, _)| **declared == *name)
    }
}

/// What `files`, a unit's files, each with its syntax tree, in the
/// unit's order, declare at their top level.
pub fn declarations(files: &[(FileId, &Parse)]) -> Declarations {
    let files: Vec<(FileId, Vec<Stmt>)> = files
        .iter()
        .map(|(file, parse)| (*file, parse.root().statements().collect()))
        .collect();
    // A later declaration of a name replaces an earlier one. Each is kept
    // with its file's place among the unit's files.
    let public: HashMap<Arc<str>, (usize, Span)> = files
        .iter()
        .enumerate()
        .flat_map(|(place, (file, statements))| {
            statements.iter().filter_map(move |statement| {
                let (name, range) = names_declared(statement)?;
                Some((name, (place, Span::new(*file, range))))
            })
        })
        .collect();
    let mut public: Vec<(Arc<str>, (usize, Span))> = public.into_iter().collect();
    // In the unit's order of files, whatever they are numbered.
    public.sort_by_key(|(_, (place, span))| (*place, span.range.start()));
    let public = public
        .into_iter()
        .map(|(name, (_, span))| (name, span))
        .collect();
    let exports = files.iter().any(|(_, statements)| {
        statements
            .iter()
            .any(|statement| matches!(statement, Stmt::Import(import) if import.is_export()))
    });
    let (order, reads) = order(&files);
    Declarations {
        public,
        order,
        reads,
        exports,
    }
}

/// What `files`, the prelude's files, declare, as [`declarations`] gives it
/// for a unit, without working out an order of its statements from the
/// names they read: the prelude's are declarations and imports, which are
/// made before any code is checked, in the order written. So declaring the
/// prelude's module costs no walk of its whole text.
pub fn prelude_declarations(files: &[(FileId, &Parse)]) -> Declarations {
    let mut public: Vec<(Arc<str>, Span)> = Vec::new();
    let mut order = Vec::new();
    for (place_of_file, (file, parse)) in files.iter().enumerate() {
        for (index, statement) in parse.root().statements().enumerate() {
            order.push((place(place_of_file), place(index)));
            if let Some((name, range)) = names_declared(&statement) {
                public.retain(|(other, _)| *other != name);
                public.push((name, Span::new(*file, range)));
            }
        }
    }
    Declarations {
        public,
        order,
        exports: false,
        reads: Vec::new(),
    }
}

/// The field `statement` declares publicly, by name, if it declares one
/// where it is written: a binding without `let`, or the first name of any
/// dotted declaration, whose object is made after its last part.
pub(crate) fn field_declared(statement: &Stmt) -> Option<Arc<str>> {
    if let Some(dotted) = crate::dotted::dotted_names(statement) {
        return (!dotted.private).then(|| dotted.names[0].clone());
    }
    let Stmt::Binding(binding) = statement else {
        return None;
    };
    if binding.let_token().is_some() {
        return None;
    }
    Some(binding.name()?.text()?.into())
}

/// The name `statement` declares publicly at the top level of a file, and
/// where: a field, a definition or a type, without `let`.
pub(crate) fn names_declared(statement: &Stmt) -> Option<(Arc<str>, TextRange)> {
    let name = match statement {
        Stmt::Binding(binding) if binding.let_token().is_none() => match binding.prefix() {
            Some(prefix) => prefix.names().first()?.clone(),
            None => binding.name()?,
        },
        Stmt::FnDef(def) if def.let_token().is_none() => match def.prefix() {
            Some(prefix) => prefix.names().first()?.clone(),
            None => def.name()?,
        },
        Stmt::TypeDecl(decl) if decl.let_token().is_none() => match decl.prefix() {
            Some(prefix) => prefix.names().first()?.clone(),
            None => decl.names().first()?.clone(),
        },
        Stmt::KindDef(def) if def.let_token().is_none() => def.name()?,
        // Named by its kinded key, its dotted name whole.
        Stmt::KindedDef(def) if def.let_token().is_none() => {
            return Some((def.key()?.into(), def.name()?.syntax().text_range()));
        }
        _ => return None,
    };
    Some((name.text()?.into(), name.syntax().text_range()))
}

/// The name a top-level binding, `x = 1` or `let x = 1`, binds, if
/// `statement` is one: of a dotted one, its first.
fn name_bound(statement: &Stmt) -> Option<Arc<str>> {
    let Stmt::Binding(binding) = statement else {
        return None;
    };
    let name = match binding.prefix() {
        Some(prefix) => prefix.names().first()?.clone(),
        None => binding.name()?,
    };
    Some(name.text()?.into())
}

fn reads_at_top_level(statement: &Stmt) -> bool {
    !matches!(
        statement,
        Stmt::FnDef(_)
            | Stmt::Impl(_)
            | Stmt::TypeDecl(_)
            | Stmt::KindDef(_)
            | Stmt::KindedDef(_)
            | Stmt::Property(_)
    )
}

/// Each name used in an expression or type, in source order.
fn name_references(node: &SyntaxNode) -> impl Iterator<Item = &str> {
    GreenRef::of(node)
        .descendants()
        .filter(|node| node.kind() == SyntaxKind::NameRef)
        .filter_map(GreenRef::name)
}

fn names_read(node: &SyntaxNode) -> HashSet<Arc<str>> {
    name_references(node).map(Arc::from).collect()
}

/// Each file's last statement in checking order, and whether it declares
/// fields. A file without fields gives its last expression as its value.
pub(crate) fn file_ends<'a>(
    statements: impl Iterator<Item = (FileId, &'a Stmt)>,
) -> HashMap<FileId, (usize, bool)> {
    let mut ends = HashMap::new();
    for (index, (file, statement)) in statements.enumerate() {
        let (last, fields) = ends.entry(file).or_default();
        *last = index;
        *fields = *fields || declares_field(statement);
    }
    ends
}

/// A field declaration, spread or export makes the file's value an
/// object of its fields, including its definitions and types.
fn declares_field(statement: &Stmt) -> bool {
    match statement {
        Stmt::Binding(binding) => {
            binding.let_token().is_none()
                && (binding.name().is_some()
                    || binding.key().is_some()
                    || binding.computed().is_some()
                    || binding.prefix().is_some())
        }
        Stmt::Spread(_) => true,
        Stmt::Import(import) => import.is_export(),
        Stmt::FnDef(_)
        | Stmt::TypeDecl(_)
        | Stmt::Assignment(_)
        | Stmt::Defer(_)
        | Stmt::Impl(_)
        | Stmt::Expr(_)
        | Stmt::KindDef(_)
        | Stmt::KindedDef(_)
        | Stmt::Property(_) => false,
    }
}

impl Checker<'_> {
    /// The file run, if it belongs to this unit.
    fn entry_in(&self, id: UnitId) -> Option<FileId> {
        self.entry_file.filter(|&file| {
            self.modules
                .unit(id)
                .files
                .iter()
                .any(|unit_file| unit_file.file == file)
        })
    }

    /// The unit whose scope is at position `index` of the stack, if one is.
    pub(crate) fn unit_at(&self, index: usize) -> Option<UnitId> {
        self.unit_stack
            .get(index.checked_sub(CHAIN_START)?)
            .copied()
    }

    /// Makes the stack of scopes hold the chain of unit `id`, keeping what
    /// it shares with the chain there now, and putting the rest aside, with
    /// the scopes of the blocks above it.
    pub(crate) fn enter_chain(&mut self, id: UnitId) -> Entered {
        let chain = self.modules.chain(id);
        let shared = self
            .unit_stack
            .iter()
            .zip(&chain)
            .take_while(|(a, b)| a == b)
            .count();
        let mut hidden = self.scopes.scopes.split_off(CHAIN_START + shared);
        let units = self.unit_stack.split_off(shared);
        let blocks = hidden.split_off(units.len());
        for (unit, scope) in units.iter().zip(hidden) {
            self.units[unit.index()].scope = Some(scope);
        }
        for &unit in &chain[shared..] {
            let scope = self.units[unit.index()]
                .scope
                .take()
                .expect("a unit's scope is kept while it is not on the stack");
            self.scopes.scopes.push(scope);
            self.unit_stack.push(unit);
        }
        Entered {
            shared,
            units,
            blocks,
        }
    }

    /// Puts back what [`enter_chain`](Self::enter_chain) put aside.
    pub(crate) fn leave_chain(&mut self, entered: Entered) {
        let above = self.scopes.scopes.split_off(CHAIN_START + entered.shared);
        let chain = self.unit_stack.split_off(entered.shared);
        debug_assert_eq!(above.len(), chain.len(), "only the chain is left above");
        for (unit, scope) in chain.into_iter().zip(above) {
            self.units[unit.index()].scope = Some(scope);
        }
        for unit in entered.units {
            let scope = self.units[unit.index()]
                .scope
                .take()
                .expect("a unit's scope is kept while it is not on the stack");
            self.scopes.scopes.push(scope);
            self.unit_stack.push(unit);
        }
        self.scopes.scopes.extend(entered.blocks);
    }

    /// Makes the code checked from here on be in `file`.
    pub(crate) fn switch_file(&mut self, file: FileId) -> FileId {
        if file == self.file {
            return file;
        }
        self.source = self.root(file);
        self.scopes.file = Some(file);
        std::mem::replace(&mut self.file, file)
    }

    /// Puts aside the state about the code being checked, so that unit
    /// `id` can be checked from its top level, in its fragment's root body.
    pub(crate) fn suspend(&mut self, id: UnitId) -> Suspended {
        let bodies = self.enter_fragment(id);
        self.suspend_bodies(bodies)
    }

    /// Suspends checking after the root of the fragment to build has been opened.
    pub(crate) fn suspend_bodies(&mut self, bodies: Vec<gcsl2_runtime::ir::BodyId>) -> Suspended {
        self.units_begun_at.push(self.on_demand.len());
        Suspended {
            bodies,
            file: self.file,
            declaring: self.declaring.take(),
            flow: self.flow.suspend(self.next_seq),
            callables: std::mem::take(&mut self.callables),
            probe: self.probe.take(),
            call: self.suspend_call(),
            implicit_scope: self.implicit_scope.take(),
            in_prelude: std::mem::take(&mut self.in_prelude),
            file_scope: self.file_scope,
            throwing: std::mem::replace(&mut self.throwing, vec![crate::failure::Errors::none()]),
            trying: std::mem::take(&mut self.trying),
            last_given: self.last_given.take(),
            guard_facts: self.guard_facts.take(),
        }
    }

    pub(super) fn suspend_call(&mut self) -> SuspendedCall {
        SuspendedCall {
            call_only_ok: self.call_only_ok.take(),
            prechecked: std::mem::take(&mut self.prechecked),
            generic_ok: self.generic_ok.take(),
            bindable_ok: self.bindable_ok.take(),
            callee_binding: self.callee_binding.take(),
            method_callee: self.method_callee.take(),
            operation_used: self.operation_used.take(),
            callee_operation: self.callee_operation.take(),
            callee_shown: self.callee_shown.take(),
        }
    }

    /// Goes back to the state [`suspend`](Self::suspend) put aside.
    pub(crate) fn resume(&mut self, suspended: Suspended) {
        self.units_begun_at.pop();
        self.builder.reopen_only(suspended.bodies);
        self.switch_file(suspended.file);
        self.declaring = suspended.declaring;
        self.flow = suspended.flow;
        self.callables = suspended.callables;
        self.probe = suspended.probe;
        self.resume_call(suspended.call);
        self.implicit_scope = suspended.implicit_scope;
        self.in_prelude = suspended.in_prelude;
        self.file_scope = suspended.file_scope;
        self.throwing = suspended.throwing;
        self.trying = suspended.trying;
        self.last_given = suspended.last_given;
        self.guard_facts = suspended.guard_facts;
    }

    pub(super) fn resume_call(&mut self, suspended: SuspendedCall) {
        self.call_only_ok = suspended.call_only_ok;
        self.prechecked = suspended.prechecked;
        self.generic_ok = suspended.generic_ok;
        self.bindable_ok = suspended.bindable_ok;
        self.callee_binding = suspended.callee_binding;
        self.method_callee = suspended.method_callee;
        self.operation_used = suspended.operation_used;
        self.callee_operation = suspended.callee_operation;
        self.callee_shown = suspended.callee_shown;
    }

    /// Checks unit `id`'s statements, if they have not been, from
    /// wherever checking is: see the [module documentation](self).
    pub(crate) fn check_unit(&mut self, id: UnitId) {
        if self.units[id.index()].progress != Progress::Unchecked {
            return;
        }
        if self.answering && self.answering_unit != Some(id) {
            if !self.split_units.is_empty() && self.split_units.contains(&id) {
                return;
            }
            // Answering for one definition, or for another unit's
            // statements, which needs this unit's: taken from their answer,
            // unless a definition being checked here is the unit's, which
            // reads the unit's bindings as they are where it is declared,
            // or they cannot be checked alone.
            let owned = self
                .on_demand
                .iter()
                .any(|def| self.defs[def.0].unit() == Some(id));
            let answer = match self.answers {
                Some(answers) if !owned && !self.stopped => match answers.unit(id) {
                    Ok(answer) => answer,
                    Err(crate::Stopped) => {
                        self.stopped = true;
                        crate::UnitAnswer::None
                    }
                },
                _ => crate::UnitAnswer::None,
            };
            let answer = match answer {
                crate::UnitAnswer::Checked(answer) => answer,
                // Each field it needs is taken from the answer for the
                // statement that binds it: see `take_split_name`.
                crate::UnitAnswer::Split => {
                    self.split_units.insert(id);
                    return;
                }
                crate::UnitAnswer::None => {
                    self.unanswerable = true;
                    return;
                }
            };
            self.begin_answer(id, None);
            self.units[id.index()].progress = Progress::Checking;
            self.units[id.index()].root = gcsl2_runtime::ir::BodyId::ROOT;
            let suspended = self.suspend(id);
            let entered = self.enter_chain(id);
            self.take_answer_here(id, &answer, false);
            self.leave_chain(entered);
            self.resume(suspended);
            self.units[id.index()].progress = Progress::Checked;
            return;
        }
        // The answer for its statements, if they were checked alone, which
        // the file run's are not, since only the program makes its value:
        // all at once, or each statement alone.
        let entry = self.entry_in(id);
        let answers: Vec<Arc<crate::CheckedUnit>> = match self.answers {
            Some(answers)
                if !self.answering
                    && entry.is_none()
                    && (answers.units_first() || self.meets_checking(id)) =>
            {
                match answers.unit(id) {
                    Ok(crate::UnitAnswer::Checked(answer)) => vec![answer],
                    Ok(crate::UnitAnswer::Split) => {
                        (0..self.units[id.index()].declarations.order.len())
                            .map(|index| answers.statement(id, index).ok().flatten())
                            .collect::<Option<Vec<_>>>()
                            .unwrap_or_default()
                    }
                    _ => Vec::new(),
                }
            }
            _ => Vec::new(),
        };
        self.units[id.index()].progress = Progress::Checking;
        self.checking.push(id);
        // So that checking it on trial, as part of a loop's body, can be
        // undone.
        if self.trials.active() {
            let scope = self.unit_scope(id).clone();
            self.trials.units.push(Logged::Begun(id, scope));
        }
        let suspended = self.suspend(id);
        let entered = self.enter_chain(id);
        self.file_scope = self.scopes.scopes.len() - 1;
        if !answers.is_empty() {
            let mut guards = Vec::new();
            for answer in &answers {
                guards.extend(self.take_unit(id, answer));
            }
            self.leave_chain(entered);
            self.resume(suspended);
            self.checking.retain(|unit| *unit != id);
            let state = &mut self.units[id.index()];
            state.progress = Progress::Checked;
            state.guards = guards;
            self.check_deferred();
            return;
        }
        let statements = self
            .found_statements
            .get_mut(id.index())
            .and_then(Option::take)
            .unwrap_or_else(|| self.unit_statements(id));
        let span = self.unit_span(id);
        let guards = self.unit_block(&statements, span, entry, crate::block::Selection::All);
        // A host reads a module's top directory, and another module
        // imports it: its fields leave the module.
        let unit = self.modules.unit(id);
        if self.recorder.is_some() && unit.parent.is_none() && unit.directory {
            let ty = self.fields_ty();
            self.note_leaving(&ty);
        }
        self.leave_chain(entered);
        self.resume(suspended);
        self.checking.retain(|unit| *unit != id);
        let state = &mut self.units[id.index()];
        state.progress = Progress::Checked;
        state.guards = guards;
        self.check_deferred();
    }

    /// Checks the definitions [`take_unit`](Self::take_unit) put off, once
    /// no unit is being checked: each that nothing has checked since.
    fn check_deferred(&mut self) {
        if !self.checking.is_empty() {
            return;
        }
        while !self.deferred.is_empty() {
            for id in std::mem::take(&mut self.deferred) {
                if matches!(self.defs[id.0].state, crate::function::DefState::Unchecked) {
                    self.ensure_checked(id, None);
                }
            }
        }
    }

    /// Takes unit `id`'s statements from `answer`, checked alone, rather
    /// than checking them, where checking them would: its chain is entered
    /// and its fragment's root open. It ends as checking them would have
    /// left it. Each binding they made is made in this computation's table,
    /// with a version of its own; each slot of the answer's part that the
    /// unit's scope, guards or main lines hold is a slot of the unit's
    /// root, whose value is the answer's, read through a global, which the
    /// program is linked with; and the definitions its computation checked
    /// are taken from theirs, or checked, as checking the statements would
    /// have. Gives the unit's guards.
    pub(crate) fn take_unit(
        &mut self,
        id: UnitId,
        answer: &Arc<crate::CheckedUnit>,
    ) -> Vec<SlotAt> {
        let span = self.unit_span(id);
        let mut slots: HashMap<gcsl2_runtime::ir::Slot, SlotAt> = HashMap::new();
        // A request that links no program needs only what each slot is: one
        // of each kind stands for all.
        let unlinked = self.unlinked();
        let mut kinds: HashMap<(bool, bool), SlotAt> = HashMap::new();
        for &(slot, fails, step) in &answer.slots {
            if unlinked && let Some(at) = kinds.get(&(fails, step)) {
                slots.insert(slot, *at);
                continue;
            }
            let global = self.external_global();
            self.linked_units.insert(global, (Arc::clone(answer), slot));
            let node = self.add(gcsl2_runtime::ir::NodeKind::Global(global), span);
            self.builder.set_fails(node, fails);
            let at = self.slot(node);
            if step {
                self.builder.set_step(at.body, at.slot);
            }
            kinds.insert((fails, step), at);
            slots.insert(slot, at);
        }
        let slot = |at: SlotAt| slots[&at.slot];
        let threshold = answer.threshold;
        let mut made: HashMap<BindingId, BindingId> = HashMap::new();
        for (old, info) in &answer.bindings {
            let mut info = info.clone();
            info.current.slot = info.current.slot.map(slot);
            info.current.seq = self.next_seq;
            self.next_seq += 1;
            if old.0 < threshold {
                // One of the program's, as a definition's, whose value its
                // statement gave: with how this computation used it too.
                let before = &self.scopes.bindings[old.0];
                info.read |= before.read;
                info.assigned |= before.assigned;
                info.current.read |= before.current.read;
                self.replace_binding(*old, info);
                continue;
            }
            made.insert(*old, BindingId(self.scopes.bindings.len()));
            self.scopes.bindings.push(info);
        }
        let binding = |old: BindingId| {
            if old.0 < threshold { old } else { made[&old] }
        };
        for new in made.values() {
            let info = &mut self.scopes.bindings[new.0];
            info.call_only = info.call_only.map(binding);
        }
        for (old, constant) in &answer.constants {
            self.constants.insert(binding(*old), constant.clone());
        }
        let scope = answer.scope.clone().mapped(&binding, &slot);
        let exports = answer.exports.iter().copied().map(binding);
        let unit_scope = self
            .scopes
            .scopes
            .last_mut()
            .expect("the unit's chain is entered");
        // One statement's answer adds to what those before it made.
        if answer.statement.is_some() {
            unit_scope.add(scope);
            self.units[id.index()].exports.extend(exports);
        } else {
            *unit_scope = scope;
            self.units[id.index()].exports = exports.collect();
        }
        for (file, taken) in &answer.lines {
            let line = self.file_lines.entry(*file).or_default();
            let offset = line.slots.len();
            line.deferred
                .extend(taken.deferred.iter().map(|i| offset + i));
            line.slots.extend(taken.slots.iter().copied().map(slot));
            line.first = line.first.or(taken.first);
        }
        // What it reports, and how it used the program's bindings.
        self.replay_reports(&answer.diagnostics, &answer.once);
        for &(id, read, assigned, current_read) in &answer.flags {
            let info = &mut self.scopes.bindings[id.0];
            info.read |= read;
            info.assigned |= assigned;
            info.current.read |= current_read;
        }
        self.excused.extend(answer.excused.iter().copied());
        self.extern_uses
            .extend(answer.externs.iter().map(|found| (None, found.clone())));
        for (mention, at) in &answer.mentions {
            self.mentions.entry(*mention).or_insert(*at);
        }
        // Taken while another unit is being checked, as a run takes a unit
        // whose statements meet the unit being run: one with no answer of
        // its own, checked here, would read that unit's bindings as they
        // are now, before its statements have made them, which taking
        // these statements' answers spared them. So they are checked once
        // no unit is.
        let nested = self.checking.iter().any(|unit| *unit != id);
        for &other in &answer.checked {
            if matches!(
                self.defs[other.0].state,
                crate::function::DefState::Unchecked
            ) {
                if nested {
                    self.deferred.push(other);
                } else {
                    self.ensure_checked(other, None);
                }
            }
        }
        let guards = answer.guards.iter().copied().map(slot).collect();
        self.note_field_links(&answer.links);
        // The units checking its statements in place would have checked.
        for &unit in &answer.reached {
            self.check_unit(unit);
        }
        guards
    }

    /// Takes unit `id`'s statements from `answer` in a computation that
    /// answers for a definition or for another unit's statements, where its
    /// fragment's root, which is the computation's, is open: what it needs
    /// of them is their bindings' last values, which it reads through
    /// globals that its own answer lists as the unit's fields, and their
    /// types. What else the answer holds, its diagnostics, guards and
    /// object, is the program's to take when it takes the answer, and code
    /// that needs it here, the unit's object or a definition of it checked
    /// here, makes this computation's answer none, unless it answers for a
    /// statement of the unit.
    ///
    /// If `added` is set, `answer` is one statement's, which adds to the
    /// unit's scope, wherever it is kept; otherwise it is all of them, and
    /// the unit's chain is entered.
    pub(crate) fn take_answer_here(
        &mut self,
        id: UnitId,
        answer: &Arc<crate::CheckedUnit>,
        added: bool,
    ) {
        let span = self.unit_span(id);
        let none = self.add(
            gcsl2_runtime::ir::NodeKind::Const(gcsl2_runtime::Value::None),
            span,
        );
        let placeholder = self.slot(none);
        // Each binding by name, publicly or privately to a file.
        let mut named: HashMap<BindingId, (Arc<str>, Option<FileId>)> = HashMap::new();
        for (name, binding) in &answer.scope.names {
            named.insert(*binding, (name.clone(), None));
        }
        for (file, names) in &answer.scope.private {
            for (name, binding) in names {
                named.insert(*binding, (name.clone(), Some(*file)));
            }
        }
        let threshold = answer.threshold;
        let mut slots: HashMap<gcsl2_runtime::ir::Slot, SlotAt> = HashMap::new();
        let mut made: HashMap<BindingId, BindingId> = HashMap::new();
        for (old, info) in &answer.bindings {
            let mut info = info.clone();
            info.current.slot = match (info.current.slot, named.get(old)) {
                (Some(at), Some((name, private))) if !self.imported.contains_key(old) => {
                    let global = self.external_global();
                    self.linked_fields.insert(
                        global,
                        crate::Link::Field {
                            unit: answer.unit,
                            name: name.clone(),
                            private: *private,
                        },
                    );
                    let node = self.add(gcsl2_runtime::ir::NodeKind::Global(global), span);
                    let fails = answer
                        .slots
                        .iter()
                        .any(|(slot, fails, _)| *slot == at.slot && *fails);
                    self.builder.set_fails(node, fails);
                    let forwarded = self.slot(node);
                    slots.insert(at.slot, forwarded);
                    Some(forwarded)
                }
                (Some(_), _) => Some(placeholder),
                (None, _) => None,
            };
            info.current.seq = self.next_seq;
            self.next_seq += 1;
            if old.0 < threshold {
                self.replace_binding(*old, info);
                self.mark_imported(*old);
                continue;
            }
            let new = BindingId(self.scopes.bindings.len());
            made.insert(*old, new);
            self.mark_imported(new);
            self.scopes.bindings.push(info);
        }
        let binding = |old: BindingId| {
            if old.0 < threshold { old } else { made[&old] }
        };
        for new in made.values() {
            let info = &mut self.scopes.bindings[new.0];
            info.call_only = info.call_only.map(binding);
        }
        for (old, constant) in &answer.constants {
            self.constants.insert(binding(*old), constant.clone());
        }
        let slot = |at: SlotAt| slots.get(&at.slot).copied().unwrap_or(placeholder);
        let scope = answer.scope.clone().mapped(&binding, &slot);
        let exports: Vec<BindingId> = answer.exports.iter().copied().map(binding).collect();
        if added {
            match self.unit_stack.iter().position(|unit| *unit == id) {
                Some(at) => self.scopes.scopes[CHAIN_START + at].add(scope),
                None => self.units[id.index()]
                    .scope
                    .as_mut()
                    .expect("a unit's scope is kept while it is not on the stack")
                    .add(scope),
            }
            self.units[id.index()].exports.extend(exports);
        } else {
            *self
                .scopes
                .scopes
                .last_mut()
                .expect("the unit's chain is entered") = scope;
            self.units[id.index()].exports = exports;
        }
    }

    /// Takes field `name` of unit `id`, whose statements are answered one
    /// at a time, from the answer for the statement that binds it, in a
    /// computation that answers for something else: whether it could.
    pub(crate) fn take_split_name(&mut self, id: UnitId, name: &str) -> bool {
        let Some(at) = self.binding_statement(id, name) else {
            return false;
        };
        if self.split_taken.contains(&(id, at)) {
            return true;
        }
        let answer = match self.answers.map(|answers| answers.statement(id, at)) {
            Some(Ok(Some(answer))) => answer,
            Some(Err(crate::Stopped)) => {
                self.stopped = true;
                return false;
            }
            _ => return false,
        };
        self.begin_answer(id, Some(at));
        self.split_taken.insert((id, at));
        self.units[id.index()].root = gcsl2_runtime::ir::BodyId::ROOT;
        let suspended = self.suspend(id);
        self.take_answer_here(id, &answer, true);
        self.resume(suspended);
        true
    }

    /// What unit `id`'s statements bind and may change, found from their
    /// syntax, for checking one of them alone: `None` if one is of a kind
    /// whose effect on the others that cannot follow, a part of a dotted
    /// declaration, a spread, an `export`, or a binding of a pattern.
    fn split_syntax(&self, id: UnitId) -> Option<&SplitSyntax> {
        let declared = self._declared.as_ref()?;
        let units = declared
            .split
            .0
            .get_or_init(|| declared.units.iter().map(|_| SplitCell::new()).collect());
        units[id.index()]
            .get_or_init(|| self.index_statements(id).map(Box::new))
            .as_deref()
    }

    fn index_statements(&self, id: UnitId) -> Option<SplitSyntax> {
        let statements = self.unit_statements(id);
        let mut syntax = SplitSyntax {
            file_ends: file_ends(statements.iter().map(|(file, stmt)| (*file, stmt))),
            grouped: false,
            statements: Vec::with_capacity(statements.len()),
            bindings: HashMap::new(),
            changed: HashSet::new(),
            defs: HashMap::new(),
        };
        for (index, &(file, ref statement)) in statements.iter().enumerate() {
            if crate::dotted::dotted_names(statement).is_some() {
                return None;
            }
            let def = match statement {
                Stmt::Spread(_) => return None,
                Stmt::Import(import) if import.is_export() => return None,
                Stmt::Import(_) => {
                    syntax.grouped |= self.dotted_part_in(statement, file).is_some();
                    None
                }
                Stmt::Binding(binding) if binding.name().is_none() => return None,
                Stmt::FnDef(def) => def.name().and_then(|name| name.text()),
                Stmt::KindDef(def) => def.name().and_then(|name| name.text()),
                Stmt::KindedDef(def) => def.key(),
                _ => None,
            };
            if let Some(name) = def {
                syntax.defs.insert(name.into(), index);
            }
            let bound = name_bound(statement);
            if let Some(name) = &bound {
                syntax.bindings.entry(name.clone()).or_default().push(index);
            }
            // Assigning anywhere in the statement can change a binding,
            // as can a guard that narrows any of the names it reads.
            for node in GreenRef::of(statement.syntax()).descendants() {
                if let Some(target) = node.assignment_target() {
                    syntax.changed.insert(target.into());
                }
            }
            let reads = names_read(statement.syntax());
            if matches!(
                statement,
                Stmt::Expr(_) | Stmt::Defer(_) | Stmt::Assignment(_)
            ) {
                syntax.changed.extend(reads.iter().cloned());
            }
            let place = crate::Place::new(file, statement.syntax());
            syntax.statements.push(SplitStatement {
                place,
                bound,
                reads,
            });
        }
        Some(syntax)
    }

    /// Check an individual statement with the same file context it would
    /// have among its siblings. Only the node of interest needs a syntax
    /// tree handle on this thread. Keep the general path for grouped
    /// imports and incomplete syntax that cannot be found by range.
    pub(crate) fn statement_guards(&mut self, unit: UnitId, index: usize) -> Vec<SlotAt> {
        use crate::block::Selection;

        let span = self.unit_span(unit);
        if let Some(syntax) = self.split_syntax(unit)
            && !syntax.grouped
        {
            let place = &syntax.statements[index].place;
            let file = place.file;
            if let Some(statement) = place.ptr.try_to_node(&self.root(file)).and_then(Stmt::cast) {
                let (at, fields) = syntax.file_ends[&file];
                let previous_end = index
                    .checked_sub(1)
                    .map(|i| &syntax.statements[i].place)
                    .filter(|previous| previous.file == file)
                    .map(|previous| previous.span().range.end());
                let selection = Selection::Single {
                    last: (at == index).then_some(fields),
                    previous_end,
                };
                return self.unit_block(&[(file, statement)], span, None, selection);
            }
        }
        let statements = self.unit_statements(unit);
        self.unit_block(&statements, span, None, Selection::At(index))
    }

    /// For checking statement `index` of unit `id` alone: each name it
    /// reads that an earlier statement of the unit binds, directly or
    /// through a definition of the unit it uses, with that statement's
    /// place. `None` if it cannot be checked alone: if the unit's
    /// statements are of a kind [`split_syntax`] cannot follow; if a name
    /// it reads is bound only after it, or is changed by any statement,
    /// which would make what it reads depend on where; if a definition of
    /// the unit it uses, which reads one, is declared after it; or if
    /// another statement binds the name it binds, which is reported where
    /// both are checked.
    ///
    /// [`split_syntax`]: Self::split_syntax
    pub(crate) fn statement_needs(
        &self,
        id: UnitId,
        index: usize,
    ) -> Option<Vec<(Arc<str>, usize)>> {
        let syntax = self.split_syntax(id)?;
        let statement = &syntax.statements[index];
        if let Some(name) = &statement.bound
            && syntax.bindings[name].len() > 1
        {
            return None;
        }
        // What it reads, and what the definitions of the unit it names
        // read, in turn.
        let mut reads = statement.reads.clone();
        let mut pending: Vec<Arc<str>> = reads.iter().cloned().collect();
        while let Some(name) = pending.pop() {
            if let Some(&at) = syntax.defs.get(&name) {
                let read = &syntax.statements[at].reads;
                if at > index && read.iter().any(|name| syntax.bindings.contains_key(name)) {
                    return None;
                }
                for name in read {
                    if reads.insert(name.clone()) {
                        pending.push(name.clone());
                    }
                }
            }
        }
        let mut needs = Vec::new();
        for name in reads {
            let Some(bindings) = syntax.bindings.get(&name) else {
                continue;
            };
            if syntax.changed.contains(&name) {
                return None;
            }
            let before = bindings.partition_point(|&at| at < index);
            let &at = bindings[..before].last()?;
            needs.push((name, at));
        }
        needs.sort_by_key(|(_, at)| *at);
        Some(needs)
    }

    /// The place among unit `id`'s statements of the one that binds `name`,
    /// if it is the only one and no statement changes it: what a field of a
    /// unit whose statements are answered one at a time is read from.
    pub(crate) fn binding_statement(&self, id: UnitId, name: &str) -> Option<usize> {
        let syntax = self.split_syntax(id)?;
        let &[at] = syntax.bindings.get(name)?.as_slice() else {
            return None;
        };
        (!syntax.changed.contains(name)).then_some(at)
    }

    /// Whether checking unit `id`'s statements in place may meet a unit
    /// being checked that they read, as when a directory a run's file
    /// reads reads a field of that file's: checked in place, reading a
    /// field of it not made yet is reported as used before its value is
    /// made, though no value may need itself, so they are taken from their
    /// answer instead, which the split path gives where they need each
    /// other: see [`UnitAnswer::Split`](crate::UnitAnswer::Split).
    fn meets_checking(&self, id: UnitId) -> bool {
        let Some(declared) = self._declared.as_ref() else {
            return false;
        };
        // What it can read a field of is a directory above it or one its
        // files import: if none is being checked, it reads none that is.
        if self.checking.is_empty() {
            return false;
        }
        let mut above = false;
        let mut at = self.modules.unit(id).parent;
        while let Some(unit) = at {
            above |= self.checking.contains(&unit);
            at = self.modules.unit(unit).parent;
        }
        let imported = !above
            && self.modules.unit(id).files.iter().any(|file| {
                self.file_imports
                    .get(&file.file)
                    .is_some_and(|units| self.checking.iter().any(|unit| units.contains(unit)))
            });
        if !above && !imported {
            return false;
        }
        // Through a definition its statements call, too, as `z = h()` meets
        // `b` when `h` reads `b.y`.
        declared
            .units_reached(id)
            .iter()
            .any(|unit| self.units[unit.index()].progress == Progress::Checking)
    }

    /// Notes that checking in place would have checked unit `unit`'s
    /// statements here, which a computation that answers for another
    /// unit's does not: the program checks them where it takes that
    /// answer, so that what it reports is the same.
    fn reach(&mut self, unit: UnitId) {
        if self.answering_unit.is_some()
            && self.units[unit.index()].progress == Progress::Unchecked
            && !self.reached.contains(&unit)
        {
            self.reached.push(unit);
        }
    }

    /// Unit `id`'s statements, each with the file it is in, in the order
    /// they are checked, found again in its files' trees.
    pub(crate) fn unit_statements(&self, id: UnitId) -> Vec<(FileId, Stmt)> {
        // Each of its files' statements, by its place among its files.
        let files: Vec<(FileId, Vec<Stmt>)> = self
            .modules
            .unit(id)
            .files
            .iter()
            .map(|file| {
                let statements = self.root(file.file).children().filter_map(Stmt::cast);
                (file.file, statements.collect())
            })
            .collect();
        self.units[id.index()]
            .declarations
            .order
            .iter()
            .map(|&(file, index)| {
                let (id, statements) = &files[file as usize];
                (*id, statements[index as usize].clone())
            })
            .collect()
    }

    /// Whether one of unit `id`'s top-level bindings binds `name`,
    /// publicly or privately: found from its statements' syntax the first
    /// time it is asked, and kept with what the program declares. Only a
    /// computation that answers for one definition asks it.
    pub(crate) fn unit_binds(&self, id: UnitId, name: &str) -> bool {
        self.units[id.index()]
            .bound
            .get_or_init(|| {
                self.unit_statements(id)
                    .iter()
                    .filter_map(|(_, statement)| name_bound(statement))
                    .collect()
            })
            .contains(name)
    }

    /// Where unit `id`'s object is shown: at its first file.
    pub(crate) fn unit_span(&self, id: UnitId) -> Span {
        self.modules
            .unit(id)
            .files
            .first()
            .map_or(self.prelude_span, |file| {
                Span::new(file.file, self.root(file.file).text_range())
            })
    }

    /// Makes unit `id`'s object, which must be checked, from its scope:
    /// the first time something needs it as a value.
    fn make_unit_object(&mut self, id: UnitId) {
        let suspended = self.suspend(id);
        let entered = self.enter_chain(id);
        let exports = self.units[id.index()].exports.clone();
        self.units[id.index()].making = true;
        self.resolve_exports(&exports);
        self.units[id.index()].making = false;
        let span = self.unit_span(id);
        let object = self.unit_object(span);
        let guards = self.units[id.index()].guards.clone();
        let object = self.guarded(object, &guards, span);
        let made = object.node.map(|node| (self.slot(node), object.ty));
        self.leave_chain(entered);
        self.resume(suspended);
        if self.trials.active() {
            self.trials.units.push(Logged::Made(id));
        }
        self.units[id.index()].object = Some(made);
    }

    /// Gives each of `exports`, the bindings an `export` made, the value of
    /// what it refers to, which its field holds.
    pub(crate) fn resolve_exports(&mut self, exports: &[BindingId]) {
        for &id in exports {
            let Some(imported) = self.imported.get(&id).cloned() else {
                continue;
            };
            let span = self.scopes.bindings[id.0].name_span;
            let typed = self.imported_value(imported, span);
            let slot = typed.node.map(|node| self.slot(node));
            let version = self.version(slot, typed.ty.clone(), span);
            let binding = &mut self.scopes.bindings[id.0];
            binding.current = version;
            binding.declared = typed.ty;
        }
    }

    /// The binding `name` refers to where checking is, and the position
    /// of its scope: as [`Scopes::lookup`](crate::block::Scopes::lookup)
    /// finds it, once any unit on the chain whose names it could be has
    /// been checked.
    pub(crate) fn lookup(&mut self, name: &str) -> Option<(crate::block::BindingId, usize)> {
        'search: loop {
            let found = self.scopes.lookup(name);
            for at in (0..self.unit_stack.len()).rev() {
                let position = CHAIN_START + at;
                if found.is_some_and(|(_, index)| index > position) {
                    break;
                }
                let unit = self.unit_stack[at];
                let state = &self.units[unit.index()];
                if state.progress != Progress::Unchecked {
                    continue;
                }
                let declared = self.scopes.scopes[position].names.contains_key(name);
                if !self.traits_ready && declared {
                    // A declaration's `typeof f()` can use the declared
                    // function without checking the entire unit while
                    // its types are still being resolved.
                    break;
                }
                if self.answering {
                    // A name the unit's scope declares already, a
                    // definition's, a type's or an import's, means what it
                    // is declared as, whatever its statements do. One its
                    // bindings bind, publicly or privately, only they make.
                    if declared {
                        // What another unit's `export` shares is given its
                        // value as that unit's object is made, which its
                        // progress decides.
                        if self.answering_unit.is_some()
                            && let Some(&binding) = self.scopes.scopes[position].names.get(name)
                            && self.imported.get(&binding).is_some()
                        {
                            self.unanswerable = true;
                            break;
                        }
                        self.reach(unit);
                        break;
                    }
                    if state.public.contains_key(name) || self.unit_binds(unit, name) {
                        self.check_unit(unit);
                        if self.split_units.contains(&unit) && !self.take_split_name(unit, name) {
                            self.unanswerable = true;
                        }
                        if self.unanswerable || self.stopped {
                            break;
                        }
                        continue 'search;
                    }
                    continue;
                }
                if state.public.contains_key(name) || declared {
                    self.check_unit(unit);
                    continue 'search;
                }
            }
            if let Some(unit) = self.answering_unit
                && let Some((binding, at)) = found
                && self.unit_at(at) == Some(unit)
                && self.checking_definition().is_some()
            {
                let info = &self.scopes.bindings[binding.0];
                self.unit_captures.push(UnitCapture {
                    file: self.file,
                    name: if &*info.name == name {
                        info.name.clone()
                    } else {
                        name.into()
                    },
                    binding,
                    // A forward reference can precede the statement
                    // that gives a definition its slot.
                    seq: info.def.is_none().then_some(info.current.seq),
                });
            }
            return self.host_prelude_lookup(name, found, true);
        }
    }

    /// A later declaration can hide a name in just one file. Assignment
    /// and spread can instead replace the value of the very same binding.
    /// In either case the program must check the statements in place.
    pub(crate) fn captures_still_visible(&self, scope: &Scope) -> bool {
        self.unit_captures.iter().all(|read| {
            self.scopes
                .in_scope_from(scope, &read.name, Some(read.file))
                == Some(read.binding)
                && scope.conflicting_spread(&read.name, read.binding).is_none()
                && read
                    .seq
                    .is_none_or(|seq| self.scopes.bindings[read.binding.0].current.seq == seq)
        })
    }

    /// `found`, what `name` refers to in the scopes, unless it is a
    /// built-in or the language's prelude's and the current file's host
    /// prelude declares it: a host's prelude is around the file's chain,
    /// inside the language's. If `check` is set, the prelude's unit is
    /// checked first, so that its fields are declared.
    pub(crate) fn host_prelude_lookup(
        &mut self,
        name: &str,
        found: Option<(BindingId, usize)>,
        check: bool,
    ) -> Option<(BindingId, usize)> {
        if found.is_some_and(|(_, index)| index >= CHAIN_START) {
            return found;
        }
        if let Some(prelude) = self.file_preludes.get(&self.file).copied()
            && let Some(id) = self.unit_binding(prelude, name, check)
        {
            return Some((id, CHAIN_START - 1));
        }
        found
    }

    /// Declares every unit's types, definitions and `impl`s, each in its
    /// own scope, then works out what each trait means: see the [module
    /// documentation](self).
    pub(crate) fn declare_units(&mut self) {
        let modules = self.modules.clone();
        let mut all_found = Vec::new();
        // Each unit's statements, found once in its files' trees for every
        // pass below.
        let mut all_statements: Vec<Vec<(FileId, Stmt)>> = Vec::new();
        for (_, unit) in modules.units() {
            let found = unit.declarations.clone().unwrap_or_else(|| {
                let files: Vec<(FileId, &Parse)> = unit
                    .files
                    .iter()
                    .map(|file| (file.file, &file.parse))
                    .collect();
                Arc::new(declarations(&files))
            });
            let public: HashMap<Arc<str>, Span> = found.public.iter().cloned().collect();
            let declared = public.keys().cloned().collect();
            let mut scope = Scope::default();
            scope.unit = true;
            // A directory's object holds every public declaration of its
            // files, whatever they declare.
            scope.object = unit.directory;
            // The prelude's declarations are made already, in its scope
            // around every chain and the builder's first fragment, and it
            // has no statements to check but its imports.
            let prelude = modules.prelude()
                == Some(UnitId(
                    u32::try_from(self.units.len()).expect("fewer than 2 ** 32 units"),
                ));
            self.units.push(UnitState {
                root: if prelude {
                    self.prelude_root
                } else {
                    self.builder.begin_fragment()
                },
                scope: Some(scope),
                progress: if prelude {
                    Progress::Checked
                } else {
                    Progress::Unchecked
                },
                object: None,
                making: false,
                public: Arc::new(public),
                declared: Arc::new(declared),
                bound: Arc::default(),
                declarations: found.clone(),
                kinded: false,
                guards: Vec::new(),
                exports: Vec::new(),
            });
            all_found.push(found);
            let id = UnitId(u32::try_from(self.units.len() - 1).expect("fewer than 2 ** 32 units"));
            if prelude {
                // Only its imports are bound here, and only its library's
                // files have any: the language's is not walked again.
                let imports = unit
                    .files
                    .iter()
                    .skip(1)
                    .flat_map(|file| {
                        file.parse
                            .root()
                            .statements()
                            .filter(|statement| matches!(statement, Stmt::Import(_)))
                            .map(|statement| (file.file, statement))
                            .collect::<Vec<_>>()
                    })
                    .collect();
                all_statements.push(imports);
                continue;
            }
            all_statements.push(self.unit_statements(id));
        }
        self.add_exported_names(&all_found, &all_statements);
        // Parents first, so that a unit's types can be declared in terms of
        // those of the directories above it.
        let mut ids: Vec<UnitId> = modules.units().map(|(id, _)| id).collect();
        ids.sort_by_key(|id| modules.chain(*id).len());
        let mut pending = Vec::new();
        for &id in ids.iter().filter(|id| modules.prelude() != Some(**id)) {
            let entered = self.enter_chain(id);
            let open = self.enter_fragment(id);
            self.file_scope = self.scopes.scopes.len() - 1;
            let (files, statements): (Vec<FileId>, Vec<Stmt>) =
                all_statements[id.index()].iter().cloned().unzip();
            let types = self.declare_type_names(&statements, Some(&files));
            self.units[id.index()].kinded = self.declare_definitions_in(&statements, Some(&files));
            pending.push((id, types));
            self.builder.reopen_only(open);
            self.leave_chain(entered);
        }
        // Top-level imports, once every unit's names are declared, so that
        // types can be declared in terms of what is imported.
        for &id in &ids {
            let entered = self.enter_chain(id);
            let open = self.enter_fragment(id);
            for (file, statement) in &all_statements[id.index()] {
                if let Stmt::Import(import) = statement {
                    self.switch_file(*file);
                    let bound = self.bind_import(import);
                    let span = self.span(import.syntax());
                    self.unit_imports.insert(span, bound);
                }
            }
            self.builder.reopen_only(open);
            self.leave_chain(entered);
        }
        for (id, types) in pending {
            let entered = self.enter_chain(id);
            let open = self.enter_fragment(id);
            self.file_scope = self.scopes.scopes.len() - 1;
            let (files, statements): (Vec<FileId>, Vec<Stmt>) =
                all_statements[id.index()].iter().cloned().unzip();
            self.declare_type_meanings(types);
            self.collect_impls_in(&statements, Some(&files));
            self.builder.reopen_only(open);
            self.leave_chain(entered);
        }
        self.found_statements = all_statements.into_iter().map(Some).collect();
        self.finish_traits();
    }

    /// Makes code be added to unit `id`'s fragment of the program, from its
    /// root body, returning the bodies open before, which
    /// [`reopen_only`](gcsl2_runtime::ir::ProgramBuilder::reopen_only)
    /// opens again.
    pub(crate) fn enter_fragment(&mut self, id: UnitId) -> Vec<gcsl2_runtime::ir::BodyId> {
        let root = self.units[id.index()].root;
        self.builder.open_only(vec![root])
    }

    /// Adds to each unit's public names those its `export`s share: given
    /// with every unit that has an `export`, or, if one is not, worked out
    /// for every unit at once, from `found`, what each declares. A unit
    /// with no `export` shares what it declares. See
    /// [`shared`](crate::shared). `statements` are each unit's.
    fn add_exported_names(
        &mut self,
        found: &[Arc<Declarations>],
        statements: &[Vec<(FileId, Stmt)>],
    ) {
        let modules = self.modules.clone();
        let given: Option<Vec<Option<Arc<Shared>>>> = modules
            .units()
            .map(|(id, unit)| match &unit.shared {
                Some(shared) => Some(Some(shared.clone())),
                None if !found[id.index()].exports => Some(None),
                None => None,
            })
            .collect();
        if let Some(given) = given {
            for (index, shared) in given.into_iter().enumerate() {
                if let Some(shared) = shared {
                    self.units[index].public = Arc::new(shared.public.iter().cloned().collect());
                }
            }
            return;
        }
        let exports: Vec<Vec<Export<UnitId>>> = modules
            .units()
            .map(|(id, _)| {
                statements[id.index()]
                    .iter()
                    .filter_map(|(file, statement)| match statement {
                        Stmt::Import(import) if import.is_export() => {
                            let target = import.path().and_then(|path| {
                                modules.target(Span::new(*file, path.syntax().text_range()))
                            });
                            let target =
                                target.map(|target| (target, modules.unit(target).directory));
                            Some(crate::shared::export_of(*file, import, target))
                        }
                        _ => None,
                    })
                    .collect()
            })
            .collect();
        let members: Vec<Member<'_, UnitId>> = modules
            .units()
            .map(|(id, _)| Member {
                key: id,
                declarations: &found[id.index()],
                exports: &exports[id.index()],
            })
            .collect();
        let shared = crate::shared::share(&members, &std::collections::BTreeMap::new());
        for (index, shared) in shared.into_iter().enumerate() {
            self.units[index].public = Arc::new(shared.public.iter().cloned().collect());
        }
    }

    /// Reports, for each unit checked, the names declared in it that are
    /// never used or never changed.
    pub(crate) fn finish_units(&mut self) {
        self.record_import_targets();
        for index in 0..self.units.len() {
            if self.units[index].progress != Progress::Checked {
                continue;
            }
            let scope = self.units[index]
                .scope
                .take()
                .expect("every unit's scope is kept once checking is done");
            self.scopes.scopes.push(scope);
            self.pop_scope();
        }
    }

    /// The scope of unit `id`, wherever it is kept.
    pub(crate) fn unit_scope(&self, id: UnitId) -> &Scope {
        match self.unit_stack.iter().position(|unit| *unit == id) {
            Some(at) => &self.scopes.scopes[CHAIN_START + at],
            None => self.units[id.index()]
                .scope
                .as_ref()
                .expect("a unit's scope is kept while it is not on the stack"),
        }
    }

    /// The name an import of `path`, which leads to `target`, binds when it
    /// has no `as`: the path's last segment, without the extension of a
    /// file that stands alone.
    pub(crate) fn bound_name(&self, path: &ImportPath, target: Option<UnitId>) -> Option<String> {
        let lone = target.is_some_and(|target| !self.modules.unit(target).directory);
        crate::shared::bound_name(path, lone)
    }

    /// Binds what `import` imports in the current scope: privately to its
    /// file, at a unit's top level, unless it is an `export`. Returns the
    /// bindings made.
    pub(crate) fn bind_import(&mut self, import: &Import) -> Vec<BindingId> {
        let private = !import.is_export();
        let Some(path) = import.path() else {
            return Vec::new();
        };
        let at = self.span(path.syntax());
        let target = self.modules.target(at);
        let mut bound = Vec::new();
        if !import.has_from() {
            let (name, span) = match import.alias() {
                Some(alias) => (alias.text(), self.span(alias.syntax())),
                None => (self.bound_name(&path, target), self.span(path.syntax())),
            };
            let Some(name) = name else {
                return bound;
            };
            // A dotted name is a part of a dotted declaration, which is
            // bound where it is written: see `crate::dotted`.
            if name.contains('.') {
                return bound;
            }
            let imported = target.map_or(Imported::Nothing(at), Imported::Unit);
            bound.push(self.bind_imported(name.into(), span, imported, private));
            return bound;
        }
        if let Some(star) = import.star() {
            let Some(target) = target else {
                return bound;
            };
            let span = Span::new(self.file, star.text_range());
            let own = self.unit_at(self.scopes.scopes.len() - 1);
            if import.is_export() && own == Some(target) {
                self.report(
                    Diagnostic::warning(
                        "this exports what its own directory shares, which it shares already",
                        self.span(path.syntax()),
                    )
                    .with_note("`export *` adds what another directory shares to this one's")
                    .with_help("remove it"),
                );
            }
            let mut names: Vec<Arc<str>> =
                self.units[target.index()].public.keys().cloned().collect();
            names.sort();
            for name in names {
                // The unit's own names hide those it imports this way.
                if own.is_some_and(|own| self.units[own.index()].declared.contains(&name)) {
                    continue;
                }
                let imported = Imported::Name(target, name.clone());
                bound.push(self.bind_imported(name, span, imported, private));
            }
            return bound;
        }
        for item in import.items() {
            if item.members().is_some() {
                self.not_built(item.syntax(), "imports of every member of an enum");
                continue;
            }
            let Some(name_node) = item.name() else {
                continue;
            };
            let Some(name) = name_node.text() else {
                continue;
            };
            // A definition of a kind is imported by its kinded key, and
            // keeps it: `import test@boots from lib` binds `test@boots`.
            if let Some(kind) = item.kind() {
                let Some(key) = item.key() else {
                    continue;
                };
                if let Some(alias) = item.alias() {
                    self.renamed_on_import(&item, &alias, "a definition of a kind");
                }
                let key: Arc<str> = key.into();
                let span = self.span(name_node.syntax());
                if self.recorder.is_some() {
                    self.note_kind_use(span, Some(kind));
                }
                let imported = target.map_or(Imported::Nothing(at), |target| {
                    Imported::Name(target, key.clone())
                });
                bound.push(self.bind_imported(key, span, imported, private));
                continue;
            }
            // A kind keeps its name, so that its definitions' keys are the
            // same wherever they are read. It is bound as written all the
            // same, so that nothing else is reported.
            if let (Some(alias), Some(target)) = (item.alias(), target)
                && let Some(found) = self.unit_binding(target, &name, false)
                && self.scopes.bindings[found.0]
                    .def
                    .is_some_and(|def| self.defs[def.0].form == crate::function::DefForm::Kind)
            {
                self.renamed_on_import(&item, &alias, "a kind");
            }
            let shown = item.alias().or_else(|| item.name()).expect("it has a name");
            let Some(bound_as) = shown.text() else {
                continue;
            };
            let span = self.span(shown.syntax());
            let imported = target.map_or(Imported::Nothing(at), |target| {
                Imported::Name(target, name.into())
            });
            bound.push(self.bind_imported(bound_as.into(), span, imported, private));
        }
        bound
    }

    /// Reports `alias`, the name `item` is imported as, for `what`, which
    /// keeps its name on import, with a fix that takes the alias away.
    fn renamed_on_import(
        &mut self,
        item: &gcsl2_syntax::ast::ImportItem,
        alias: &gcsl2_syntax::ast::Name,
        what: &str,
    ) {
        let at = self.span(alias.syntax());
        let start = item
            .name()
            .map_or(at.range.start(), |name| name.syntax().text_range().end());
        let removed = Span::new(self.file, TextRange::new(start, at.range.end()));
        self.report(
            Diagnostic::error(format!("{what} cannot be renamed on import"), at)
                .with_note("a definition of a kind is named by its kind's name and its own, which are the same wherever it is read")
                .with_suggestion("import it by its own name", removed, ""),
        );
    }

    /// Declares `name`, at `span`, as a binding an import made, which
    /// refers to `imported`.
    fn bind_imported(
        &mut self,
        name: Arc<str>,
        span: Span,
        imported: Imported,
        private: bool,
    ) -> BindingId {
        let id = BindingId(self.scopes.bindings.len());
        let current = self.version(None, crate::Ty::Error, span);
        self.scopes.bindings.push(BindingInfo {
            name: name.clone(),
            name_span: span,
            local: private,
            mut_range: None,
            written: None,
            declared: crate::Ty::Error,
            current,
            read: false,
            assigned: false,
            def: None,
            call_only: None,
            ty_binding: None,
            attached: None,
        });
        self.note_binding(id, false);
        self.imported.insert(id, imported);
        self.declare_name(name, id, private);
        id
    }

    /// The binding unit `id` declares publicly as `name`, following
    /// imports that bind other units' names; `None` if it declares none.
    /// If `check` is set, each unit is checked first, so that its fields
    /// are declared: a type, or a definition, is declared before then.
    pub(crate) fn unit_binding(
        &mut self,
        id: UnitId,
        name: &str,
        check: bool,
    ) -> Option<BindingId> {
        match self.unit_name(id, name, check)? {
            UnitName::Bound(id) => Some(id),
            UnitName::Pending { .. } => None,
        }
    }

    /// As `unit_binding`, retaining the place of a public statement
    /// whose binding is still pending when tooling records declarations.
    pub(crate) fn unit_name(&mut self, id: UnitId, name: &str, check: bool) -> Option<UnitName> {
        let mut unit = id;
        let mut name: Arc<str> = name.into();
        let mut followed = HashSet::new();
        loop {
            if check && self.answering {
                // As for a name read in a unit's chain: see `lookup`. A
                // name the unit does not share is not there either way.
                let state = &self.units[unit.index()];
                if state.progress == Progress::Unchecked
                    && state.public.contains_key(&name)
                    && !self.unit_scope(unit).names.contains_key(&name)
                {
                    self.check_unit(unit);
                    if self.split_units.contains(&unit) && !self.take_split_name(unit, &name) {
                        self.unanswerable = true;
                    }
                    if self.unanswerable || self.stopped {
                        return None;
                    }
                }
                self.reach(unit);
            } else if check
                && (self.traits_ready || !self.unit_scope(unit).names.contains_key(&name))
            {
                self.check_unit(unit);
            }
            let Some(&found) = self.unit_scope(unit).names.get(&name) else {
                let state = &self.units[unit.index()];
                if check || !state.declared.contains(&name) {
                    return None;
                }
                let span = *state.public.get(&name)?;
                return Some(UnitName::Pending { name, span });
            };
            match self.imported.get(&found) {
                Some(Imported::Name(next, next_name)) => {
                    // A chain may revisit a directory under another name.
                    // Only following the same binding again closes a cycle.
                    if !followed.insert(found) {
                        return None;
                    }
                    unit = *next;
                    name = next_name.clone();
                }
                _ => return Some(UnitName::Bound(found)),
            }
        }
    }

    /// A missing import is reported once per path, even when independent
    /// answers read different names from it or a trial is rolled back.
    pub(crate) fn missing_import(&mut self, path: Span) {
        if let Some(diagnostic) = self.modules.missing.get(&path) {
            self.diagnostics.record(
                diagnostic.clone(),
                self.checking_definition(),
                Some(crate::reports::Once::MissingImport(path)),
            );
        }
    }

    /// The value of `imported`, which an import binding refers to, read
    /// where its name is, at `span`.
    pub(crate) fn imported_value(&mut self, imported: Imported, span: Span) -> Typed {
        match imported {
            Imported::Nothing(path) => {
                self.missing_import(path);
                Typed::ERROR
            }
            Imported::Unit(unit) => self.unit_value(unit, span),
            Imported::Name(unit, name) => self.unit_member(unit, &name, span),
        }
    }

    /// Name `name` of unit `unit`, read where it is written, at `span`.
    ///
    /// A function the unit declares is kept to its own fields, as one named
    /// anywhere but as a field of its own block is
    /// ([`def_ref`](crate::Checker::def_ref)): so that put in
    /// another object, as an `export` of it puts it in the exporting
    /// unit's, it still reads the fields of the unit that declares it, not
    /// those of the object it is read through.
    pub(crate) fn unit_member(&mut self, unit: UnitId, name: &str, span: Span) -> Typed {
        match self.unit_binding(unit, name, true) {
            Some(target) => match self.imported.get(&target).cloned() {
                Some(imported) => self.imported_value(imported, span),
                None => self.read_binding(target, None, name, span),
            },
            None => {
                let shown = crate::expr::quoted(name);
                let state = &self.units[unit.index()];
                let diagnostic = match state.public.get(name) {
                    Some(declared) if state.progress == Progress::Checking => Diagnostic::error(
                        format!("{shown} is used before its value is made"),
                        span,
                    )
                    .with_label(*declared, format!("{shown} is declared here"))
                    .with_note("its directory is being checked, and the value of that declaration needs this one, directly or through others"),
                    _ => Diagnostic::error(
                        format!(
                            "`{}` declares no {shown}",
                            self.modules.unit(unit).name
                        ),
                        span,
                    )
                    .with_note("an import gives what a directory's own files declare publicly: not its submodules, nor what is declared with `let`"),
                };
                self.report(diagnostic);
                Typed::ERROR
            }
        }
    }

    /// Unit `unit`'s object, of its fields, read at `span`.
    pub(crate) fn unit_value(&mut self, unit: UnitId, span: Span) -> Typed {
        if self.units[unit.index()].making {
            // An `export` of it, or of a directory that exports it, would
            // make its object hold itself: a value that needs itself.
            self.report(
                Diagnostic::error(
                    format!(
                        "`{}` is used as a value while its object is being made",
                        self.modules.unit(unit).name
                    ),
                    span,
                )
                .with_note("a directory's object holds what its `export`s share, and this would make it hold itself, directly or through other directories"),
            );
            return Typed::ERROR;
        }
        self.check_unit(unit);
        if self.taken_units.contains(&unit) || self.split_units.contains(&unit) {
            // Its object is the program's to make: see `take_answer_here`.
            self.unanswerable = true;
            return Typed::ERROR;
        }
        if self.units[unit.index()].progress == Progress::Checked
            && self.units[unit.index()].object.is_none()
        {
            self.make_unit_object(unit);
        }
        let state = &self.units[unit.index()];
        match &state.object {
            Some(Some((slot, ty))) => {
                let (slot, ty) = (*slot, ty.clone());
                Typed::new(self.load(slot, span), ty)
            }
            // Made, and wrong, which was reported when it was made.
            Some(None) => Typed::ERROR,
            None if state.progress == Progress::Checking => {
                self.report(
                    Diagnostic::error(
                        format!(
                            "`{}` is used as a value while it is being checked",
                            self.modules.unit(unit).name
                        ),
                        span,
                    )
                    .with_note("a directory's object is made once its files are checked, and one of them needs this")
                    .with_help("read the name you need through it, as in `helpers.join`, which can be done while it is being checked"),
                );
                Typed::ERROR
            }
            None => Typed::ERROR,
        }
    }

    /// Makes each of `bound`, the bindings an `export` made, a field of the
    /// current block, holding what it refers to. At a unit's top level,
    /// `deferred` is set, and what each holds is found when the unit's
    /// object, or its file's value, is made: see [`UnitState::exports`].
    pub(crate) fn export_fields(&mut self, bound: &[BindingId], deferred: bool) {
        for &id in bound {
            if !self.imported.contains_key(&id) {
                continue;
            }
            self.scopes.bindings[id.0].read = true;
            let (name, span) = {
                let binding = &self.scopes.bindings[id.0];
                (binding.name.clone(), binding.name_span)
            };
            // A generic function is shared as a name, and the object does
            // not hold it: it can only be called, or given its types, and so
            // cannot be a value, as most kinds are.
            if self.exports_generic_function(id) {
                continue;
            }
            match self.unit_stack.last().copied().filter(|_| deferred) {
                Some(unit) => self.units[unit.index()].exports.push(id),
                None => self.resolve_exports(&[id]),
            }
            // A definition of a kind, named by its kinded key, is one of the
            // definitions the object holds. Its value, as any function of
            // another directory read through an import, is kept to the
            // fields of the directory that declares it, so a read through
            // this object does not bind it to this one.
            if name.contains('@') {
                self.add_definition(name, id, span);
            } else {
                self.add_field(name, id, span);
            }
        }
    }

    /// Whether `id`, a binding an import made, names a generic function of
    /// the unit it is imported from.
    fn exports_generic_function(&mut self, id: BindingId) -> bool {
        let Some(Imported::Name(unit, name)) = self.imported.get(&id).cloned() else {
            return false;
        };
        let Some(found) = self.unit_binding(unit, &name, false) else {
            return false;
        };
        self.scopes.bindings[found.0]
            .def
            .is_some_and(|def| self.def_syntax(def).type_params().is_some())
    }

    /// The unit a name used as an object refers to, if it is one an import
    /// bound: so that `helpers.join` reads `join` from it.
    pub(crate) fn imported_unit(&mut self, object: &Expr) -> Option<UnitId> {
        let Expr::Name(name) = object else {
            return None;
        };
        let (id, _) = self.lookup(&name.text()?)?;
        let unit = match self.imported.get(&id)? {
            Imported::Unit(unit) => *unit,
            _ => return None,
        };
        self.scopes.bindings[id.0].read = true;
        if self.recorder.is_some() {
            let span = self.span(name.syntax());
            self.note_occurrence(span, id, crate::facts::Access::Read);
        }
        Some(unit)
    }

    /// Where another file of a unit being checked declares `name`, which
    /// is not declared yet: its value is made after the code that reads
    /// it, because the two need each other.
    pub(crate) fn declared_later(&self, name: &str) -> Option<Span> {
        self.unit_stack.iter().rev().find_map(|unit| {
            let state = &self.units[unit.index()];
            let span = *state.public.get(name)?;
            (state.progress == Progress::Checking && span.file != self.file).then_some(span)
        })
    }

    /// A split unit can already have fields from statements taken before
    /// the trial. Keep that scope and the prefix of exports they supplied.
    /// The choice to split is a property of the answer and stays cached.
    fn begin_answer(&mut self, unit: UnitId, statement: Option<usize>) {
        let first = self.answering_unit != Some(unit) && self.taken_units.insert(unit);
        if self.trials.active() {
            let state = &self.units[unit.index()];
            self.trials.units.push(Logged::Taken {
                unit,
                scope: self.unit_scope(unit).clone(),
                root: state.root,
                exports: state.exports.len(),
                statement,
                first,
            });
        }
    }

    fn replace_binding(&mut self, id: BindingId, info: BindingInfo) {
        let previous = std::mem::replace(&mut self.scopes.bindings[id.0], info);
        if self.trials.active() {
            self.trials
                .units
                .push(Logged::Replaced(id, Box::new(previous)));
        }
    }

    fn mark_imported(&mut self, id: BindingId) {
        if self.taken_bindings.insert(id) && self.trials.active() {
            self.trials.units.push(Logged::Imported(id));
        }
    }

    pub(crate) fn external_global(&mut self) -> gcsl2_runtime::ir::GlobalId {
        let global = self.builder.external_global();
        if self.trials.active() {
            self.trials.units.push(Logged::External(global));
        }
        global
    }

    fn restore_scope(&mut self, id: UnitId, scope: Scope) {
        match self.unit_stack.iter().position(|unit| *unit == id) {
            Some(at) => self.scopes.scopes[CHAIN_START + at] = scope,
            None => self.units[id.index()].scope = Some(scope),
        }
    }

    /// Undoes the checking of units begun since the unit log was `len`
    /// long: they were checked on trial.
    pub(crate) fn restore_units(&mut self, len: usize) {
        while self.trials.units.len() > len {
            let (id, scope) = match self.trials.units.pop().expect("longer than `len`") {
                Logged::Made(id) => {
                    self.units[id.index()].object = None;
                    continue;
                }
                Logged::External(global) => {
                    self.linked.remove(&global);
                    self.linked_units.remove(&global);
                    self.linked_fields.remove(&global);
                    continue;
                }
                Logged::Imported(id) => {
                    self.taken_bindings.remove(&id);
                    continue;
                }
                Logged::Replaced(id, info) => {
                    self.scopes.bindings[id.0] = *info;
                    continue;
                }
                Logged::Taken {
                    unit,
                    scope,
                    root,
                    exports,
                    statement,
                    first,
                } => {
                    let state = &mut self.units[unit.index()];
                    state.root = root;
                    state.exports.truncate(exports);
                    if let Some(at) = statement {
                        self.split_taken.remove(&(unit, at));
                    } else {
                        state.progress = Progress::Unchecked;
                    }
                    if first {
                        self.taken_units.remove(&unit);
                    }
                    self.restore_scope(unit, scope);
                    continue;
                }
                Logged::Begun(id, scope) => (id, scope),
            };
            self.checking.retain(|unit| *unit != id);
            let state = &mut self.units[id.index()];
            state.progress = Progress::Unchecked;
            state.object = None;
            state.guards.clear();
            state.exports.clear();
            self.restore_scope(id, scope);
            if self.entry_in(id).is_some() {
                self.entry_value = None;
            }
        }
    }

    /// The diagnostic for `name`, declared at `span` and before at
    /// `first`: in two files of a directory, if they are different files.
    pub(crate) fn declared_twice(
        &self,
        what: &str,
        name: &str,
        span: Span,
        first: Span,
    ) -> Diagnostic {
        let shown = crate::expr::quoted(name);
        if span.file == first.file {
            Diagnostic::error(format!("{what} {shown} is declared twice"), span)
                .with_label(first, "first declared here")
        } else {
            Diagnostic::error(
                format!("{what} {shown} is declared in two files of this directory"),
                span,
            )
            .with_label(first, "also declared here")
            .with_note("the files of a directory share one scope, so each name can be declared in only one of them")
        }
    }
}
