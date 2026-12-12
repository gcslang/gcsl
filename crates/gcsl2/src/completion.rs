//! What can be written at a place in a file, for a tool's completion: see
//! [`Analysis::completions`].
//!
//! The core answers what a place means and what could be written there;
//! a tool filters what it gives by what has been typed, ranks it, and
//! decides what text to insert. The query reads the file's text again,
//! parsed, to tell what kind of place the offset is, since an analysis
//! holds no syntax, and answers from what checking recorded:
//!
//! - **Scopes:** each scope inside a file, by where its names can be
//!   used, with the names it declares and where each can be used from;
//!   each unit's names, with which are private to which file; the units
//!   each file's directory is inside, and imports, and the prelude's and
//!   built-in types' names. See [`gcsl2_check::facts::ScopeFact`].
//!
//! The parser keeps what is unfinished in the tree: an unclosed bracket
//! loses at most itself, and `obj.` with nothing after it is a field read
//! with no name. So the query answers in code being written, as far as
//! checking could make sense of the code around the place.

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::sync::Arc;

use gcsl2_check::facts::{
    Facts, MemberFact, MemberFrom, Receiver, ScopeAt, ScopeName, StringArguments, SymbolKey,
};
use gcsl2_diagnostics::{FileId, SourceMap, Span, TextRange, TextSize};
use gcsl2_syntax::{SyntaxKind, SyntaxNode, SyntaxToken};

use crate::analysis::{Analysis, Role, Signature, SymbolId, TypeText, last_by_key};

/// What can be written at a place: what [`Analysis::completions`] gives.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Completions {
    /// What kind of place it is.
    pub place: Place,
    /// The part of a name already typed at the offset, from the name's
    /// start to the offset, which may be empty: what a tool replaces. The
    /// candidates are not filtered by it. For a string argument it
    /// includes the opening quote. See [`Origin::StringArgument`] for
    /// how much of an existing string to replace.
    pub typed: Span,
    /// What could be written there, each once. Names are in the order a
    /// lookup would find them, nearest first.
    pub candidates: Vec<Candidate>,
}

/// What kind of place an offset is, for completion.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Place {
    /// After `value.` or `value?.`, whose span is `receiver`: the fields
    /// and methods of the value's type there, or what a directory shares.
    Member {
        /// The value before the dot.
        receiver: Span,
    },
    /// After a type's name and a dot, as in `Version.`, or a dot after a
    /// value that is a type: what a type allows, its `static fn`s and the
    /// methods called through it.
    TypeMember {
        /// The type before the dot.
        receiver: Span,
    },
    /// After `Enum::`: the enum's members visible there.
    EnumMember {
        /// The enum's name, before `::`.
        family: Span,
    },
    /// A name in an expression: every name visible there.
    Name,
    /// A property in scope after `#[`, or one an imported directory shares.
    Property,
    /// After the `@` of a kinded name. Each candidate gives just the
    /// definition's name, without the kind already written.
    Kinded,
    /// A name in a type: the types and type parameters visible there.
    TypeName,
    /// Inside a call's parentheses, where an argument can begin: the
    /// parameters not given yet, suggested string literals and every name
    /// visible there. Inside quotes only literal values are offered.
    Argument {
        /// The call.
        call: Span,
    },
    /// At the start of a statement of an object block that has to fit a
    /// known type: the type's fields the block has not written yet, and
    /// every name visible there.
    Field {
        /// The block.
        block: Span,
    },
    /// At the start of an arm of a `match`: the cases it has not handled.
    MatchArm {
        /// The `match`.
        expr: Span,
    },
    /// At the start of an arm of a `catch`: the errors its `try` can throw
    /// that no arm handles.
    CatchArm {
        /// The `try`.
        expr: Span,
    },
    /// In an `import` or `export`, after `import ` and before `from`: the
    /// names the directory it names shares.
    ImportName {
        /// The path after `from`.
        path: Span,
    },
    /// In the path of an `import` or `export`: the directories of the
    /// module.
    ImportPath,
    /// Inside the quoted provider of an `extern` declaration.
    ExternProvider,
    /// A place where nothing can be offered: in a comment, a string or a
    /// number, where a name is being declared, or after a dot on a value
    /// whose type is not known.
    Nothing,
}

/// Something that could be written at a place.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Candidate {
    /// What is written: a name, a keyword, a quoted string, or a type in a `match` case.
    pub name: Arc<str>,
    /// What it is, if it is a symbol, a field or a method.
    pub role: Option<Role>,
    /// Its type, in full and widened, if it is known: for a member, its
    /// type on the value at the place.
    pub ty: Option<TypeText>,
    /// For a callable, its signature.
    pub signature: Option<Signature>,
    /// Its documentation, if it has any.
    pub documentation: Option<String>,
    /// The symbol it is, if it is one, which the other queries of the
    /// analysis can be asked about: for a field, the first place it could
    /// have been written.
    pub symbol: Option<SymbolId>,
    /// For a field that could have been written in several places, the
    /// others.
    pub more: Vec<SymbolId>,
    /// Where it comes from, for ranking.
    pub origin: Origin,
    /// For a field that hides a method of the same name after a dot, the
    /// method as it is reached through a type, as in `Object.keys`, or its
    /// name alone when no type names it, for its detail.
    pub hides: Option<Arc<str>>,
}

/// Where a candidate comes from, in the terms that matter for ranking.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Origin {
    /// Declared in the innermost scope around the place: its block, or a
    /// definition's parameters, a loop's names or a `catch`'s.
    Block,
    /// Declared in a scope further out in the file.
    EnclosingBlock,
    /// Declared in the file's directory, by this file or another.
    Directory,
    /// Declared in a directory above the file's.
    DirectoryAbove,
    /// Made by an `import`.
    Imported,
    /// Declared by a prelude: the language's, or one a host gives files
    /// of an extension.
    Prelude,
    /// A built-in type.
    BuiltIn,
    /// A keyword that can start an expression.
    Keyword,
    /// A field of the value's type.
    Field,
    /// A definition of a kind held by an object.
    Definition,
    /// A method from the `impl` at `span`, which is written where the
    /// value's type or the method's trait is, unless `extension` is set.
    Method {
        /// The `impl`, from `impl` to its type.
        span: Span,
        /// Whether it is an extension's: written elsewhere, and found
        /// only where its directory is in scope.
        extension: bool,
    },
    /// A member of a trait the value's type is, or is bounded by.
    TraitMember,
    /// A method of the values of a type, read through the type, which
    /// takes the value first: from the `impl` at `span`, as for
    /// [`Method`](Self::Method), or `None` for a trait's member.
    ThroughType {
        /// The `impl`, from `impl` to its type, if it is an `impl`'s.
        span: Option<Span>,
        /// Whether it is an extension's.
        extension: bool,
    },
    /// A name a directory shares.
    Shared,
    /// A parameter of the call not given yet.
    Parameter,
    /// A string literal in the current parameter's type.
    StringArgument {
        /// The span to replace, including any existing quotes.
        replace: Span,
    },
    /// A field of the type the block has to fit, not written yet.
    ExpectedField,
    /// A case a `match` has not handled, or an error a `catch` has not.
    Case,
}

/// A name declared in a scope, as the analysis keeps it.
#[derive(Clone, PartialEq, Eq, Debug)]
struct Named {
    name: Arc<str>,
    symbol: SymbolId,
    /// Where it can be used from, in the file it is declared in.
    from: Option<TextSize>,
    /// In a unit's scope, the file it is private to.
    private: Option<FileId>,
}

/// A spelling can be ruled out before resolving shadowing. A role cannot:
/// for example, a local value may hide a type of the same name.
enum NameQuery<'a> {
    Expression,
    Type,
    Property,
    Exact(&'a str),
    Kind(&'a str),
    Enum { name: &'a str, prefix: &'a str },
}

impl NameQuery<'_> {
    fn matches(&self, spelling: &str) -> bool {
        match self {
            Self::Exact(name) => spelling == *name,
            Self::Kind(prefix) => spelling.starts_with(prefix),
            Self::Enum { name, prefix } => spelling == *name || spelling.starts_with(prefix),
            Self::Expression | Self::Type | Self::Property => !spelling.contains("::"),
        }
    }

    fn keeps(&self, analysis: &Analysis, symbol: SymbolId) -> bool {
        match self {
            Self::Type => analysis.names_type(symbol),
            Self::Property => analysis.symbol(analysis.definition(symbol)).role == Role::Property,
            _ => true,
        }
    }
}

/// A name in a completion list before copying its signature and docs.
type VisibleName = (Arc<str>, SymbolId, Origin);

/// A scope inside a file.
#[derive(Clone, PartialEq, Eq, Debug)]
struct BlockScope {
    /// Where its names can be used.
    range: TextRange,
    /// The innermost scope of the file around it, by its place in the
    /// file's list.
    parent: Option<usize>,
    names: Vec<Named>,
    /// For a definition's parameters' scope, what `this` is in it: see
    /// [`gcsl2_check::facts::ScopeFact::this`].
    this: Option<Option<SymbolId>>,
}

/// A unit's scope.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
struct UnitScope {
    /// How diagnostics name it.
    name: Arc<str>,
    is_directory: bool,
    parent: Option<u32>,
    imports: BTreeMap<FileId, Vec<u32>>,
    preludes: BTreeMap<FileId, u32>,
    directory: Option<SymbolId>,
    names: Vec<Named>,
}

/// What a `match` or a `catch` has not handled.
#[derive(Clone, PartialEq, Eq, Debug)]
struct Cases {
    cases: Vec<Case>,
    has_else: bool,
}

/// A case a `match` or a `catch` has not handled.
#[derive(Clone, PartialEq, Eq, Debug)]
struct Case {
    written: Arc<str>,
    ty: TypeText,
    symbol: Option<SymbolId>,
    open: bool,
}

/// The checker already shares a type's member list. Keep it intact:
/// copying and hashing every method signature on every edit is costly.
/// Only symbol numbers depend on this analysis. Most members have one
/// symbol or none, so store all the numbers in one flat list.
#[derive(PartialEq, Eq)]
struct MemberGroup {
    facts: Arc<[MemberFact]>,
    symbols: Vec<SymbolId>,
    ends: Vec<usize>,
}

impl MemberGroup {
    fn new(facts: Arc<[MemberFact]>, id: &dyn Fn(&SymbolKey) -> Option<SymbolId>) -> Self {
        let mut symbols = Vec::with_capacity(facts.len());
        let mut ends = Vec::with_capacity(facts.len());
        for fact in &*facts {
            let start = symbols.len();
            symbols.extend(fact.symbols.iter().filter_map(id));
            // In declaration order, with files in the request's order.
            symbols[start..].sort_unstable();
            ends.push(symbols.len());
        }
        Self {
            facts,
            symbols,
            ends,
        }
    }

    fn iter(&self) -> impl Iterator<Item = (&MemberFact, &[SymbolId])> {
        let mut start = 0;
        self.facts.iter().zip(&self.ends).map(move |(fact, &end)| {
            let symbols = &self.symbols[start..end];
            start = end;
            (fact, symbols)
        })
    }
}

/// A single list in the usual case. Wide receivers can share unchanged
/// groups, including the symbol numbers resolved for this analysis.
#[derive(Clone, PartialEq, Eq)]
enum Members {
    One(Arc<MemberGroup>),
    Groups(Arc<[Arc<MemberGroup>]>),
}

impl Members {
    fn iter(&self) -> impl Iterator<Item = (&MemberFact, &[SymbolId])> {
        let groups = match self {
            Members::One(group) => std::slice::from_ref(group),
            Members::Groups(groups) => &**groups,
        };
        groups.iter().flat_map(|group| group.iter())
    }
}

impl std::fmt::Debug for Members {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Show the resolved symbols, independent of the order of the
        // original keys (which depends on the session's file numbers).
        struct Resolved<'a>(&'a MemberFact, &'a [SymbolId]);
        impl std::fmt::Debug for Resolved<'_> {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.debug_struct("Member")
                    .field("name", &self.0.name)
                    .field("role", &self.0.role)
                    .field("symbols", &self.1)
                    .field("ty", &self.0.ty)
                    .field("signature", &self.0.signature)
                    .field("origin", &member_origin(self.0.from))
                    .field("hides", &self.0.hides)
                    .finish()
            }
        }
        f.debug_list()
            .entries(self.iter().map(|(fact, symbols)| Resolved(fact, symbols)))
            .finish()
    }
}

fn member_origin(from: MemberFrom) -> Origin {
    match from {
        MemberFrom::Field => Origin::Field,
        MemberFrom::Definition => Origin::Definition,
        MemberFrom::Method { span, extension } => Origin::Method { span, extension },
        MemberFrom::TraitMember => Origin::TraitMember,
        MemberFrom::ThroughType { span, extension } => Origin::ThroughType { span, extension },
    }
}

type Fields = Members;

/// What a value read with a dot has.
#[derive(Clone, PartialEq, Eq, Debug)]
enum Has {
    Members(Members),
    Unit(u32),
}

/// A value read with a dot.
#[derive(Clone, PartialEq, Eq, Debug)]
struct ReadWithDot {
    range: TextRange,
    of_type: bool,
    has: Has,
}

/// What an analysis keeps for completion: see the [module](self).
#[derive(Debug, Default)]
pub(crate) struct Tables {
    /// Each file's values read with a dot, in order of where they are.
    receivers: BTreeMap<FileId, Vec<ReadWithDot>>,
    /// Each file's scopes, in order of where they start, outer first.
    blocks: BTreeMap<FileId, Vec<BlockScope>>,
    /// Each unit's scope, by its number.
    units: BTreeMap<u32, UnitScope>,
    /// The unit of each file.
    unit_of: BTreeMap<FileId, u32>,
    prelude: Vec<Named>,
    builtins: Vec<Named>,
    /// Each file's object blocks that have to fit a known type, with the
    /// type's fields, in order of where they are.
    expected: BTreeMap<FileId, Vec<(TextRange, Fields)>>,
    /// What each file's `match`es and `catch`es have not handled, by
    /// where each `match` or `try` is, in order.
    cases: BTreeMap<FileId, Vec<(TextRange, Cases)>>,
    /// An enum member's identity depends on its family, even if two
    /// imported enums are spelled the same way.
    enum_families: BTreeMap<SymbolId, SymbolId>,
    /// Where each import path in each file leads, in order.
    targets: BTreeMap<FileId, Vec<(TextRange, u32)>>,
    /// Only calls with literal suggestions, sorted in call order.
    strings: BTreeMap<FileId, Vec<(TextRange, StringArguments)>>,
}

impl Tables {
    /// The merger visits each call once, ordered by start and end.
    pub(crate) fn record_strings(&mut self, call: Span, strings: StringArguments) {
        self.strings
            .entry(call.file)
            .or_default()
            .push((call.range, strings));
    }

    fn string_arguments(&self, call: Span, parameter: usize, replace: Span) -> Vec<Candidate> {
        let Some(calls) = self.strings.get(&call.file) else {
            return Vec::new();
        };
        let Ok(index) = calls
            .binary_search_by_key(&(call.range.start(), call.range.end()), |(range, _)| {
                (range.start(), range.end())
            })
        else {
            return Vec::new();
        };
        calls[index]
            .1
            .iter()
            .filter(|(param, _)| *param == parameter)
            .map(|(_, name)| Candidate {
                name: name.clone(),
                role: None,
                ty: None,
                signature: None,
                documentation: None,
                symbol: None,
                more: Vec::new(),
                origin: Origin::StringArgument { replace },
                hides: None,
            })
            .collect()
    }

    /// Read the facts in merge order, borrowing the checker's shared
    /// answers throughout. Only the resolved names are copied.
    pub(crate) fn new(all: &[&Facts], id: &dyn Fn(&SymbolKey) -> Option<SymbolId>) -> Self {
        let mut tables = Self::default();
        // A later fact about one place replaces an earlier one.
        // The table holds each list alive until all its uses are
        // resolved, so a different list cannot reuse the same address.
        let mut shared = HashMap::new();
        let mut list = |facts: &Arc<[MemberFact]>| {
            shared
                .entry(Arc::as_ptr(facts))
                .or_insert_with(|| Arc::new(MemberGroup::new(facts.clone(), id)))
                .clone()
        };
        for fact in all.iter().flat_map(|facts| &facts.expected) {
            tables
                .expected
                .entry(fact.block.file)
                .or_default()
                .push((fact.block.range, Members::One(list(&fact.fields))));
        }
        for (member, family) in all.iter().flat_map(|facts| &facts.enum_families) {
            if let (Some(member), Some(family)) = (id(member), id(family)) {
                tables.enum_families.insert(member, family);
            }
        }
        for fact in all.iter().flat_map(|facts| &facts.cases) {
            let cases = fact
                .cases
                .iter()
                .map(|case| Case {
                    written: case.written.clone(),
                    ty: case.ty.clone(),
                    symbol: case.symbol.as_ref().and_then(id),
                    open: case.open,
                })
                .collect();
            tables.cases.entry(fact.at.file).or_default().push((
                fact.at.range,
                Cases {
                    cases,
                    has_else: fact.has_else,
                },
            ));
        }
        for unit in all.iter().flat_map(|facts| &facts.units) {
            for (path, target) in &unit.targets {
                tables
                    .targets
                    .entry(path.file)
                    .or_default()
                    .push((path.range, *target));
            }
        }
        for found in tables.expected.values_mut() {
            last_by_key(found, |(range, _)| (range.start(), range.end()));
        }
        for found in tables.cases.values_mut() {
            last_by_key(found, |(range, _)| (range.start(), range.end()));
        }
        for found in tables.targets.values_mut() {
            found.sort_by_key(|(range, _)| (range.start(), range.end()));
            found.dedup();
        }
        // A later fact about one value replaces an earlier one.
        for fact in all.iter().flat_map(|facts| &facts.receivers) {
            let has = match &fact.receiver {
                Receiver::Unit(unit) => Has::Unit(*unit),
                Receiver::Members(members) => Has::Members(Members::One(list(members))),
                Receiver::Groups(groups) => {
                    Has::Members(Members::Groups(groups.iter().map(&mut list).collect()))
                }
            };
            tables
                .receivers
                .entry(fact.span.file)
                .or_default()
                .push(ReadWithDot {
                    range: fact.span.range,
                    of_type: fact.of_type,
                    has,
                });
        }
        drop(shared);
        for receivers in tables.receivers.values_mut() {
            last_by_key(receivers, |receiver| {
                (receiver.range.start(), receiver.range.end())
            });
        }
        let mut outer: HashMap<ScopeAt, Vec<_>> = HashMap::new();
        let resolved = |name: &ScopeName| {
            Some(Named {
                symbol: id(&name.symbol)?,
                name: name.name.clone(),
                from: name.from,
                private: name.private,
            })
        };
        for scope in all.iter().flat_map(|facts| &facts.scopes) {
            match scope.at {
                ScopeAt::Block(span) => {
                    tables
                        .blocks
                        .entry(span.file)
                        .or_default()
                        .push(BlockScope {
                            range: span.range,
                            parent: None,
                            names: scope.names.iter().filter_map(resolved).collect(),
                            this: scope.this.as_ref().map(|key| key.as_ref().and_then(id)),
                        });
                }
                at => outer.entry(at).or_default().extend(&scope.names),
            }
        }
        // Outer scopes combine names from several computations. As in
        // once_each, keep the first spelling and the earliest visibility.
        for (at, names) in outer {
            let mut seen = HashMap::with_capacity(names.len());
            let mut kept: Vec<Named> = Vec::with_capacity(names.len());
            for name in names.into_iter().filter_map(resolved) {
                let index = *seen.entry(name.symbol).or_insert(kept.len());
                if index == kept.len() {
                    kept.push(name);
                } else {
                    kept[index].from = kept[index].from.min(name.from);
                }
            }
            match at {
                ScopeAt::BuiltIn => tables.builtins = kept,
                ScopeAt::Prelude => tables.prelude = kept,
                ScopeAt::Unit(unit) => tables.units.entry(unit).or_default().names = kept,
                ScopeAt::Block(_) => {}
            }
        }
        for unit in all.iter().flat_map(|facts| &facts.units) {
            for file in &unit.files {
                tables.unit_of.insert(*file, unit.id);
            }
            let scope = tables.units.entry(unit.id).or_default();
            scope.name = unit.name.clone();
            scope.is_directory = unit.is_directory;
            scope.parent = unit.parent;
            scope.imports = unit.imports.iter().cloned().collect();
            scope.preludes = unit.preludes.iter().copied().collect();
            scope.directory = unit.directory.as_ref().and_then(id);
        }
        let mut open: Vec<usize> = Vec::new();
        for scopes in tables.blocks.values_mut() {
            // Stable sort: a scope checked again at the same place
            // replaces the earlier one, including its list of names.
            last_by_key(scopes, |scope| {
                (scope.range.start(), std::cmp::Reverse(scope.range.end()))
            });
            // Scopes nest: each is inside the last one still open that
            // holds it.
            open.clear();
            for index in 0..scopes.len() {
                let range = scopes[index].range;
                while let Some(&top) = open.last() {
                    if scopes[top].range.contains_range(range) {
                        break;
                    }
                    open.pop();
                }
                scopes[index].parent = open.last().copied();
                open.push(index);
            }
        }
        tables
    }

    /// The value read with a dot at exactly `range` in `file`, if one is.
    fn receiver(&self, file: FileId, range: TextRange) -> Option<&ReadWithDot> {
        let receivers = self.receivers.get(&file)?;
        let index = receivers
            .binary_search_by_key(&(range.start(), range.end()), |receiver| {
                (receiver.range.start(), receiver.range.end())
            })
            .ok()?;
        Some(&receivers[index])
    }

    /// The names unit `unit` shares: those its files declare publicly,
    /// and, if `members` is set, the members of enums it declares, which
    /// are written after their enum's name and `::`.
    fn shared(&self, unit: u32, members: bool) -> impl Iterator<Item = &Named> {
        self.units
            .get(&unit)
            .into_iter()
            .flat_map(|scope| scope.names.iter())
            .filter(move |named| {
                let member = named.name.contains("::") && !named.name.contains('@');
                named.private.is_none() && member == members
            })
    }

    /// The units the file `file` imports, in order of their numbers.
    fn imports_of(&self, file: FileId) -> Vec<u32> {
        self.unit_of
            .get(&file)
            .and_then(|unit| self.units.get(unit)?.imports.get(&file).cloned())
            .unwrap_or_default()
    }

    /// The unit whose directory is `symbol`, if one is.
    fn unit_of_directory(&self, symbol: SymbolId) -> Option<u32> {
        self.units
            .iter()
            .find(|(_, scope)| scope.directory == Some(symbol))
            .map(|(unit, _)| *unit)
    }

    /// The fields of the type the object block at exactly `range` in
    /// `file` has to fit, if it has to fit one.
    fn expected(&self, file: FileId, range: TextRange) -> Option<&Fields> {
        let found = self.expected.get(&file)?;
        let index = found
            .binary_search_by_key(&(range.start(), range.end()), |(at, _)| {
                (at.start(), at.end())
            })
            .ok()?;
        Some(&found[index].1)
    }

    /// What the `match`, or the `try` whose `catch` it is, at exactly
    /// `range` in `file`, has not handled.
    fn cases(&self, file: FileId, range: TextRange) -> Option<&Cases> {
        let found = self.cases.get(&file)?;
        let index = found
            .binary_search_by_key(&(range.start(), range.end()), |(at, _)| {
                (at.start(), at.end())
            })
            .ok()?;
        Some(&found[index].1)
    }

    /// The unit the import path at exactly `range` in `file` leads to, if
    /// it leads to one.
    fn target(&self, file: FileId, range: TextRange) -> Option<u32> {
        let found = self.targets.get(&file)?;
        let index = found
            .binary_search_by_key(&(range.start(), range.end()), |(at, _)| {
                (at.start(), at.end())
            })
            .ok()?;
        Some(found[index].1)
    }

    /// The directories of the module `file` is in that it could import,
    /// by their paths from the module's top, with their symbols: every
    /// directory loaded, but the top and the file's own.
    fn directories_beside(
        &self,
        file: FileId,
    ) -> impl Iterator<Item = (Arc<str>, Option<SymbolId>)> {
        let own = self.unit_of.get(&file).copied();
        let top_of = move |mut unit: u32| {
            let mut steps = 0;
            while let Some(parent) = self.units.get(&unit).and_then(|scope| scope.parent) {
                unit = parent;
                steps += 1;
                if steps > self.units.len() {
                    break;
                }
            }
            unit
        };
        let top = own.map(top_of);
        self.units
            .iter()
            .filter(move |(unit, scope)| {
                scope.is_directory
                    && scope.parent.is_some()
                    && Some(**unit) != own
                    && top.is_some()
                    && Some(top_of(**unit)) == top
            })
            .map(|(_, scope)| (scope.name.clone(), scope.directory))
    }

    /// The innermost scope of `file` whose names can be used at `offset`,
    /// by its place in the file's list.
    fn innermost(&self, file: FileId, offset: TextSize) -> Option<usize> {
        let scopes = self.blocks.get(&file)?;
        let after = scopes.partition_point(|scope| scope.range.start() <= offset);
        let mut at = after.checked_sub(1)?;
        // A scope that starts before the offset and does not hold it is
        // inside the one that does, if any does.
        loop {
            if scopes[at].range.contains_inclusive(offset) {
                return Some(at);
            }
            at = scopes[at].parent?;
        }
    }

    /// Every matching name visible at `offset`, nearest first, each once.
    fn visible<'a>(
        &'a self,
        analysis: &Analysis,
        file: FileId,
        offset: TextSize,
        query: NameQuery<'_>,
    ) -> Vec<VisibleName> {
        // Ordinary names always consider the prelude and built-ins. A
        // qualified lookup usually needs only a handful of matches.
        let ordinary = self.prelude.len() + self.builtins.len();
        let capacity = match query {
            NameQuery::Expression | NameQuery::Type | NameQuery::Property => ordinary,
            _ => 0,
        };
        let mut seen = HashSet::<&str>::with_capacity(capacity);
        let mut found = Vec::new();
        let mut add = |named: &'a Named, origin, found: &mut Vec<_>| {
            if seen.insert(&named.name) && query.keeps(analysis, named.symbol) {
                found.push((named.name.clone(), named.symbol, origin));
            }
        };
        let matching = |named: &&Named| query.matches(&named.name);
        // The scopes inside the file, innermost first.
        if let Some(scopes) = self.blocks.get(&file) {
            let mut at = self.innermost(file, offset);
            let mut origin = Origin::Block;
            // Whether the innermost definition around the offset has been
            // found, which decides what `this` is.
            let mut in_definition = false;
            while let Some(index) = at {
                let scope = &scopes[index];
                for named in latest(scope.names.iter().filter(matching), offset) {
                    add(named, origin, &mut found);
                }
                // `this`, in a definition called on an object, as a name
                // its parameters' scope declares: a keyword, which no other
                // name can be.
                if let Some(this) = scope.this
                    && !in_definition
                {
                    in_definition = true;
                    if let Some(symbol) = this
                        && query.matches("this")
                        && query.keeps(analysis, symbol)
                    {
                        found.push(("this".into(), symbol, origin));
                    }
                }
                origin = Origin::EnclosingBlock;
                at = scope.parent;
            }
        }
        // The file's directory: what this file declares privately and
        // imports, then what any of its files declares publicly.
        let unit = self.unit_of.get(&file).copied();
        if let Some(scope) = unit.and_then(|unit| self.units.get(&unit)) {
            let in_file = |named: &Named| {
                analysis
                    .symbol(named.symbol)
                    .declared
                    .first()
                    .is_none_or(|span| span.file == file)
            };
            let origin_of = |named: &Named| match analysis.symbol(named.symbol).role {
                Role::ImportedModule | Role::ImportedName => Origin::Imported,
                _ => Origin::Directory,
            };
            let private = scope
                .names
                .iter()
                .filter(|named| named.private == Some(file))
                .filter(matching);
            for named in latest(private, offset) {
                add(named, origin_of(named), &mut found);
            }
            for named in scope
                .names
                .iter()
                .filter(|named| named.private.is_none())
                .filter(matching)
                .filter(|named| !in_file(named) || named.from.is_none_or(|from| from < offset))
            {
                add(named, origin_of(named), &mut found);
            }
            // The directories above it, nearest first.
            let mut above = scope.parent;
            let mut steps = 0;
            while let Some(parent) = above.and_then(|unit| self.units.get(&unit)) {
                for named in parent
                    .names
                    .iter()
                    .filter(|named| named.private.is_none())
                    .filter(matching)
                {
                    add(named, Origin::DirectoryAbove, &mut found);
                }
                above = parent.parent;
                steps += 1;
                if steps > self.units.len() {
                    break;
                }
            }
            // A prelude a host gives the file.
            if let Some(prelude) = scope
                .preludes
                .get(&file)
                .and_then(|unit| self.units.get(unit))
            {
                for named in prelude
                    .names
                    .iter()
                    .filter(|named| named.private.is_none())
                    .filter(matching)
                {
                    add(named, Origin::Prelude, &mut found);
                }
            }
        }
        for named in self.prelude.iter().filter(matching) {
            add(named, Origin::Prelude, &mut found);
        }
        for named in self.builtins.iter().filter(matching) {
            add(named, Origin::BuiltIn, &mut found);
        }
        found
    }

    /// The first binding of one name, with the same shadowing as completion.
    fn lookup(
        &self,
        analysis: &Analysis,
        file: FileId,
        offset: TextSize,
        name: &str,
    ) -> Option<SymbolId> {
        self.visible(analysis, file, offset, NameQuery::Exact(name))
            .first()
            .map(|(_, symbol, _)| *symbol)
    }
}

#[cfg(test)]
impl Tables {
    /// These tables, as text, for
    /// [`Analysis::canonical`](crate::Analysis): everything in its order,
    /// except what is kept for each file, which is shown with files in
    /// the order `by_name` puts them in.
    pub(crate) fn canonical(&self, by_name: &dyn Fn(&mut Vec<FileId>)) -> String {
        fn per_file<T: std::fmt::Debug>(
            what: &str,
            map: &BTreeMap<FileId, T>,
            by_name: &dyn Fn(&mut Vec<FileId>),
        ) -> String {
            let mut files: Vec<FileId> = map.keys().copied().collect();
            by_name(&mut files);
            files
                .into_iter()
                .map(|file| format!("{what} {file:?} {:?}\n", map[&file]))
                .collect()
        }
        let mut text = per_file("blocks", &self.blocks, by_name);
        for (id, scope) in &self.units {
            text += &format!(
                "unit {id} {:?} {} in {:?}: {}{} {:?} {:?}\n",
                scope.name,
                scope.is_directory,
                scope.parent,
                per_file("imports", &scope.imports, by_name),
                per_file("preludes", &scope.preludes, by_name),
                scope.directory,
                scope.names
            );
        }
        text += &per_file("unit of", &self.unit_of, by_name);
        text += &format!("prelude {:?}\n", self.prelude);
        text += &format!("built-in {:?}\n", self.builtins);
        text += &per_file("receivers", &self.receivers, by_name);
        text += &per_file("expected", &self.expected, by_name);
        text += &per_file("cases", &self.cases, by_name);
        text += &format!("enum families {:?}\n", self.enum_families);
        text += &per_file("targets", &self.targets, by_name);
        text += &per_file("strings", &self.strings, by_name);
        text
    }
}

/// For each spelling visible here, keep its latest binding. Preserve the
/// order of the winners in the original scope, including when a later
/// entry wins a tie.
fn latest<'a>(
    names: impl Iterator<Item = &'a Named>,
    offset: TextSize,
) -> impl Iterator<Item = &'a Named> {
    let mut positions = HashMap::<&str, usize>::new();
    let mut visible: Vec<Option<&Named>> = Vec::new();
    for named in names {
        // At its statement's end the author is still writing the value.
        if named.from.is_some_and(|from| from >= offset) {
            continue;
        }
        let place = positions.entry(&named.name).or_insert(visible.len());
        if let Some(previous) = visible.get_mut(*place) {
            if previous.is_some_and(|other| other.from > named.from) {
                continue;
            }
            *previous = None;
            *place = visible.len();
        }
        visible.push(Some(named));
    }
    visible.into_iter().flatten()
}

impl Analysis {
    /// The property being written before its declaration exists, by
    /// the same scope and visibility rules as completion.
    pub(crate) fn property_at(
        &self,
        property: &gcsl2_check::facts::UnattachedProperty,
    ) -> Option<(SymbolId, Option<SymbolId>)> {
        let span = property.span;
        let lookup = |name: &str| {
            self.tables
                .lookup(self, span.file, span.range.start(), name)
        };
        let (symbol, directory) = match &property.directory {
            Some((_, name)) => {
                let dir = lookup(name)?;
                let unit = self.tables.unit_of_directory(self.definition(dir))?;
                let named = self
                    .tables
                    .shared(unit, false)
                    .find(|named| named.name == property.name.1)?;
                (named.symbol, Some(dir))
            }
            None => (lookup(&property.name.1)?, None),
        };
        (self.symbol(self.definition(symbol)).role == Role::Property).then_some((symbol, directory))
    }

    /// What could be written at `offset` in `file`, whose text is in
    /// `sources`, as the analysis was made from: what kind of place it is,
    /// the part of a name typed there, and the candidates, unfiltered.
    ///
    /// The file is parsed again, which costs as much as parsing it does;
    /// the rest looks only at what is recorded about the place. An editor
    /// that retains the parse can use [`Self::completions_with_parse`].
    pub fn completions(&self, sources: &SourceMap, file: FileId, offset: TextSize) -> Completions {
        let text = sources.file(file).text();
        let parse = gcsl2_syntax::parse(file, text);
        self.completions_with_parse(&parse, file, offset)
    }

    /// As [`Self::completions`], using a retained parse of exactly the
    /// text of `file` at the revision that produced this analysis. Only
    /// the syntax tree is used, so the parser's own file ID is immaterial.
    pub fn completions_with_parse(
        &self,
        parse: &gcsl2_syntax::Parse,
        file: FileId,
        offset: TextSize,
    ) -> Completions {
        self.completions_filtering_names(parse, file, offset, |_, _| true)
    }

    /// As [`Self::completions_with_parse`], allowing a tool to skip copying
    /// signatures and documentation for names it will discard. For visible
    /// names in expressions, types and property annotations, `keep` sees
    /// the typed range and each name in lookup order after shadowing.
    /// Other candidates, such as members, keywords and suggested argument
    /// values, are returned as usual.
    pub fn completions_filtering_names(
        &self,
        parse: &gcsl2_syntax::Parse,
        file: FileId,
        offset: TextSize,
        mut keep: impl FnMut(TextRange, &str) -> bool,
    ) -> Completions {
        let root = parse.syntax();
        let offset = offset.min(root.text_range().end());
        if let Some(typed) = extern_provider_at(&root, file, offset) {
            let candidates = ["builtin", "host"]
                .into_iter()
                .map(|name| Candidate {
                    name: name.into(),
                    role: None,
                    ty: None,
                    signature: None,
                    documentation: None,
                    symbol: None,
                    more: Vec::new(),
                    origin: Origin::Keyword,
                    hides: None,
                })
                .collect();
            return Completions {
                place: Place::ExternProvider,
                typed,
                candidates,
            };
        }
        if let Some(string) = self.quoted_argument(&root, file, offset) {
            return string;
        }
        let at = At::new(&root, file, offset);
        let empty = Completions {
            place: Place::Nothing,
            typed: at.typed,
            candidates: Vec::new(),
        };
        if at.inert {
            return empty;
        }
        if let Some(separator) = at.before.as_ref().and_then(kind_separator) {
            return self.after_kind(file, offset, &separator).unwrap_or(empty);
        }
        let found = match at.before.as_ref().map(SyntaxToken::kind) {
            Some(SyntaxKind::LBracket) if at.before.as_ref().is_some_and(property_open) => {
                let mut names = Vec::new();
                self.add_names(&mut names, at.typed, NameQuery::Property, &mut keep);
                Some((Place::Property, names))
            }
            Some(SyntaxKind::Dot | SyntaxKind::QuestionDot) => {
                let dot = at.before.as_ref().expect("matched above");
                let found = self.after_dot(file, offset, dot);
                // In `test@dev.` the parser leaves the trailing dot outside
                // the key until the next name is typed. A longer definition
                // takes precedence even when `test@dev` is itself callable.
                if dot.kind() == SyntaxKind::Dot
                    && dot.text_range().end() == offset
                    && let Some(last) = dot.prev_token().filter(|token| token.kind().is_name())
                    && let Some(separator) = path_separator(&last)
                    && let Some(keys) = self.after_kind(file, offset, &separator)
                    && (found.as_ref().is_none_or(|(_, members)| members.is_empty())
                        || has_longer_key(&separator, &keys.candidates))
                {
                    return keys;
                }
                found
            }
            Some(SyntaxKind::ColonColon) => {
                let colons = at.before.as_ref().expect("matched above");
                self.after_colons(file, offset, colons)
            }
            _ => self.place_at(&root, &at, file, offset, &mut keep),
        };
        let Some((place, candidates)) = found else {
            return empty;
        };
        Completions {
            place,
            typed: at.typed,
            candidates,
        }
    }

    /// Only definitions of this kind can be named after `@`. An import
    /// and an object look in their own namespaces, even when the current
    /// scope contains other definitions of a kind with the same name.
    fn after_kind(&self, file: FileId, offset: TextSize, at: &SyntaxToken) -> Option<Completions> {
        let parent = at.parent()?;
        let last = at.prev_token().filter(|token| token.kind().is_name())?;
        let kind = gcsl2_syntax::name::text(last.kind(), last.text()).ok()?;
        let prefix = if let Some(sep) = last
            .prev_token()
            .filter(|t| t.kind() == SyntaxKind::ColonColon)
        {
            let family = sep.prev_token().filter(|t| t.kind().is_name())?;
            let family = gcsl2_syntax::name::text(family.kind(), family.text()).ok()?;
            format!("{family}::{kind}@")
        } else {
            format!("{kind}@")
        };
        let shared = |unit| {
            self.tables
                .shared(unit, false)
                .filter_map(|named| {
                    let name = named.name.strip_prefix(&prefix)?;
                    Some(self.candidate(name.into(), named.symbol, Origin::Shared))
                })
                .collect::<Vec<_>>()
        };
        let candidates = match parent.kind() {
            SyntaxKind::KindedField => {
                let object = parent.children().next()?;
                let read = self.tables.receiver(file, object.text_range())?;
                match &read.has {
                    Has::Unit(unit) => shared(*unit),
                    Has::Members(members) => members
                        .iter()
                        .filter_map(|(member, symbols)| {
                            let name = member.name.strip_prefix(&prefix)?;
                            let mut candidate = self.member_candidate(member, symbols);
                            candidate.name = name.into();
                            Some(candidate)
                        })
                        .collect(),
                }
            }
            SyntaxKind::ImportItem => {
                let import = parent
                    .ancestors()
                    .find(|node| node.kind() == SyntaxKind::Import)?;
                let path = import
                    .children()
                    .find(|node| node.kind() == SyntaxKind::ImportPath)?;
                shared(self.tables.target(file, path.text_range())?)
            }
            SyntaxKind::KindedName => self
                .tables
                .visible(self, file, offset, NameQuery::Kind(&prefix))
                .into_iter()
                .filter_map(|(key, symbol, origin)| {
                    let name = key.strip_prefix(&prefix)?;
                    Some(self.candidate(name.into(), symbol, origin))
                })
                .collect(),
            _ => return None,
        };
        Some(Completions {
            place: Place::Kinded,
            typed: Span::new(file, TextRange::new(at.text_range().end(), offset)),
            candidates,
        })
    }

    /// Only a direct argument is replaceable. A quote in a nested
    /// expression, tagged string or interpolation must preserve that code.
    fn quoted_argument(
        &self,
        root: &SyntaxNode,
        file: FileId,
        offset: TextSize,
    ) -> Option<Completions> {
        let token = token_at(root, offset)?;
        if !matches!(
            token.kind(),
            SyntaxKind::StringOpen | SyntaxKind::StringContent
        ) {
            return None;
        }
        let string = plain_string_argument(&token)?;
        let found = self.call_at(file, offset)?;
        let range = string.text_range();
        let typed = Span::new(file, TextRange::new(range.start(), offset));
        // When the closing quote is missing, the lexer may have consumed
        // the rest of the line. Preserve anything after the cursor.
        let replace = if string.last_token()?.kind() == SyntaxKind::StringClose {
            Span::new(file, range)
        } else {
            typed
        };
        let candidates = self
            .tables
            .string_arguments(found.call.span, found.parameter?, replace);
        (!candidates.is_empty()).then_some(Completions {
            place: Place::Argument {
                call: found.call.span,
            },
            typed,
            candidates,
        })
    }

    /// What can be written at `offset` in `file`, whose tree is `root`,
    /// where no dot or `::` comes just before: `None` if nothing can.
    fn place_at(
        &self,
        root: &SyntaxNode,
        at: &At,
        file: FileId,
        offset: TextSize,
        keep: &mut dyn FnMut(TextRange, &str) -> bool,
    ) -> Option<(Place, Vec<Candidate>)> {
        let anchor = match &at.name {
            Some(name) => name.parent()?,
            None => token_at(root, offset)
                .and_then(|token| token.parent())
                .unwrap_or_else(|| root.clone()),
        };
        if let Some(import) = anchor
            .ancestors()
            .find(|node| node.kind() == SyntaxKind::Import)
        {
            return self.in_import(file, offset, &import);
        }
        if let Some(arms) = arm_start(at, &anchor) {
            return Some(self.unhandled(file, offset, &arms));
        }
        // A name being declared is new, unless it is a parameter's, given
        // by name, or a field of a block that has to fit a type.
        let declaring = at
            .name
            .as_ref()
            .and_then(|name| name.parent())
            .is_some_and(|parent| parent.kind() == SyntaxKind::Name);
        if !declaring && in_type(&anchor, offset) {
            let mut names = Vec::new();
            self.add_names(&mut names, at.typed, NameQuery::Type, keep);
            return Some((Place::TypeName, names));
        }
        if let Some(found) = self.argument_at(file, offset, at, keep) {
            return Some(found);
        }
        if let Some(block) = statement_start(at, &anchor) {
            let span = Span::new(file, block.text_range());
            if let Some(fields) = self.tables.expected(file, block.text_range()) {
                let written = written_fields(&block, at.name.as_ref());
                let mut candidates: Vec<Candidate> = fields
                    .iter()
                    .filter(|(field, _)| !written.contains(&field.name))
                    .map(|(field, symbols)| {
                        let mut candidate = self.member_candidate(field, symbols);
                        candidate.origin = Origin::ExpectedField;
                        candidate
                    })
                    .collect();
                if !declaring {
                    self.add_names(&mut candidates, at.typed, NameQuery::Expression, keep);
                }
                return Some((Place::Field { block: span }, candidates));
            }
        }
        if declaring {
            return None;
        }
        let mut candidates = Vec::new();
        self.add_names(&mut candidates, at.typed, NameQuery::Expression, keep);
        Some((Place::Name, candidates))
    }

    /// Select visible names before copying their details. Filtering out a
    /// binding must not make a hidden keyword visible.
    fn add_names(
        &self,
        candidates: &mut Vec<Candidate>,
        typed: Span,
        query: NameQuery<'_>,
        keep: &mut dyn FnMut(TextRange, &str) -> bool,
    ) {
        let expression = matches!(query, NameQuery::Expression);
        let mut names = self
            .tables
            .visible(self, typed.file, typed.range.end(), query);
        let keywords = ["abort", "throw"].map(|word| {
            let visible = expression
                && !names.iter().any(|(name, _, _)| name.as_ref() == word)
                && !candidates
                    .iter()
                    .any(|candidate| candidate.name.as_ref() == word);
            (word, visible)
        });
        names.retain(|(name, _, _)| keep(typed.range, name));
        candidates.reserve(names.len() + if expression { 2 } else { 0 });
        candidates.extend(
            names
                .into_iter()
                .map(|(name, symbol, origin)| self.candidate(name, symbol, origin)),
        );
        for (name, visible) in keywords {
            if visible {
                candidates.push(Candidate {
                    name: name.into(),
                    role: None,
                    ty: None,
                    signature: None,
                    documentation: None,
                    symbol: None,
                    more: Vec::new(),
                    origin: Origin::Keyword,
                    hides: None,
                });
            }
        }
    }

    /// Whether `symbol` names a type, or can lead to one, as a directory's
    /// name can in `util.Version`.
    fn names_type(&self, symbol: SymbolId) -> bool {
        let is_type = |role: Role| {
            matches!(
                role,
                Role::Type
                    | Role::TypeParameter
                    | Role::Enum
                    | Role::Trait
                    | Role::BuiltIn
                    | Role::ImportedModule
                    | Role::Directory
            )
        };
        match self.symbol(symbol).role {
            Role::ImportedName => is_type(self.symbol(self.definition(symbol)).role),
            role => is_type(role),
        }
    }

    /// The parameters that can be given at `offset` in `file`, inside a
    /// call's parentheses where an argument can begin, with every name
    /// visible there unless a parameter's name is being written: `None`
    /// if no argument begins there.
    fn argument_at(
        &self,
        file: FileId,
        offset: TextSize,
        at: &At,
        keep: &mut dyn FnMut(TextRange, &str) -> bool,
    ) -> Option<(Place, Vec<Candidate>)> {
        let before = at.before.as_ref()?;
        if before.kind() == SyntaxKind::Eq && before.parent()?.kind() == SyntaxKind::NamedArg {
            // In an unfinished call, the argument ends at the equals
            // sign, before the whitespace where the cursor may be.
            let found = self.call_at(file, before.text_range().end())?;
            let mut candidates = self.tables.string_arguments(
                found.call.span,
                found.parameter?,
                at.argument_edit()?,
            );
            if candidates.is_empty() {
                return None;
            }
            self.add_names(&mut candidates, at.typed, NameQuery::Expression, keep);
            return Some((
                Place::Argument {
                    call: found.call.span,
                },
                candidates,
            ));
        }
        if !matches!(before.kind(), SyntaxKind::LParen | SyntaxKind::Comma)
            || before.parent()?.kind() != SyntaxKind::ArgList
        {
            return None;
        }
        // A name being written is an argument's value, by position, or the
        // name of one given by name.
        let named = match &at.name {
            None => false,
            Some(name) => {
                let parent = name.parent()?;
                let grand = parent.parent()?;
                match (parent.kind(), grand.kind()) {
                    (SyntaxKind::NameRef, SyntaxKind::ArgList) => false,
                    (SyntaxKind::Name, SyntaxKind::NamedArg) => true,
                    _ => return None,
                }
            }
        };
        let found = self.call_at(file, offset)?;
        let call = found.call;
        let mut given = vec![false; call.signature.params.len()];
        for argument in &call.arguments {
            if argument.span.range.contains_inclusive(offset) {
                continue;
            }
            for index in &argument.parameters {
                if let Some(given) = given.get_mut(*index) {
                    *given = true;
                }
            }
        }
        let mut candidates: Vec<Candidate> = call
            .signature
            .params
            .iter()
            .zip(&given)
            .filter(|(param, given)| !**given && !param.rest)
            .filter_map(|(param, _)| {
                Some(Candidate {
                    name: param.name.clone()?,
                    role: Some(Role::Parameter),
                    ty: Some(param.ty.clone()),
                    signature: None,
                    documentation: None,
                    symbol: None,
                    more: Vec::new(),
                    origin: Origin::Parameter,
                    hides: None,
                })
            })
            .collect();
        if !named {
            if let Some(parameter) = found.parameter
                && let Some(replace) = at.argument_edit()
            {
                candidates.extend(self.tables.string_arguments(call.span, parameter, replace));
            }
            self.add_names(&mut candidates, at.typed, NameQuery::Expression, keep);
        }
        Some((Place::Argument { call: call.span }, candidates))
    }

    /// The members of the enum named before `colons`, a `::` at `offset`
    /// in `file`, visible there: `None` if it names no enum known there.
    fn after_colons(
        &self,
        file: FileId,
        offset: TextSize,
        colons: &SyntaxToken,
    ) -> Option<(Place, Vec<Candidate>)> {
        let family = std::iter::successors(colons.prev_sibling_or_token(), |element| {
            element.prev_sibling_or_token()
        })
        .find_map(|element| element.into_node())
        .filter(|node| node.kind() == SyntaxKind::NameRef)?;
        let name = family.text().to_string();
        let name = name.trim_matches('`');
        let span = Span::new(file, family.text_range());
        if let Some(dot) = family
            .first_token()?
            .prev_token()
            .filter(|token| token.kind() == SyntaxKind::Dot)
        {
            // A qualified type reads the whole member name from that
            // directory. An unrelated local enum may have the same name.
            let unit = self.type_directory(file, offset, &dot)?;
            let prefix = format!("{name}::");
            let candidates = self
                .tables
                .shared(unit, true)
                .filter(|named| self.symbol(named.symbol).role == Role::EnumMember)
                .filter_map(|named| {
                    let member = named.name.strip_prefix(&prefix)?;
                    Some(self.candidate(member.into(), named.symbol, Origin::Shared))
                })
                .collect();
            return Some((Place::EnumMember { family: span }, candidates));
        }
        let members = self
            .members_named(file, offset, name, None)?
            .into_iter()
            .map(|(name, symbol, origin)| self.candidate(name, symbol, origin))
            .collect();
        Some((Place::EnumMember { family: span }, members))
    }

    /// Resolve an unqualified family and its members just as a type
    /// reference would. A match arm additionally requires a particular enum.
    fn members_named(
        &self,
        file: FileId,
        offset: TextSize,
        name: &str,
        expected: Option<SymbolId>,
    ) -> Option<Vec<VisibleName>> {
        let prefix = format!("{name}::");
        let visible = self.tables.visible(
            self,
            file,
            offset,
            NameQuery::Enum {
                name,
                prefix: &prefix,
            },
        );
        let enum_symbol = visible
            .iter()
            .find(|(found, ..)| **found == *name)
            .map(|(_, symbol, _)| self.definition(*symbol))
            .filter(|symbol| self.symbol(*symbol).role == Role::Enum)
            .filter(|symbol| expected.is_none_or(|wanted| *symbol == wanted))?;
        let mut seen: HashSet<Arc<str>> = HashSet::new();
        let mut candidates = Vec::new();
        let mut add = |written: &Arc<str>, symbol: SymbolId, origin: Origin| {
            let Some(member) = written.strip_prefix(&prefix) else {
                return;
            };
            if self.tables.enum_families.get(&symbol) != Some(&enum_symbol) {
                return;
            }
            let member: Arc<str> = member.into();
            if seen.insert(member.clone()) {
                candidates.push((member, symbol, origin));
            }
        };
        for (written, symbol, origin) in &visible {
            add(written, *symbol, *origin);
        }
        // A member declared in the enum's directory, or in a directory the
        // file imports, though no scope around the place declares it.
        let home = self
            .symbol(enum_symbol)
            .declared
            .first()
            .and_then(|span| self.tables.unit_of.get(&span.file).copied());
        let imported = self.tables.imports_of(file);
        for (unit, origin) in home
            .map(|unit| (unit, Origin::Directory))
            .into_iter()
            .chain(imported.into_iter().map(|unit| (unit, Origin::Imported)))
        {
            for named in self.tables.shared(unit, true) {
                add(&named.name, named.symbol, origin);
            }
        }
        Some(candidates)
    }

    /// The cases the `match`, or the `catch`, `arms` has not handled, at
    /// `offset` in `file`.
    fn unhandled(
        &self,
        file: FileId,
        offset: TextSize,
        arms: &SyntaxNode,
    ) -> (Place, Vec<Candidate>) {
        // A `catch`'s are by its `try`.
        let at = match arms.kind() {
            SyntaxKind::CatchClause => arms.parent().unwrap_or_else(|| arms.clone()),
            _ => arms.clone(),
        };
        let span = Span::new(file, at.text_range());
        let place = match arms.kind() {
            SyntaxKind::CatchClause => Place::CatchArm { expr: span },
            _ => Place::MatchArm { expr: span },
        };
        let Some(cases) = self.tables.cases(file, at.text_range()) else {
            return (place, Vec::new());
        };
        let open = cases.cases.iter().any(|case| case.open);
        let written = if open {
            written_members(self, file, arms)
        } else {
            HashSet::new()
        };
        let mut candidates: Vec<Candidate> = Vec::new();
        let mut closed = HashMap::new();
        for case in &cases.cases {
            if case.open {
                // An open enum: its members, then `else`.
                let Some(symbol) = case.symbol else {
                    continue;
                };
                candidates.extend(
                    self.enum_cases(file, offset, symbol)
                        .into_iter()
                        .filter(|(symbol, _)| !written.contains(symbol))
                        .map(|(symbol, name)| self.candidate(name, symbol, Origin::Case)),
                );
                continue;
            }
            let symbol = case.symbol;
            let known = symbol.map(|symbol| self.symbol(symbol));
            // A closed union of declared members uses the same spellings
            // as its family. Resolve them once per enum, in case order.
            let name = if let Some(id) = symbol
                && let Some(&family) = self.tables.enum_families.get(&id)
            {
                let names = closed.entry(family).or_insert_with(|| {
                    self.enum_cases(file, offset, family)
                        .into_iter()
                        .collect::<HashMap<_, _>>()
                });
                let Some(name) = names.get(&id) else {
                    continue;
                };
                name.clone()
            } else {
                case.written.clone()
            };
            candidates.push(Candidate {
                name,
                role: known.map(|known| known.role),
                ty: Some(case.ty.clone()),
                signature: None,
                documentation: known.and_then(|known| known.documentation.clone()),
                symbol,
                more: Vec::new(),
                origin: Origin::Case,
                hides: None,
            });
        }
        if open && !cases.has_else {
            candidates.push(Candidate {
                name: "else".into(),
                role: None,
                ty: None,
                signature: None,
                documentation: None,
                symbol: None,
                more: Vec::new(),
                origin: Origin::Case,
                hides: None,
            });
        }
        (place, candidates)
    }

    /// The enum's members as patterns. Prefer an unqualified name when
    /// it resolves to this enum. Otherwise use a visible directory path.
    fn enum_cases(
        &self,
        file: FileId,
        offset: TextSize,
        family: SymbolId,
    ) -> Vec<(SymbolId, Arc<str>)> {
        use gcsl2_syntax::name::display;

        let name = &self.symbol(family).name;
        let shown = display(name);
        if let Some(members) = self.members_named(file, offset, name, Some(family)) {
            return members
                .into_iter()
                .map(|(name, symbol, _)| (symbol, format!("{shown}::{}", display(&name)).into()))
                .collect();
        }

        // An import can name the directory by an alias and the directory
        // can itself export others. Visit each unit once, in order of
        // shortest path first, including when re-exports form a cycle.
        let mut directories: HashMap<_, _> = self
            .tables
            .units
            .iter()
            .filter_map(|(&unit, scope)| Some((scope.directory?, unit)))
            .collect();
        let mut queue = VecDeque::new();
        for (alias, symbol, _) in self.tables.visible(self, file, offset, NameQuery::Type) {
            if let Some(unit) = directories.remove(&self.definition(symbol)) {
                queue.push_back((unit, display(&alias).into_owned()));
            }
        }
        let mut members = Vec::new();
        let mut seen = HashSet::new();
        let prefix = format!("{name}::");
        while let Some((unit, path)) = queue.pop_front() {
            for named in self.tables.shared(unit, true) {
                let Some(part) = named.name.strip_prefix(&prefix) else {
                    continue;
                };
                let symbol = self.definition(named.symbol);
                if self.tables.enum_families.get(&symbol) == Some(&family) && seen.insert(symbol) {
                    let pattern = format!("{path}.{shown}::{}", display(part));
                    members.push((symbol, pattern.into()));
                }
            }
            if !directories.is_empty() {
                for named in self.tables.shared(unit, false) {
                    if let Some(next) = directories.remove(&self.definition(named.symbol)) {
                        queue.push_back((next, format!("{path}.{}", display(&named.name))));
                    }
                }
            }
        }
        members
    }

    /// What can be written at `offset` in `file`, in `import`, an `import`
    /// or `export`: the names its directory shares, before `from`, and the
    /// directories of the module, in its path.
    fn in_import(
        &self,
        file: FileId,
        offset: TextSize,
        import: &SyntaxNode,
    ) -> Option<(Place, Vec<Candidate>)> {
        let from = import
            .children_with_tokens()
            .find(|element| {
                element
                    .as_token()
                    .is_some_and(|token| token.text() == "from")
            })
            .map(|element| element.text_range().start());
        let path = import
            .children()
            .find(|node| node.kind() == SyntaxKind::ImportPath);
        match (from, &path) {
            (Some(from), Some(path)) if offset <= from => {
                let span = Span::new(file, path.text_range());
                let unit = self.tables.target(file, path.text_range());
                let candidates = unit
                    .into_iter()
                    .flat_map(|unit| self.tables.shared(unit, false))
                    .map(|named| self.candidate(named.name.clone(), named.symbol, Origin::Shared))
                    .collect();
                Some((Place::ImportName { path: span }, candidates))
            }
            _ => {
                let candidates = self
                    .tables
                    .directories_beside(file)
                    .map(|(name, symbol)| Candidate {
                        name,
                        role: Some(Role::Directory),
                        ty: None,
                        signature: None,
                        documentation: None,
                        symbol,
                        more: Vec::new(),
                        origin: Origin::Directory,
                        hides: None,
                    })
                    .collect();
                Some((Place::ImportPath, candidates))
            }
        }
    }

    /// What can be read after `dot`, a `.` or `?.` in `file`, from the
    /// value before it: `None` if what it is is not known.
    fn after_dot(
        &self,
        file: FileId,
        offset: TextSize,
        dot: &SyntaxToken,
    ) -> Option<(Place, Vec<Candidate>)> {
        // In an unfinished `#[lib.` the parser has no field expression
        // yet. Recognize the same directory prefix in either tree.
        if let Some(name) = dot.prev_token().filter(|name| name.kind().is_name())
            && std::iter::successors(name.prev_token(), SyntaxToken::prev_token)
                .find(|token| !token.kind().is_trivia())
                .as_ref()
                .is_some_and(property_open)
        {
            let directory = gcsl2_syntax::name::text(name.kind(), name.text()).ok()?;
            let symbol = self.tables.lookup(self, file, offset, directory)?;
            let unit = self.tables.unit_of_directory(self.definition(symbol))?;
            let properties = self
                .tables
                .shared(unit, false)
                .filter(|named| self.symbol(self.definition(named.symbol)).role == Role::Property)
                .map(|named| self.candidate(named.name.clone(), named.symbol, Origin::Shared))
                .collect();
            return Some((Place::Property, properties));
        }
        let parent = dot.parent()?;
        // In an unfinished type the parser leaves a trailing dot outside
        // the path until there is a name after it.
        if parent.kind() == SyntaxKind::Path
            || (dot.kind() == SyntaxKind::Dot
                && dot.text_range().end() == offset
                && dot
                    .prev_token()
                    .and_then(|token| token.parent())
                    .is_some_and(|node| in_type(&node, dot.text_range().start())))
        {
            // `util.` in a type: the types an imported directory shares.
            let unit = self.type_directory(file, offset, dot)?;
            let candidates = self
                .tables
                .shared(unit, false)
                .filter(|named| self.names_type(named.symbol))
                .map(|named| self.candidate(named.name.clone(), named.symbol, Origin::Shared))
                .collect();
            return Some((Place::TypeName, candidates));
        }
        if !matches!(
            parent.kind(),
            SyntaxKind::FieldExpr | SyntaxKind::KindedField
        ) {
            return None;
        }
        let before = dot.text_range().start();
        let object = parent
            .children()
            .filter(|node| node.text_range().end() <= before)
            .last()?;
        let range = object.text_range();
        let receiver = Span::new(file, range);
        let read = self.tables.receiver(file, range)?;
        Some(match &read.has {
            Has::Unit(unit) => (
                Place::Member { receiver },
                self.tables
                    .shared(*unit, false)
                    .map(|named| self.candidate(named.name.clone(), named.symbol, Origin::Shared))
                    .collect(),
            ),
            Has::Members(members) => {
                let place = if read.of_type {
                    Place::TypeMember { receiver }
                } else {
                    Place::Member { receiver }
                };
                let candidates = members
                    .iter()
                    .map(|(member, symbols)| self.member_candidate(member, symbols))
                    .collect();
                (place, candidates)
            }
        })
    }

    /// The directory before a dot in a type path. Only the first name is
    /// in scope. Each following name must be shared by the previous one.
    fn type_directory(&self, file: FileId, offset: TextSize, dot: &SyntaxToken) -> Option<u32> {
        let last = dot.prev_token()?.parent()?;
        if last.kind() != SyntaxKind::NameRef {
            return None;
        }
        let path = last
            .parent()
            .filter(|node| node.kind() == SyntaxKind::Path)
            .unwrap_or(last);
        let mut unit = None;
        for token in path
            .descendants_with_tokens()
            .filter_map(|element| element.into_token())
            .take_while(|token| token.text_range().start() < dot.text_range().start())
            .filter(|token| token.kind() != SyntaxKind::Dot)
        {
            if !token.kind().is_name() {
                return None;
            }
            let name = gcsl2_syntax::name::text(token.kind(), token.text()).ok()?;
            let symbol = match unit {
                None => self.tables.lookup(self, file, offset, name)?,
                Some(unit) => {
                    self.tables
                        .shared(unit, false)
                        .find(|named| &*named.name == name)?
                        .symbol
                }
            };
            unit = Some(self.tables.unit_of_directory(self.definition(symbol))?);
        }
        unit
    }

    /// The candidate for `member`, a member of a value.
    fn member_candidate(&self, member: &MemberFact, symbols: &[SymbolId]) -> Candidate {
        let symbol = symbols.first().copied();
        let known = symbol.map(|symbol| self.symbol(symbol));
        Candidate {
            name: member.name.clone(),
            role: Some(member.role),
            ty: member
                .ty
                .clone()
                .or_else(|| known.and_then(|known| known.ty.clone())),
            signature: member
                .signature
                .as_deref()
                .cloned()
                .or_else(|| known.and_then(|known| known.signature.clone())),
            documentation: known.and_then(|known| known.documentation.clone()),
            symbol,
            more: symbols.iter().skip(1).copied().collect(),
            origin: member_origin(member.from),
            hides: member.hides.clone(),
        }
    }

    /// The candidate for `symbol`, written `name`, from `origin`.
    fn candidate(&self, name: Arc<str>, symbol: SymbolId, origin: Origin) -> Candidate {
        let known = self.symbol(symbol);
        // What an import makes stands for what it imports.
        let target = self.symbol(self.definition(symbol));
        Candidate {
            name,
            role: Some(known.role),
            ty: known.ty.clone().or_else(|| target.ty.clone()),
            signature: known.signature.clone().or_else(|| target.signature.clone()),
            documentation: known
                .documentation
                .clone()
                .or_else(|| target.documentation.clone()),
            symbol: Some(symbol),
            more: Vec::new(),
            origin,
            hides: None,
        }
    }
}

/// The part of a provider word already typed inside its quotes.
fn extern_provider_at(root: &SyntaxNode, file: FileId, offset: TextSize) -> Option<Span> {
    let token = token_at(root, offset)?;
    let parent = token.parent()?;
    let provider = parent
        .ancestors()
        .find(|node| node.kind() == SyntaxKind::ExternProvider)?;
    let string = provider.first_child()?;
    let tokens: Vec<_> = string
        .children_with_tokens()
        .filter_map(|element| element.into_token())
        .collect();
    let start = tokens
        .iter()
        .find(|token| token.kind() == SyntaxKind::StringOpen)?
        .text_range()
        .end();
    let end = tokens
        .iter()
        .find(|token| token.kind() == SyntaxKind::StringClose)
        .map_or(string.text_range().end(), |token| {
            token.text_range().start()
        });
    (start <= offset && offset <= end).then(|| Span::new(file, TextRange::new(start, offset)))
}

/// The `match`, or the `catch`, whose arm starts at the place `at`, whose
/// node is `anchor`, if one does: a name written first in an arm, before
/// its `=>`, or nothing yet, at the start of a line or after `{` or `;`
/// in the braces of the arms.
fn arm_start(at: &At, anchor: &SyntaxNode) -> Option<SyntaxNode> {
    let is_arms = |node: &SyntaxNode| {
        matches!(node.kind(), SyntaxKind::MatchExpr | SyntaxKind::CatchClause)
            && node
                .children_with_tokens()
                .any(|element| element.kind() == SyntaxKind::LBrace)
    };
    match &at.name {
        Some(name) => {
            let start = name.text_range().start();
            let mut node = name.parent()?;
            loop {
                if node.kind() == SyntaxKind::MatchArm {
                    let arrow = node
                        .children_with_tokens()
                        .find(|element| element.kind() == SyntaxKind::FatArrow);
                    let before_arrow = arrow
                        .is_none_or(|arrow| name.text_range().end() <= arrow.text_range().start());
                    let arms = node.parent()?;
                    return (node.text_range().start() == start && before_arrow && is_arms(&arms))
                        .then_some(arms);
                }
                if node.text_range().start() != start {
                    return None;
                }
                node = node.parent()?;
            }
        }
        None => {
            // Between arms, or after the last.
            let arms = match anchor.kind() {
                SyntaxKind::MatchArm => anchor.parent()?,
                _ => anchor.clone(),
            };
            if !is_arms(&arms) || !line_start(at) {
                return None;
            }
            // Inside its braces.
            let open = arms
                .children_with_tokens()
                .find(|element| element.kind() == SyntaxKind::LBrace)?;
            (open.text_range().end() <= at.typed.range.start()).then_some(arms)
        }
    }
}

/// Whether the place `at`, where no name is being typed, is where a
/// statement or an arm starts: after `{` or `;`, or on a line of its own.
fn line_start(at: &At) -> bool {
    match &at.before {
        None => true,
        Some(before) if matches!(before.kind(), SyntaxKind::LBrace | SyntaxKind::Semicolon) => true,
        Some(before) => {
            // A line break between it and the place.
            let mut token = before.next_token();
            while let Some(found) = token {
                if found.text_range().start() >= at.typed.range.start() {
                    break;
                }
                if found.kind() == SyntaxKind::Whitespace && found.text().contains('\n') {
                    return true;
                }
                token = found.next_token();
            }
            false
        }
    }
}

/// The block whose statement starts at the place `at`, whose node is
/// `anchor`, if one does: a name written first in a statement of a block,
/// or nothing yet, where a statement could start.
fn statement_start(at: &At, anchor: &SyntaxNode) -> Option<SyntaxNode> {
    let is_block = |node: &SyntaxNode| node.kind() == SyntaxKind::BlockExpr;
    match &at.name {
        Some(name) => {
            let start = name.text_range().start();
            let mut node = name.parent()?;
            loop {
                let parent = node.parent()?;
                if is_block(&parent) {
                    return (node.text_range().start() == start).then_some(parent);
                }
                if parent.text_range().start() != start {
                    return None;
                }
                node = parent;
            }
        }
        None => (is_block(anchor) && line_start(at)).then(|| anchor.clone()),
    }
}

/// The names of the fields `block` writes, by name, but the one whose name
/// is `typing`, being typed.
fn written_fields(block: &SyntaxNode, typing: Option<&SyntaxToken>) -> HashSet<Arc<str>> {
    block
        .children()
        .filter(|node| node.kind() == SyntaxKind::Binding)
        .filter_map(|binding| {
            // `let` declares a local, which is no field.
            if binding
                .children_with_tokens()
                .any(|element| element.kind() == SyntaxKind::LetKw)
            {
                return None;
            }
            let name = binding
                .children()
                .find(|node| node.kind() == SyntaxKind::Name)?;
            let token = name.first_token()?;
            if typing.is_some_and(|typing| *typing == token) {
                return None;
            }
            Some(Arc::from(token.text().trim_matches('`')))
        })
        .collect()
}

/// The members already handled. An alias or optional backticks may
/// give the same member a different spelling in another arm.
fn written_members(analysis: &Analysis, file: FileId, arms: &SyntaxNode) -> HashSet<SymbolId> {
    arms.children()
        .filter(|node| node.kind() == SyntaxKind::MatchArm)
        .filter_map(|arm| {
            let arrow = arm
                .children_with_tokens()
                .find(|element| element.kind() == SyntaxKind::FatArrow)?;
            let pattern = arm.children().find(|node| {
                node.kind() == SyntaxKind::Path
                    && node.text_range().end() <= arrow.text_range().start()
            })?;
            let span = Span::new(file, pattern.last_token()?.text_range());
            Some(analysis.definition(analysis.occurrence(span)?.symbol))
        })
        .collect()
}

/// Whether the place at `offset`, whose node is `anchor`, is in a type:
/// a written type, the pattern of an arm, or what `is` tests against.
fn in_type(anchor: &SyntaxNode, offset: TextSize) -> bool {
    let after = |node: &SyntaxNode, kind: SyntaxKind| {
        node.children_with_tokens()
            .find(|element| element.kind() == kind)
            .is_some_and(|token| token.text_range().end() <= offset)
    };
    let before = |node: &SyntaxNode, kind: SyntaxKind| {
        node.children_with_tokens()
            .find(|element| element.kind() == kind)
            .is_none_or(|token| offset <= token.text_range().start())
    };
    for node in anchor.ancestors() {
        match node.kind() {
            SyntaxKind::NameRef | SyntaxKind::Path => {}
            SyntaxKind::TypeAnnotation
            | SyntaxKind::UnionType
            | SyntaxKind::OptionalType
            | SyntaxKind::GenericType
            | SyntaxKind::TupleType
            | SyntaxKind::ObjectType
            | SyntaxKind::ObjectTypeField
            | SyntaxKind::ObjectTypeRest
            | SyntaxKind::ObjectTypeSpread
            | SyntaxKind::CallableType
            | SyntaxKind::ParenType
            | SyntaxKind::EscapingType
            | SyntaxKind::TypeList
            | SyntaxKind::ThrowsClause
            | SyntaxKind::TypeParam
            | SyntaxKind::TypeValue => return true,
            SyntaxKind::TypeDecl => return after(&node, SyntaxKind::Eq),
            SyntaxKind::ImplDecl => return true,
            SyntaxKind::IsExpr => return after(&node, SyntaxKind::IsKw),
            SyntaxKind::AscribeExpr => return after(&node, SyntaxKind::Colon),
            SyntaxKind::MatchArm => return before(&node, SyntaxKind::FatArrow),
            // Its result's type, after `:`, or `->` for an ordered one.
            SyntaxKind::FnDef => {
                return (after(&node, SyntaxKind::Colon) || after(&node, SyntaxKind::Arrow))
                    && before(&node, SyntaxKind::LBrace);
            }
            _ => return false,
        }
    }
    false
}

/// The token at the cursor, preferring the left one on a boundary.
/// Rowan scans every sibling for `token_at_offset`. Asking instead which
/// leaf covers the byte just before the cursor uses a binary search at
/// each level. No UTF-8 text is sliced at the resulting byte offset.
fn token_at(root: &SyntaxNode, offset: TextSize) -> Option<SyntaxToken> {
    if root.text_range().is_empty() {
        return None;
    }
    let start = u32::from(offset).saturating_sub(1);
    root.covering_element(TextRange::new(start.into(), (start + 1).into()))
        .into_token()
}

fn plain_string_argument(token: &SyntaxToken) -> Option<SyntaxNode> {
    let string = token.parent()?;
    if string.kind() != SyntaxKind::StringExpr
        || !matches!(
            string.parent()?.kind(),
            SyntaxKind::ArgList | SyntaxKind::NamedArg
        )
        || string.first_token()?.text() != "\""
        || string.children().next().is_some()
        || string.text().contains_char('\n')
        || string.text().contains_char('\r')
    {
        return None;
    }
    Some(string)
}

/// What the syntax says about an offset.
struct At {
    /// The part of a name typed before the offset.
    typed: Span,
    /// Whether nothing can be written there: in a comment, a string or a
    /// number.
    inert: bool,
    /// The name being typed, if one is.
    name: Option<SyntaxToken>,
    /// The token before the name, or before the offset if no name is
    /// being typed, that is not space or a comment.
    before: Option<SyntaxToken>,
}

/// A dotted definition name is one key. Replace its whole typed suffix,
/// even when the most recent separator is one of its dots.
fn kind_separator(before: &SyntaxToken) -> Option<SyntaxToken> {
    match before.kind() {
        SyntaxKind::At => Some(before.clone()),
        SyntaxKind::Dot => path_separator(before),
        _ => None,
    }
}

/// The `@` before a dot or a name inside a definition key.
fn path_separator(token: &SyntaxToken) -> Option<SyntaxToken> {
    let parent = token.parent()?;
    if !matches!(
        parent.kind(),
        SyntaxKind::KindedName | SyntaxKind::KindedField
    ) {
        return None;
    }
    parent
        .children_with_tokens()
        .take_while(|element| element.text_range().end() <= token.text_range().start())
        .find(|element| element.kind() == SyntaxKind::At)?
        .into_token()
}

/// A glued dot continues a definition's name. A separate dot reads a
/// member of the callable value instead.
fn has_longer_key(separator: &SyntaxToken, candidates: &[Candidate]) -> bool {
    use gcsl2_syntax::ast::Expr;
    let name = match separator.parent().and_then(Expr::cast) {
        Some(Expr::KindedName(name)) => name.name(),
        Some(Expr::KindedField(field)) => field.name(),
        _ => None,
    };
    name.is_some_and(|mut name| {
        name.push('.');
        candidates
            .iter()
            .any(|candidate| candidate.name.starts_with(&name))
    })
}

fn property_open(token: &SyntaxToken) -> bool {
    token.kind() == SyntaxKind::LBracket
        && token
            .parent()
            .is_some_and(|parent| parent.kind() == SyntaxKind::PropertyUse)
}

impl At {
    /// A literal selected before an existing argument or partway through
    /// a bare word must replace the whole value. Leave expressions alone.
    fn argument_edit(&self) -> Option<Span> {
        let mut next = self.before.as_ref()?.next_token();
        while let Some(trivia) = next.as_ref().filter(|token| token.kind().is_trivia()) {
            next = trivia.next_token();
        }
        let Some(token) = next else {
            return Some(self.typed);
        };
        if matches!(token.kind(), SyntaxKind::RParen | SyntaxKind::Comma) {
            return Some(self.typed);
        }
        if token.text_range().start() != self.typed.range.start() {
            return None;
        }
        let range = if token.kind() == SyntaxKind::StringOpen {
            let string = plain_string_argument(&token)?;
            (string.last_token()?.kind() == SyntaxKind::StringClose).then(|| string.text_range())?
        } else {
            let name = token.parent()?;
            if name.kind() != SyntaxKind::NameRef
                || !matches!(
                    name.parent()?.kind(),
                    SyntaxKind::ArgList | SyntaxKind::NamedArg
                )
            {
                return None;
            }
            token.text_range()
        };
        Some(Span::new(self.typed.file, range))
    }

    fn new(root: &SyntaxNode, file: FileId, offset: TextSize) -> Self {
        let token = token_at(root, offset);
        let mut inert = false;
        let mut name = None;
        if let Some(token) = &token {
            let range = token.text_range();
            let inside = range.start() < offset && offset <= range.end();
            match token.kind() {
                kind if kind.is_name() && inside => name = Some(token.clone()),
                // A word typed that is a keyword so far, as `in` is of
                // `index`.
                kind if inside
                    && offset == range.end()
                    && token.text().chars().all(|c| c.is_ascii_alphabetic())
                    && !matches!(kind, SyntaxKind::StringContent | SyntaxKind::StringTag) =>
                {
                    name = Some(token.clone());
                }
                SyntaxKind::Comment
                | SyntaxKind::StringContent
                | SyntaxKind::StringOpen
                | SyntaxKind::IntNumber
                | SyntaxKind::FloatNumber
                    if inside =>
                {
                    inert = true;
                }
                SyntaxKind::Comment if offset == range.end() => inert = true,
                _ => {}
            }
        }
        let typed = match &name {
            Some(name) => TextRange::new(name.text_range().start(), offset),
            None => TextRange::empty(offset),
        };
        let start = typed.start();
        let mut before = token;
        while let Some(token) = before
            .clone()
            .filter(|token| token.kind().is_trivia() || token.text_range().end() > start)
        {
            before = token.prev_token();
        }
        Self {
            typed: Span::new(file, typed),
            inert,
            name,
            before,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn token_search_agrees_at_every_offset_including_recovered_and_empty_syntax() {
        for text in [
            "",
            "fn f(x: String) { x }\nvalue = f(\"😀\")\n",
            "# café\n x = { ...a; b = \nvalue.\n",
            "fn f(, x: Int) { x + )\n",
        ] {
            let root = gcsl2_syntax::parse(FileId::from_index(0), text).syntax();
            for byte in 0..=text.len() {
                let offset = TextSize::try_from(byte).unwrap();
                assert_eq!(
                    token_at(&root, offset),
                    root.token_at_offset(offset).left_biased(),
                    "at byte {byte} in {text:?}"
                );
            }
        }
    }
}
