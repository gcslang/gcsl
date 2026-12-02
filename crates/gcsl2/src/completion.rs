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

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;

use gcsl2_check::facts::{
    MemberFact, MemberFrom, Receiver, ReceiverFact, ScopeAt, ScopeFact, SymbolKey, UnitFact,
};
use gcsl2_diagnostics::{FileId, SourceMap, Span, TextRange, TextSize};
use gcsl2_syntax::{SyntaxKind, SyntaxNode, SyntaxToken};

use crate::analysis::{Analysis, Role, Signature, SymbolId, TypeText};

/// What can be written at a place: what [`Analysis::completions`] gives.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Completions {
    /// What kind of place it is.
    pub place: Place,
    /// The part of a name already typed at the offset, from the name's
    /// start to the offset, which may be empty: what a tool replaces. The
    /// candidates are not filtered by it.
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
    /// A name in a type: the types and type parameters visible there.
    TypeName,
    /// Inside a call's parentheses, where an argument can begin: the
    /// parameters not given yet, and every name visible there.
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
    /// A place where nothing can be offered: in a comment, a string or a
    /// number, where a name is being declared, or after a dot on a value
    /// whose type is not known.
    Nothing,
}

/// Something that could be written at a place.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Candidate {
    /// What is written: a name, or, for a case of a `match`, a type.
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
    /// A field of the value's type.
    Field,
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
    /// A name a directory shares.
    Shared,
    /// A parameter of the call not given yet.
    Parameter,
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

/// A scope inside a file.
#[derive(Clone, PartialEq, Eq, Debug)]
struct BlockScope {
    /// Where its names can be used.
    range: TextRange,
    /// The innermost scope of the file around it, by its place in the
    /// file's list.
    parent: Option<usize>,
    names: Vec<Named>,
}

/// A unit's scope.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
struct UnitScope {
    parent: Option<u32>,
    imports: BTreeMap<FileId, Vec<u32>>,
    preludes: BTreeMap<FileId, u32>,
    directory: Option<SymbolId>,
    names: Vec<Named>,
}

/// A member of a value read with a dot, as the analysis keeps it.
#[derive(Clone, PartialEq, Eq, Debug)]
struct Member {
    name: Arc<str>,
    role: Role,
    symbols: Vec<SymbolId>,
    ty: Option<TypeText>,
    signature: Option<Signature>,
    origin: Origin,
}

/// What a value read with a dot has.
#[derive(Clone, PartialEq, Eq, Debug)]
enum Has {
    Members(Arc<[Member]>),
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
}

impl Tables {
    /// The tables of `scopes` and `units`, merged from every computation
    /// in the order added, with symbols numbered by `id`.
    pub(crate) fn new(
        scopes: Vec<ScopeFact>,
        units: Vec<UnitFact>,
        receivers: Vec<ReceiverFact>,
        id: &dyn Fn(&SymbolKey) -> Option<SymbolId>,
    ) -> Self {
        let mut tables = Self::default();
        // A later fact about one value replaces an earlier one. Lists of
        // members shared by many values are made once.
        // Each list is held while the lists are made, so that no other
        // takes its place in memory.
        type Made = (Arc<[MemberFact]>, Arc<[Member]>);
        let mut shared: HashMap<*const [MemberFact], Made> = HashMap::new();
        let mut latest: HashMap<Span, (bool, Has)> = HashMap::new();
        for fact in receivers {
            let has = match &fact.receiver {
                Receiver::Unit(unit) => Has::Unit(*unit),
                Receiver::Members(members) => Has::Members(
                    shared
                        .entry(Arc::as_ptr(members))
                        .or_insert_with(|| {
                            let made = members
                                .iter()
                                .map(|member| self::member(member, id))
                                .collect();
                            (members.clone(), made)
                        })
                        .1
                        .clone(),
                ),
            };
            latest.insert(fact.span, (fact.of_type, has));
        }
        drop(shared);
        for (span, (of_type, has)) in latest {
            tables
                .receivers
                .entry(span.file)
                .or_default()
                .push(ReadWithDot {
                    range: span.range,
                    of_type,
                    has,
                });
        }
        for receivers in tables.receivers.values_mut() {
            receivers.sort_by_key(|receiver| (receiver.range.start(), receiver.range.end()));
        }
        // A later scope at one place replaces an earlier: it was checked
        // again, or by the computation whose facts win.
        let mut blocks: HashMap<Span, Vec<gcsl2_check::facts::ScopeName>> = HashMap::new();
        let mut outer: HashMap<ScopeAt, Vec<gcsl2_check::facts::ScopeName>> = HashMap::new();
        for scope in scopes {
            match scope.at {
                ScopeAt::Block(span) => {
                    blocks.insert(span, scope.names);
                }
                at => outer.entry(at).or_default().extend(scope.names),
            }
        }
        let named = |names: Vec<gcsl2_check::facts::ScopeName>| -> Vec<Named> {
            gcsl2_check::facts::once_each(names)
                .into_iter()
                .filter_map(|name| {
                    Some(Named {
                        symbol: id(&name.symbol)?,
                        name: name.name,
                        from: name.from,
                        private: name.private,
                    })
                })
                .collect()
        };
        for (at, names) in outer {
            match at {
                ScopeAt::BuiltIn => tables.builtins = named(names),
                ScopeAt::Prelude => tables.prelude = named(names),
                ScopeAt::Unit(unit) => tables.units.entry(unit).or_default().names = named(names),
                ScopeAt::Block(_) => {}
            }
        }
        for unit in units {
            for file in &unit.files {
                tables.unit_of.insert(*file, unit.id);
            }
            let scope = tables.units.entry(unit.id).or_default();
            scope.parent = unit.parent;
            scope.imports = unit.imports.into_iter().collect();
            scope.preludes = unit.preludes.into_iter().collect();
            scope.directory = unit.directory.as_ref().and_then(id);
        }
        let mut by_file: BTreeMap<FileId, Vec<BlockScope>> = BTreeMap::new();
        for (span, names) in blocks {
            by_file.entry(span.file).or_default().push(BlockScope {
                range: span.range,
                parent: None,
                names: named(names),
            });
        }
        for scopes in by_file.values_mut() {
            scopes.sort_by_key(|scope| (scope.range.start(), std::cmp::Reverse(scope.range.end())));
            // Scopes nest: each is inside the last one still open that
            // holds it.
            let mut open: Vec<usize> = Vec::new();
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
        tables.blocks = by_file;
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

    /// The names unit `unit` shares: those its files declare publicly.
    fn shared(&self, unit: u32) -> impl Iterator<Item = &Named> {
        self.units
            .get(&unit)
            .into_iter()
            .flat_map(|scope| scope.names.iter())
            .filter(|named| named.private.is_none() && !named.name.contains("::"))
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

    /// Every name visible at `offset` in `file`, as a lookup would find
    /// them, nearest first, each once, with where each comes from: see
    /// [`Analysis::completions`].
    fn visible(
        &self,
        analysis: &Analysis,
        file: FileId,
        offset: TextSize,
    ) -> Vec<(Arc<str>, SymbolId, Origin)> {
        let mut found: Vec<(Arc<str>, SymbolId, Origin)> = Vec::new();
        let mut seen: HashSet<Arc<str>> = HashSet::new();
        let mut add = |names: Vec<(&Named, Origin)>, found: &mut Vec<_>| {
            for (named, origin) in names {
                if seen.insert(named.name.clone()) {
                    found.push((named.name.clone(), named.symbol, origin));
                }
            }
        };
        // The scopes inside the file, innermost first.
        if let Some(scopes) = self.blocks.get(&file) {
            let mut at = self.innermost(file, offset);
            let mut origin = Origin::Block;
            while let Some(index) = at {
                let scope = &scopes[index];
                add(latest(&scope.names, offset, origin), &mut found);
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
            let private: Vec<&Named> = scope
                .names
                .iter()
                .filter(|named| named.private == Some(file))
                .collect();
            let private = latest_of(private, offset);
            add(
                private
                    .into_iter()
                    .map(|named| (named, origin_of(named)))
                    .collect(),
                &mut found,
            );
            let public: Vec<&Named> = scope
                .names
                .iter()
                .filter(|named| named.private.is_none())
                .filter(|named| !in_file(named) || named.from.is_none_or(|from| from < offset))
                .collect();
            add(
                public
                    .into_iter()
                    .map(|named| (named, origin_of(named)))
                    .collect(),
                &mut found,
            );
            // The directories above it, nearest first.
            let mut above = scope.parent;
            let mut steps = 0;
            while let Some(parent) = above.and_then(|unit| self.units.get(&unit)) {
                let public: Vec<(&Named, Origin)> = parent
                    .names
                    .iter()
                    .filter(|named| named.private.is_none())
                    .map(|named| (named, Origin::DirectoryAbove))
                    .collect();
                add(public, &mut found);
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
                let public: Vec<(&Named, Origin)> = prelude
                    .names
                    .iter()
                    .filter(|named| named.private.is_none())
                    .map(|named| (named, Origin::Prelude))
                    .collect();
                add(public, &mut found);
            }
        }
        add(
            self.prelude
                .iter()
                .map(|named| (named, Origin::Prelude))
                .collect(),
            &mut found,
        );
        add(
            self.builtins
                .iter()
                .map(|named| (named, Origin::BuiltIn))
                .collect(),
            &mut found,
        );
        // A member of an enum is named after `::`, not here.
        found.retain(|(name, ..)| !name.contains("::"));
        found
    }
}

/// The member `fact` describes, with its symbols numbered by `id`.
fn member(fact: &MemberFact, id: &dyn Fn(&SymbolKey) -> Option<SymbolId>) -> Member {
    Member {
        name: fact.name.clone(),
        role: fact.role,
        symbols: fact.symbols.iter().filter_map(id).collect(),
        ty: fact.ty.clone(),
        signature: fact.signature.as_deref().cloned(),
        origin: match fact.from {
            MemberFrom::Field => Origin::Field,
            MemberFrom::Method { span, extension } => Origin::Method { span, extension },
            MemberFrom::TraitMember => Origin::TraitMember,
        },
    }
}

/// Of `names`, declared in one scope, those that can be used at
/// `offset`, each name once: where one is declared twice, as `let x = 1;
/// let x = x + 1` does, the one declared last before the offset.
fn latest(names: &[Named], offset: TextSize, origin: Origin) -> Vec<(&Named, Origin)> {
    latest_of(names.iter().collect(), offset)
        .into_iter()
        .map(|named| (named, origin))
        .collect()
}

/// [`latest`], of names given as references.
fn latest_of(names: Vec<&Named>, offset: TextSize) -> Vec<&Named> {
    // At the very end of the statement that declares it, the author is
    // still writing its value.
    let visible = |named: &Named| named.from.is_none_or(|from| from < offset);
    let mut chosen: HashMap<&str, usize> = HashMap::new();
    for (index, named) in names.iter().enumerate() {
        if !visible(named) {
            continue;
        }
        match chosen.get(&*named.name) {
            Some(&other) if names[other].from > named.from => {}
            _ => {
                chosen.insert(&named.name, index);
            }
        }
    }
    let mut kept: Vec<usize> = chosen.into_values().collect();
    kept.sort_unstable();
    kept.into_iter().map(|index| names[index]).collect()
}

impl Analysis {
    /// What could be written at `offset` in `file`, whose text is in
    /// `sources`, as the analysis was made from: what kind of place it is,
    /// the part of a name typed there, and the candidates, unfiltered.
    /// See the [module](crate::completion).
    ///
    /// The file is parsed again, which costs as much as parsing it does;
    /// the rest looks only at what is recorded about the place.
    pub fn completions(&self, sources: &SourceMap, file: FileId, offset: TextSize) -> Completions {
        let text = sources.file(file).text();
        let offset = offset.min(TextSize::of(&**text));
        let parse = gcsl2_syntax::parse(file, text);
        let root = parse.syntax();
        let at = At::new(&root, file, offset);
        let empty = Completions {
            place: Place::Nothing,
            typed: at.typed,
            candidates: Vec::new(),
        };
        if at.inert {
            return empty;
        }
        let (place, candidates) = match at.before.as_ref().map(SyntaxToken::kind) {
            Some(SyntaxKind::Dot | SyntaxKind::QuestionDot) => {
                let dot = at.before.as_ref().expect("matched above");
                match self.after_dot(file, dot) {
                    Some(found) => found,
                    None => return empty,
                }
            }
            _ => (Place::Name, self.names_at(file, offset, |_| true)),
        };
        Completions {
            place,
            typed: at.typed,
            candidates,
        }
    }

    /// What can be read after `dot`, a `.` or `?.` in `file`, from the
    /// value before it: `None` if what it is is not known.
    fn after_dot(&self, file: FileId, dot: &SyntaxToken) -> Option<(Place, Vec<Candidate>)> {
        let parent = dot.parent()?;
        if parent.kind() != SyntaxKind::FieldExpr {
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
                    .shared(*unit)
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
                    .map(|member| self.member_candidate(member))
                    .collect();
                (place, candidates)
            }
        })
    }

    /// The candidate for `member`, a member of a value.
    fn member_candidate(&self, member: &Member) -> Candidate {
        let symbol = member.symbols.first().copied();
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
                .clone()
                .or_else(|| known.and_then(|known| known.signature.clone())),
            documentation: known.and_then(|known| known.documentation.clone()),
            symbol,
            more: member.symbols.iter().skip(1).copied().collect(),
            origin: member.origin,
        }
    }

    /// The candidates for the names visible at `offset` in `file` that
    /// `keep` keeps.
    fn names_at(
        &self,
        file: FileId,
        offset: TextSize,
        keep: impl Fn(&crate::Symbol) -> bool,
    ) -> Vec<Candidate> {
        self.tables
            .visible(self, file, offset)
            .into_iter()
            .filter(|(_, symbol, _)| keep(self.symbol(*symbol)))
            .map(|(name, symbol, origin)| self.candidate(name, symbol, origin))
            .collect()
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
        }
    }
}

/// What the syntax says about an offset.
struct At {
    /// The part of a name typed before the offset.
    typed: Span,
    /// Whether nothing can be written there: in a comment, a string or a
    /// number.
    inert: bool,
    /// The name being typed, if one is.
    #[allow(dead_code, reason = "used by the kinds of place to come")]
    name: Option<SyntaxToken>,
    /// The token before the name, or before the offset if no name is
    /// being typed, that is not space or a comment.
    before: Option<SyntaxToken>,
}

impl At {
    fn new(root: &SyntaxNode, file: FileId, offset: TextSize) -> Self {
        let token = root.token_at_offset(offset).left_biased();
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
        let mut before = root.token_at_offset(start).left_biased();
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
