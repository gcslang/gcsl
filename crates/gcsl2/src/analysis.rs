//! What checking learned about a program, for tools: the symbol each name
//! refers to, where each symbol is declared, the types of what the code
//! names and computes, and what each call calls, for signature help. A
//! field read names each place the field could have been written, and the
//! fields a value was given a type by are linked to the type's. See
//! [`Analysis`].
//!
//! An analysis is made by [`analyze_module`](crate::analyze_module) and
//! [`analyze_file`](crate::analyze_file), which check exactly as
//! [`check_module`](crate::check_module) and
//! [`check_file`](crate::check_file) do, with a recorder: every
//! computation that checks part of the program records what it learns as
//! it checks, and gives it with its answer, as plain data (see
//! [`gcsl2_check::facts`]). The analysis is those facts merged: what the
//! program declares, then what the program's own computation found, then
//! the retained statement and definition answers, a later fact about a
//! place replacing an earlier one.
//!
//! What could be written at a place, for completion, is answered from
//! facts recorded for it, the scopes and the names each declares, what a
//! value read with a dot has, and the rest: see
//! [`Analysis::completions`].
//!
//! It holds no types and no syntax: types are shown as text when the facts
//! are finished, and places are a file and a range, as diagnostics' are.
//! So it can be sent and shared between threads, and outlives the request
//! that made it. Merging borrows the checker's facts and numbers the
//! symbols once before building the editor's indexes.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;

pub use gcsl2_check::facts::{
    Access, Argument, ArgumentKind, Cold, HintKind, Param, Role, Signature, Throws, TypeText,
};
use gcsl2_check::facts::{Facts, ProgramFacts, SpanKey, SymbolKey};
use gcsl2_diagnostics::{Diagnostic, FileId, SourceMap, Span, TextSize};

mod evaluation;
pub use evaluation::{EvaluationFact, EvaluationKind, EvaluationStep};

/// What checking a program learned: its diagnostics, and the facts tools
/// need about what its code names and computes, made by
/// [`analyze_module`](crate::analyze_module) and
/// [`analyze_file`](crate::analyze_file). It holds no types and no
/// syntax, so it can be shared between threads and outlives the request
/// that made it. Facts come from every computation that checked part of
/// the program: what the program declares, what its own computation
/// found, then the retained statement and definition answers, a later
/// fact about a place replacing an earlier one.
#[derive(Debug, Default)]
pub struct Analysis {
    /// The problems found, exactly as the matching check gives them.
    pub diagnostics: Vec<Diagnostic>,
    /// Each symbol, by its identity.
    symbols: Vec<Symbol>,
    /// Each file's occurrences, in order of where they start.
    occurrences: BTreeMap<FileId, Vec<Occurrence>>,
    /// Each file's further occurrences, at places `occurrences` has one,
    /// in order of where they start and then of their symbols.
    more: BTreeMap<FileId, Vec<Occurrence>>,
    /// Which group of linked fields each field linked to another is in,
    /// by its place in `groups`.
    linked: BTreeMap<SymbolId, usize>,
    /// Each group of fields linked to each other, in order.
    groups: Vec<Vec<SymbolId>>,
    /// Each place a field is reached in a way a rename could not follow,
    /// in order of the fields and then of the places.
    cold: Vec<ColdPlace>,
    /// The types of every file's expressions, in order of their files, and
    /// of where they start and then end: one list, so that merging makes
    /// it in place.
    types: Vec<(Span, TypeText)>,
    /// Each file's inlay hints, in order.
    hints: BTreeMap<FileId, Vec<InlayHint>>,
    /// The program's `impl`s.
    impls: Vec<Impl>,
    /// Each file's calls, in order of where they are.
    calls: BTreeMap<FileId, Vec<Call>>,
    /// Static demand and ordering rules, indexed for editor queries.
    evaluations: evaluation::Evaluations,
    /// What completion needs: see [`crate::completion`].
    pub(crate) tables: crate::completion::Tables,
}

/// A call of something callable, as signature help shows it: see
/// [`Analysis::call_at`]. Only a call of what the checker found to be
/// callable has one, however wrong its arguments, or however unfinished.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Call {
    /// The whole call.
    pub span: Span,
    /// What it calls, as written: a name, the name of the field read, as
    /// `f` is in `a.f(…)`, or else the whole expression.
    pub callee: Span,
    /// The symbol the callee names, if it names one: the occurrence at
    /// `callee`'s.
    pub symbol: Option<SymbolId>,
    /// Where its arguments are written: from just after `(` to just before
    /// `)`, or, if it has no `)` yet, to the next token after its last
    /// argument, or the end of the file. `None` if it has no parentheses.
    pub inside: Option<Span>,
    /// The signature of what it calls, as the call sees it before working
    /// out its own type arguments: a generic callable's with its type
    /// parameters, and a method's of a generic type with the type's
    /// arguments in place. A parameter's default, as written, is there if
    /// the symbol called says it. Of a lambda checked at each call, the
    /// parameters whose types each call decides, and the result, have
    /// empty types. Calls of one callable share one.
    pub signature: Arc<Signature>,
    /// The signature with this call's types in place, if it has any: a
    /// generic callable's with the type arguments the checker worked out
    /// for the call, and a lambda's checked at each call with the types its
    /// arguments give. `None` if the checker worked none out, as for a call
    /// whose arguments it found wrong, or missing, before it could.
    pub instantiated: Option<Arc<Signature>>,
    /// Each argument written, in order, with the parameters it fills, and
    /// the block after them, if there is one, last.
    pub arguments: Vec<Argument>,
}

/// Where an offset is in a call: what [`Analysis::call_at`] gives.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct CallAt<'a> {
    /// The call.
    pub call: &'a Call,
    /// The argument the offset is in, or at either end of, by its place in
    /// the call's arguments, if it is in one.
    pub argument: Option<usize>,
    /// The parameter, by its place in the signature, that the argument at
    /// the offset fills, or, between arguments, that an argument written
    /// there would fill by position. `None` if it fills none, or if one
    /// written there could only be given by name, as after an argument
    /// given by name. A spread list that fills several gives the first.
    pub parameter: Option<usize>,
}

/// A symbol's identity, which is the same for every occurrence of one
/// declaration across an analysis, in any file. It means something only
/// within its analysis: identities are numbered by where symbols are
/// declared, with files in the order the request found them, the order
/// its diagnostics are shown in. So two analyses of the same files from
/// the same file give the same symbols the same identities, whatever
/// [`FileId`]s their files were given, and an edit that declares a symbol
/// renumbers those after it.
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Debug)]
pub struct SymbolId(u32);

/// A place in a file where a symbol is named.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Occurrence {
    /// Where the name is.
    pub span: Span,
    /// The symbol it names.
    pub symbol: SymbolId,
    /// Whether it declares the symbol, or reads, assigns or calls it.
    pub access: Access,
}

/// A place where a field is reached in a way a rename could not follow:
/// what [`Analysis::cold_places`] gives.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct ColdPlace {
    /// The field, by the symbol declared where it was written.
    pub field: SymbolId,
    /// Where it is reached.
    pub span: Span,
    /// How.
    pub kind: Cold,
}

/// What is known about a symbol.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Symbol {
    /// Its name, as the checker knows it: a member of an enum is
    /// `Shape::Square`, and a dotted definition `dev.peios.build`.
    pub name: std::sync::Arc<str>,
    /// What it is.
    pub role: Role,
    /// Where it is declared: nowhere for a built-in type or a member of an
    /// implicit enum, and in several places for a dotted declaration whose
    /// parts are merged, each part's first name, in order, with files in
    /// the order the request found them.
    pub declared: Vec<Span>,
    /// The comment lines written directly above where it is first
    /// declared, without their `#`s, if there are any.
    pub documentation: Option<String>,
    /// Its type, in full and widened, if it is known: for a binding, its
    /// written type, or else the type of the value it was declared with;
    /// for a type, the type it names.
    pub ty: Option<TypeText>,
    /// For a callable, its whole signature.
    pub signature: Option<Signature>,
    head: Option<Arc<gcsl2_check::facts::DefinitionHead>>,
    /// The declaration of its type, where its type is a declared one, or
    /// one and `none`.
    type_definition: Option<SymbolId>,
    /// What it stands for, if it is another name for a symbol declared
    /// elsewhere: what an `import` imports.
    definition: Option<SymbolId>,
}

impl Symbol {
    /// The name as written at its first declaration, including any
    /// backticks and dotted or enum path, but excluding the kind. None
    /// for a synthetic name or a declaration with no matching source.
    pub fn written_name<'a>(&self, sources: &'a SourceMap) -> Option<&'a str> {
        let span = *self.declared.first()?;
        written_name(sources.file(span.file).text(), span, &self.name)
    }

    /// The kind written before this definition's name, if any.
    pub fn kind(&self) -> Option<Span> {
        self.head.as_ref()?.kind
    }

    /// The properties written on this definition, each the whole
    /// `#[…]` including its arguments, in source order.
    pub fn properties(&self) -> &[Span] {
        self.head.as_ref().map_or(&[], |head| &head.properties)
    }

    /// Whether this property is declared `repeated`.
    pub fn repeated(&self) -> bool {
        self.head.as_ref().is_some_and(|head| head.repeated)
    }
}

/// A type a tool can show where the code does not write it.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct InlayHint {
    /// Where it belongs: a place of no length, after the name of a binding
    /// or a parameter, or after the parameters of a definition or lambda.
    pub at: Span,
    /// What has the type.
    pub kind: HintKind,
    /// The type, inferred.
    pub ty: TypeText,
}

/// Something that implements a trait, a trait's method, or gives a type
/// methods: what [`Analysis::implementations`] gives.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Implementation {
    /// Where it is: an `impl` block, from `impl` to its type, or the name
    /// of a method.
    pub span: Span,
    /// The method, if it is one.
    pub method: Option<SymbolId>,
}

/// An `impl` block.
#[derive(Clone, PartialEq, Eq, Debug)]
struct Impl {
    span: Span,
    ty: Option<SymbolId>,
    implements: Option<SymbolId>,
    methods: Vec<(SymbolId, Option<SymbolId>)>,
}

impl Analysis {
    /// The analysis of a check that found `diagnostics`, from `facts`,
    /// what it learned, with each symbol's documentation read from the
    /// text of `sources`.
    pub(crate) fn new(
        diagnostics: Vec<Diagnostic>,
        facts: Option<ProgramFacts>,
        sources: &SourceMap,
    ) -> Self {
        let Some(facts) = facts else {
            return Self {
                diagnostics,
                ..Self::default()
            };
        };
        let mut all = Vec::with_capacity(facts.answers.len() + 2);
        all.push(&*facts.declared);
        all.push(&facts.program);
        all.extend(facts.answers.iter().map(Arc::as_ref));
        let places = Places::new(&facts.order);
        let (index, symbols) = SymbolIndex::resolve(&all, &places, sources);
        let id = |key: &SymbolKey| index.id(key);
        let (occurrences, more) = index.occurrences(&all);
        let (linked, groups) = index.field_groups(&all);
        let mut types = Vec::with_capacity(all.iter().map(|facts| facts.types.len()).sum());
        for facts in &all {
            types.extend_from_slice(&facts.types);
        }
        last_of_each(&mut types, |(span, _)| *span);
        let mut cold: Vec<ColdPlace> = all
            .iter()
            .flat_map(|facts| &facts.cold)
            .filter_map(|fact| {
                Some(ColdPlace {
                    field: id(&fact.field)?,
                    span: fact.span,
                    kind: fact.kind,
                })
            })
            .collect();
        cold.sort_by_key(|place| (place.field, places.span(place.span), place.kind));
        cold.dedup();
        let impls = facts
            .declared
            .impls
            .iter()
            .map(|info| Impl {
                span: info.span,
                ty: info.ty.as_ref().and_then(id),
                implements: info.implements.as_ref().and_then(id),
                methods: info
                    .methods
                    .iter()
                    .filter_map(|(method, member)| {
                        Some((id(method)?, member.as_ref().and_then(id)))
                    })
                    .collect(),
            })
            .collect();
        let mut analysis = Self {
            diagnostics,
            symbols,
            occurrences,
            more,
            linked,
            groups,
            cold,
            types,
            hints: merged_hints(&all),
            impls,
            calls: BTreeMap::new(),
            evaluations: evaluation::Evaluations::new(&all),
            tables: crate::completion::Tables::new(&all, &id),
        };
        analysis.kind_uses(&all);
        analysis.merge_calls(&all);
        analysis.unattached_properties(&facts.declared);
        analysis
    }

    /// `test@boots` does not require `test` in the caller's scope.
    /// Follow the definition to its head, where the checker resolved the
    /// kind. A local kind with the same spelling need not be that kind.
    fn kind_uses(&mut self, all: &[&Facts]) {
        let mut added = BTreeMap::<FileId, Vec<Occurrence>>::new();
        for usage in all.iter().flat_map(|facts| &facts.kinds) {
            let Some(value) = self.occurrence(usage.name) else {
                continue;
            };
            let Some(head) = self.symbol(self.definition(value.symbol)).kind() else {
                continue;
            };
            let mut record = |span: Span, at| {
                if let Some(found) = self.occurrence_at(head.file, at)
                    && head.range.contains_range(found.span.range)
                {
                    added.entry(span.file).or_default().push(Occurrence {
                        span,
                        symbol: self.definition(found.symbol),
                        access: Access::Read,
                    });
                }
            };
            if let Some(family) = usage.family {
                record(family, head.range.start());
            }
            // Search inside the name. Asking about its end would scan
            // earlier occurrences before trying the left border.
            if !head.range.is_empty() {
                record(usage.kind, head.range.end() - TextSize::new(1));
            }
        }
        for (file, mut kinds) in added {
            let occurrences = self.occurrences.entry(file).or_default();
            occurrences.append(&mut kinds);
            occurrences.sort_by_key(|at| SpanKey::of(at.span));
            occurrences.dedup();
        }
    }

    /// A property with no declaration after it is not part of a checked
    /// statement. Match its written arguments for tools only, after even
    /// separately checked declarations have supplied their signatures.
    fn unattached_properties(&mut self, declared: &Facts) {
        let mut touched = HashSet::new();
        for property in declared.units.iter().flat_map(|unit| &unit.unattached) {
            let Some((symbol, directory)) = self.property_at(property) else {
                continue;
            };
            let file = property.span.file;
            touched.insert(file);
            let names = self.occurrences.entry(file).or_default();
            if let (Some(symbol), Some((span, _))) = (directory, &property.directory) {
                names.push(Occurrence {
                    span: *span,
                    symbol,
                    access: Access::Read,
                });
            }
            let callee = property.name.0;
            names.push(Occurrence {
                span: callee,
                symbol,
                access: Access::Read,
            });
            let Some(inside) = property.inside else {
                continue;
            };
            let Some(signature) = self.symbol(self.definition(symbol)).signature.clone() else {
                continue;
            };
            let params = &signature.params;
            let mut positions =
                (0..params.len()).filter(|&index| params[index].allows_position(index));
            let mut named = false;
            let arguments = property
                .arguments
                .iter()
                .map(|(span, kind, name)| {
                    let parameter = match kind {
                        ArgumentKind::Named => {
                            named = true;
                            name.as_ref().and_then(|name| {
                                params
                                    .iter()
                                    .position(|param| param.name.as_ref() == Some(name))
                            })
                        }
                        ArgumentKind::Positional if !named => positions
                            .next()
                            .or_else(|| params.iter().position(|p| p.rest)),
                        _ => None,
                    };
                    Argument {
                        span: *span,
                        kind: *kind,
                        parameters: parameter.into_iter().collect(),
                    }
                })
                .collect();
            self.calls.entry(file).or_default().push(Call {
                span: property.span,
                callee,
                symbol: Some(symbol),
                inside: Some(inside),
                signature: Arc::new(signature),
                instantiated: None,
                arguments,
            });
        }
        for file in touched {
            self.occurrences
                .get_mut(&file)
                .unwrap()
                .sort_by_key(|at| SpanKey::of(at.span));
            if let Some(calls) = self.calls.get_mut(&file) {
                calls.sort_by_key(|at| SpanKey::of(at.span));
            }
        }
    }

    /// Resolve each call's symbol, then fill in defaults from its declaration.
    fn merge_calls(&mut self, all: &[&Facts]) {
        let mut defaulted: HashMap<(*const Signature, SymbolId), Arc<Signature>> = HashMap::new();
        // Calls of one callable, which the checker gives signatures of
        // their own, share one.
        let mut shared: HashSet<Arc<Signature>> = HashSet::new();
        let mut share = |signature: Arc<Signature>| match shared.get(&*signature) {
            Some(known) => known.clone(),
            None => {
                shared.insert(signature.clone());
                signature
            }
        };
        let mut found = collect_column(all, |facts| &facts.calls);
        last_of_each(&mut found, |call| call.span);
        for call in found {
            if let Some(strings) = &call.strings {
                self.tables.record_strings(call.span, strings.clone());
            }
            let symbol = self
                .occurrence(call.callee)
                .map(|occurrence| occurrence.symbol);
            // Fill defaults from the symbol and intern the result once for
            // all calls with this signature and symbol.
            let signature = match symbol {
                Some(symbol) => defaulted
                    .entry((Arc::as_ptr(&call.signature), symbol))
                    .or_insert_with(|| share(with_defaults(&call.signature, self, symbol)))
                    .clone(),
                None => share(call.signature.clone()),
            };
            self.calls.entry(call.span.file).or_default().push(Call {
                span: call.span,
                callee: call.callee,
                symbol,
                inside: call.inside,
                signature,
                instantiated: call.instantiated.clone().map(&mut share),
                arguments: call.arguments.clone(),
            });
        }
    }

    /// The symbol `id` names.
    ///
    /// # Panics
    ///
    /// If `id` is not of this analysis.
    pub fn symbol(&self, id: SymbolId) -> &Symbol {
        &self.symbols[id.0 as usize]
    }

    /// Every symbol, with its identity, in order of identity.
    pub fn symbols(&self) -> impl Iterator<Item = (SymbolId, &Symbol)> {
        (0..).map(SymbolId).zip(&self.symbols)
    }

    /// Every occurrence of a symbol in `file`, in order of where it
    /// starts: for highlighting and semantic colouring.
    pub fn occurrences(&self, file: FileId) -> &[Occurrence] {
        self.occurrences.get(&file).map_or(&[], Vec::as_slice)
    }

    /// The primary occurrence at exactly this span. A cursor query can
    /// choose between adjacent names, but a recorded name identifies one.
    pub(crate) fn occurrence(&self, span: Span) -> Option<&Occurrence> {
        let occurrences = self.occurrences(span.file);
        let index = occurrences
            .binary_search_by_key(&SpanKey::of(span), |occurrence| {
                SpanKey::of(occurrence.span)
            })
            .ok()?;
        Some(&occurrences[index])
    }

    /// The occurrence at `offset` in `file`: the one whose name holds it,
    /// or ends at it, as a cursor just after a name is on it. An occurrence
    /// that holds it is taken before one that ends at it.
    pub fn occurrence_at(&self, file: FileId, offset: TextSize) -> Option<&Occurrence> {
        let occurrences = self.occurrences(file);
        let after =
            occurrences.partition_point(|occurrence| occurrence.span.range.start() <= offset);
        let before = &occurrences[..after];
        before
            .iter()
            .rev()
            .find(|occurrence| occurrence.span.range.contains(offset))
            .or_else(|| {
                before
                    .iter()
                    .rev()
                    .find(|occurrence| occurrence.span.range.end() == offset)
            })
    }

    /// Every occurrence of a symbol at the place of the occurrence at
    /// `offset` in `file`, as [`occurrence_at`](Self::occurrence_at) finds
    /// it: that one first, then the further ones there, in order of their
    /// symbols. A place names several symbols where a field read could
    /// have been written in several places, as `pkg.name` can when `pkg`
    /// is one of two objects, and where a name of a destructuring pattern
    /// declares a local and reads a field, as `name` in `let { name } =
    /// pkg` does. For go to definition, which offers each.
    pub fn occurrences_at(&self, file: FileId, offset: TextSize) -> Vec<&Occurrence> {
        let Some(first) = self.occurrence_at(file, offset) else {
            return Vec::new();
        };
        let mut found = vec![first];
        found.extend(self.more_at(first.span));
        found
    }

    /// The further occurrences at exactly `span`, in order of their
    /// symbols.
    fn more_at(&self, span: Span) -> &[Occurrence] {
        let more = self.further_occurrences(span.file);
        let start =
            more.partition_point(|occurrence| SpanKey::of(occurrence.span) < SpanKey::of(span));
        let end =
            more.partition_point(|occurrence| SpanKey::of(occurrence.span) <= SpanKey::of(span));
        &more[start..end]
    }

    /// Every further occurrence in `file`, in order of where it starts and
    /// then of its symbol: each at a place that
    /// [`occurrences`](Self::occurrences) has one at, which names another
    /// symbol there. See [`occurrences_at`](Self::occurrences_at).
    pub fn further_occurrences(&self, file: FileId) -> &[Occurrence] {
        self.more.get(&file).map_or(&[], Vec::as_slice)
    }

    /// Every occurrence of `symbol` in `file`, in order, further ones
    /// included: what highlighting a symbol shows.
    pub fn occurrences_of(
        &self,
        file: FileId,
        symbol: SymbolId,
    ) -> impl Iterator<Item = &Occurrence> {
        let mut found: Vec<&Occurrence> = self
            .occurrences(file)
            .iter()
            .chain(self.further_occurrences(file))
            .filter(|occurrence| occurrence.symbol == symbol)
            .collect();
        found.sort_by_key(|occurrence| SpanKey::of(occurrence.span));
        found.into_iter()
    }

    /// Every field linked to `field`, directly or through others, in
    /// order, without `field` itself: two fields are linked where a value
    /// with one was given a type with the other, as an argument, in a
    /// binding or a field with a written type, as a declared result, or
    /// in `Type{ … }`, so that a rename of one is a rename of the other.
    /// Empty for a symbol that is not a field, or is linked to none.
    pub fn linked_fields(&self, field: SymbolId) -> Vec<SymbolId> {
        match self.linked.get(&field) {
            Some(group) => self.groups[*group]
                .iter()
                .copied()
                .filter(|linked| *linked != field)
                .collect(),
            None => Vec::new(),
        }
    }

    /// Each place `field`, or a field linked to it, is reached in a way a
    /// rename could not follow, in order of the fields and then of the
    /// places: see [`Cold`]. Empty if there are none, so that a rename
    /// that follows the links reaches every use of the field.
    pub fn cold_places(&self, field: SymbolId) -> Vec<&ColdPlace> {
        // Both lists are in symbol order. Skip gaps without searching the
        // whole group for every place or copying its members first.
        let fields = self
            .linked
            .get(&field)
            .map_or(std::slice::from_ref(&field), |&group| {
                self.groups[group].as_slice()
            });
        let mut places = self.cold.as_slice();
        let mut found = Vec::new();
        for &member in fields {
            if places.is_empty() {
                break;
            }
            let start = places.partition_point(|place| place.field < member);
            places = &places[start..];
            while let Some((first, rest)) = places.split_first()
                && first.field == member
            {
                found.push(first);
                places = rest;
            }
        }
        found
    }

    /// The type of the expression at exactly `span`, or of the binding or
    /// parameter whose name is there: at a name read, the type the code
    /// knows it to have there, which narrowing can make other than its
    /// declared type.
    pub fn type_at(&self, span: Span) -> Option<&TypeText> {
        let types = self.types_in(span.file);
        let start = types.partition_point(|(at, _)| at.range.start() < span.range.start());
        types[start..]
            .iter()
            .take_while(|(at, _)| at.range.start() == span.range.start())
            .find(|(at, _)| at.range == span.range)
            .map(|(_, ty)| ty)
            .or_else(|| {
                let occurrence = self.occurrence(span)?;
                (occurrence.access == Access::Declaration)
                    .then(|| self.symbol(occurrence.symbol).ty.as_ref())
                    .flatten()
            })
    }

    /// The innermost expression whose type is known at `offset` in
    /// `file`, with its type.
    pub fn type_at_offset(&self, file: FileId, offset: TextSize) -> Option<(Span, &TypeText)> {
        self.types_in(file)
            .iter()
            .filter(|(span, _)| span.range.contains_inclusive(offset))
            .min_by_key(|(span, _)| span.range.len())
            .map(|(span, ty)| (*span, ty))
    }

    /// The types of `file`'s expressions, in order.
    fn types_in(&self, file: FileId) -> &[(Span, TypeText)] {
        let start = self.types.partition_point(|(span, _)| span.file < file);
        let end = self.types.partition_point(|(span, _)| span.file <= file);
        &self.types[start..end]
    }

    /// Each binding, parameter and result in `file` whose type was inferred
    /// and not written, with the place its hint belongs, in order.
    pub fn inlay_hints(&self, file: FileId) -> &[InlayHint] {
        self.hints.get(&file).map_or(&[], Vec::as_slice)
    }

    /// The declaration of the type of `symbol`, where its type is a
    /// declared one. For imported values, follow the name to the binding
    /// that supplied its type.
    pub fn type_definition(&self, symbol: SymbolId) -> Option<SymbolId> {
        self.symbol(self.definition(symbol)).type_definition
    }

    /// The symbol `symbol` stands for: what an `import` imports, followed
    /// through every import, or `symbol` itself. For go to definition,
    /// where go to declaration is `symbol`'s own.
    pub fn definition(&self, symbol: SymbolId) -> SymbolId {
        let mut at = symbol;
        // An import of an import: a chain, never a cycle, but bounded all
        // the same.
        for _ in 0..self.symbols.len() {
            match self.symbol(at).definition {
                Some(next) if next != at => at = next,
                _ => break,
            }
        }
        at
    }

    /// What implements `symbol`: for a trait, its `impl`s; for a trait's
    /// method, the methods of those `impl`s that implement it; for a type,
    /// its `impl` blocks, its trait's included. Empty for anything else.
    pub fn implementations(&self, symbol: SymbolId) -> Vec<Implementation> {
        let symbol = self.definition(symbol);
        let mut found = Vec::new();
        for info in &self.impls {
            if info.implements == Some(symbol) || info.ty == Some(symbol) {
                found.push(Implementation {
                    span: info.span,
                    method: None,
                });
            }
            for (method, member) in &info.methods {
                if *member == Some(symbol) {
                    found.push(Implementation {
                        span: self
                            .symbol(*method)
                            .declared
                            .first()
                            .copied()
                            .unwrap_or(info.span),
                        method: Some(*method),
                    });
                }
            }
        }
        found
    }

    /// Every call of something callable in `file`, in order of where it
    /// is.
    pub fn calls(&self, file: FileId) -> &[Call] {
        self.calls.get(&file).map_or(&[], Vec::as_slice)
    }

    /// The call whose parentheses, or block after them, hold `offset` in
    /// `file`, the innermost if several do, with the argument there and
    /// the parameter it fills: for signature help. Either end of the
    /// space between the parentheses is in them, as is anywhere inside
    /// the block, but not its braces. `None` if no call of something the
    /// checker found callable holds it.
    pub fn call_at(&self, file: FileId, offset: TextSize) -> Option<CallAt<'_>> {
        let (call, block) = self
            .calls(file)
            .iter()
            .filter_map(|call| {
                if let Some(inside) = call.inside
                    && inside.range.contains_inclusive(offset)
                {
                    return Some((call, None, inside.range.len()));
                }
                let block = call
                    .arguments
                    .last()
                    .filter(|argument| argument.kind == ArgumentKind::Block)?;
                let range = block.span.range;
                (range.start() < offset && offset < range.end()).then_some((
                    call,
                    Some(call.arguments.len() - 1),
                    range.len(),
                ))
            })
            .min_by_key(|(_, _, len)| *len)
            .map(|(call, block, _)| (call, block))?;
        let argument = block.or_else(|| {
            call.arguments.iter().position(|argument| {
                argument.kind != ArgumentKind::Block
                    && argument.span.range.contains_inclusive(offset)
            })
        });
        let parameter = match argument {
            Some(index) => call.arguments[index].parameters.first().copied(),
            None => next_parameter(call, offset),
        };
        Some(CallAt {
            call,
            argument,
            parameter,
        })
    }
}

/// The parameter of `call` that an argument written at `offset`, between
/// its arguments, would fill by position: the next of those that
/// positional arguments fill, after those the arguments before it fill,
/// or else its rest parameter. `None` after an argument given by name,
/// since one given by position cannot follow it.
fn next_parameter(call: &Call, offset: TextSize) -> Option<usize> {
    let params = &call.signature.params;
    let mut fill = (0..params.len()).filter(|&index| params[index].allows_position(index));
    // As in match_args, reserve the last positional parameter for the block.
    if call
        .arguments
        .last()
        .is_some_and(|argument| argument.kind == ArgumentKind::Block)
    {
        fill.next_back();
    }
    let mut next = 0;
    for argument in &call.arguments {
        if argument.kind == ArgumentKind::Block || argument.span.range.end() > offset {
            continue;
        }
        if argument.kind == ArgumentKind::Named {
            return None;
        }
        // A positional argument or spread fills successive parameters. It
        // can only reach the rest parameter once this iterator is exhausted.
        next += argument.parameters.len();
    }
    fill.nth(next)
        .or_else(|| params.iter().position(|param| param.rest))
}

#[cfg(test)]
impl Analysis {
    /// This analysis, as text, with each file named as `sources` names it
    /// rather than by its number: so that analyses of one program by
    /// requests that numbered its files differently, as a session and a
    /// one-shot function do, can be compared. Everything is shown in its
    /// order, symbols by their identifiers, except what is kept for each
    /// file, which is shown with files in order of their names: a tool
    /// asks for a file's, and never goes through the files in the order of
    /// their numbers.
    pub(crate) fn canonical(&self, sources: &SourceMap) -> String {
        use std::fmt::Write;

        let named = |text: String| with_file_names(&text, sources);
        let by_name = |files: &mut Vec<FileId>| {
            files.sort_by_key(|file| sources.file(*file).name().to_owned());
        };
        let per_file = |files: Vec<FileId>, of: &dyn Fn(FileId) -> String| {
            let mut files = files;
            by_name(&mut files);
            files
                .into_iter()
                .map(|file| format!("{}: {}\n", sources.file(file).name(), named(of(file))))
                .collect::<String>()
        };
        let mut text = String::new();
        for diagnostic in &self.diagnostics {
            let _ = writeln!(text, "{}", named(format!("{diagnostic:?}")));
        }
        let _ = writeln!(text, "symbols");
        for (id, symbol) in self.symbols() {
            let _ = writeln!(text, "{id:?} {}", named(format!("{symbol:?}")));
        }
        let occurrences = per_file(self.occurrences.keys().copied().collect(), &|file| {
            format!("{:?}", self.occurrences(file))
        });
        let more = per_file(self.more.keys().copied().collect(), &|file| {
            format!("{:?}", self.further_occurrences(file))
        });
        let _ = write!(text, "occurrences\n{occurrences}more\n{more}");
        let _ = writeln!(text, "linked {:?}", self.linked);
        let _ = writeln!(text, "groups {:?}", self.groups);
        let _ = writeln!(text, "cold {}", named(format!("{:?}", self.cold)));
        let mut files: Vec<FileId> = self.types.iter().map(|(span, _)| span.file).collect();
        files.dedup();
        let types = per_file(files, &|file| format!("{:?}", self.types_in(file)));
        let hints = per_file(self.hints.keys().copied().collect(), &|file| {
            format!("{:?}", self.inlay_hints(file))
        });
        let _ = write!(text, "types\n{types}hints\n{hints}");
        let _ = writeln!(text, "impls {}", named(format!("{:?}", self.impls)));
        let calls = per_file(self.calls.keys().copied().collect(), &|file| {
            format!("{:?}", self.calls(file))
        });
        let _ = write!(text, "calls\n{calls}");
        let _ = write!(
            text,
            "completion\n{}",
            named(self.tables.canonical(&|files| by_name(files)))
        );
        text
    }
}

/// `text`, the `Debug` of something holding [`FileId`]s, with each shown
/// by the name `sources` gives its file instead.
#[cfg(test)]
pub(crate) fn with_file_names(text: &str, sources: &SourceMap) -> String {
    replace_numbered(text, "FileId(", |id| {
        format!("<{}>", sources.file(FileId::from_index(id)).name())
    })
}

/// `text` with each `prefix` followed by a number and `)` replaced by what
/// `with` gives for the number.
#[cfg(test)]
fn replace_numbered(text: &str, prefix: &str, with: impl Fn(u32) -> String) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find(prefix) {
        out.push_str(&rest[..at]);
        let after = &rest[at + prefix.len()..];
        let digits = after.len() - after.trim_start_matches(|c: char| c.is_ascii_digit()).len();
        match after[digits..].strip_prefix(')') {
            Some(tail) if digits > 0 => {
                out.push_str(&with(after[..digits].parse().expect("a number")));
                rest = tail;
            }
            _ => {
                out.push_str(prefix);
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

// An analysis is plain data, which tools share between threads.
const _: fn() = {
    fn shared<T: Send + Sync>() {}
    fn analysis() {
        shared::<Analysis>();
    }
    analysis
};

/// Where each file comes in the order the request found its files, which
/// is what puts places in different files, and the symbols declared at
/// them, in order, rather than the numbers the files were given: see
/// [`Modules::set_order`](gcsl2_check::Modules::set_order).
#[derive(Default)]
struct Places(HashMap<FileId, u32>);

impl Places {
    /// The places of the files of `order`, each at its first.
    fn new(order: &[FileId]) -> Self {
        let mut places = HashMap::with_capacity(order.len());
        for (place, file) in (0..).zip(order) {
            places.entry(*file).or_insert(place);
        }
        Self(places)
    }

    /// Where `file` comes: after every file of the order if it is not one
    /// of them, as the language's prelude is not.
    fn of(&self, file: FileId) -> (u32, FileId) {
        (self.0.get(&file).copied().unwrap_or(u32::MAX), file)
    }

    /// Where `span` comes: by its file, then where it starts and ends.
    fn span(&self, span: Span) -> ((u32, FileId), TextSize, TextSize) {
        (self.of(span.file), span.range.start(), span.range.end())
    }
}

/// Give each symbol its final number before merging the facts about it.
/// All declarations in a file occupy one consecutive run, ordered by
/// span and name, even when the file numbers differ from request order.
/// Most lookups are then small local searches with no name hashing.
struct SymbolIndex<'a> {
    keys: Vec<&'a SymbolKey>,
    starts: Vec<u32>,
    files: Vec<std::ops::Range<usize>>,
    other: HashMap<&'a SymbolKey, usize>,
}

impl<'a> SymbolIndex<'a> {
    fn resolve(all: &[&'a Facts], places: &Places, sources: &SourceMap) -> (Self, Vec<Symbol>) {
        // The stable sort preserves declaration, program, then answer
        // precedence within a key. No intermediate SymbolFact is cloned.
        let mut sorted = collect_column(all, |facts| &facts.symbols);
        sorted.sort_by_cached_key(|fact| fact.key.ordered_by(|file| places.of(file)));
        let groups = || sorted.chunk_by(|a, b| a.key == b.key);
        let mut result = Self {
            keys: Vec::with_capacity(sorted.len()),
            starts: Vec::with_capacity(sorted.len()),
            files: vec![0..0; sources.len()],
            other: HashMap::new(),
        };
        for (index, group) in groups().enumerate() {
            let key = &group[0].key;
            if let SymbolKey::At { span, .. } = key
                && let Some(range) = result.files.get_mut(span.file.index() as usize)
            {
                if range.end == 0 {
                    range.start = index;
                }
                range.end = index + 1;
                result.starts.push(span.start);
            } else {
                result.other.insert(key, index);
                result.starts.push(0);
            }
            result.keys.push(key);
        }
        let mut symbols = Vec::with_capacity(result.keys.len());
        let mut comments = vec![None; sources.len()];
        for group in groups() {
            // Prefer the first typed fact from the symbol's owner. Otherwise
            // keep the first declaration and fill in its first known type.
            // A new type replaces any provisional signature too.
            let owner = group.iter().position(|f| f.owned && f.ty.is_some());
            let fact = group[owner.unwrap_or(0)];
            let typed = owner
                .or_else(|| group.iter().position(|f| f.ty.is_some()))
                .unwrap_or(0);
            let mut declared = group[0].declared.clone();
            for other in &group[1..] {
                if other.declared != group[0].declared {
                    declared.extend_from_slice(&other.declared);
                }
            }
            declared.sort_by_key(|span| places.span(*span));
            declared.dedup();
            let head = group.iter().find_map(|fact| fact.head.clone());
            let documentation = declared.first().and_then(|span| {
                let has_comments = comments.get_mut(span.file.index() as usize)?;
                let text = sources.file(span.file).text();
                if !*has_comments.get_or_insert_with(|| text.contains('#')) {
                    return None;
                }
                let start = head
                    .as_ref()
                    .and_then(|head| head.properties.first().copied().or(head.kind))
                    .filter(|at| at.file == span.file && at.range.start() <= span.range.start());
                documentation(text, *span, &fact.name, start)
            });
            symbols.push(Symbol {
                documentation,
                head,
                type_definition: group[typed]
                    .type_definition
                    .as_ref()
                    .and_then(|key| result.id(key)),
                definition: fact
                    .definition
                    .as_ref()
                    .and_then(|key| result.id(key))
                    .or_else(|| group.iter().find_map(|f| result.id(f.definition.as_ref()?))),
                name: fact.name.clone(),
                role: fact.role,
                declared,
                ty: group[typed].ty.clone(),
                signature: group[typed..]
                    .iter()
                    .find_map(|f| f.signature.as_deref())
                    .cloned(),
            });
        }
        (result, symbols)
    }

    fn id(&self, key: &SymbolKey) -> Option<SymbolId> {
        self.get(key)
            .map(|index| SymbolId(u32::try_from(index).expect("fewer than 2 ** 32 symbols")))
    }

    fn get(&self, key: &SymbolKey) -> Option<usize> {
        if let SymbolKey::At { span, .. } = key
            && let Some(range) = self.files.get(span.file.index() as usize)
        {
            let at = self.starts[range.clone()].binary_search(&span.start).ok()?;
            let index = range.start + at;
            if self.keys[index] == key {
                return Some(index);
            }
            // Several names can be declared together, for example the
            // type parameters of an impl. Resolve ties by the full key.
            self.keys[range.clone()]
                .binary_search(&key)
                .ok()
                .map(|i| range.start + i)
        } else {
            self.other.get(key).copied()
        }
    }
}

type Occurrences = BTreeMap<FileId, Vec<Occurrence>>;

impl SymbolIndex<'_> {
    fn occurrences(&self, all: &[&Facts]) -> (Occurrences, Occurrences) {
        let id = |key: &SymbolKey| self.id(key);
        // Both columns are ordered by span. Keep further occurrences
        // beside their primary so a later primary replaces the entire
        // answer at this span, even when it has no further occurrences.
        let mut found = Vec::with_capacity(all.iter().map(|facts| facts.occurrences.len()).sum());
        for facts in all {
            let mut more = facts.more.as_slice();
            for occurrence in &facts.occurrences {
                let count = more
                    .iter()
                    .take_while(|other| other.span == occurrence.span)
                    .count();
                let (extra, rest) = more.split_at(count);
                found.push((occurrence, extra));
                more = rest;
            }
            debug_assert!(more.is_empty(), "further occurrences have a primary");
        }
        last_of_each(&mut found, |(occurrence, _)| occurrence.span);
        let mut occurrences: BTreeMap<FileId, Vec<Occurrence>> = BTreeMap::new();
        let mut more = Occurrences::new();
        for group in found.chunk_by(|a, b| a.0.span.file == b.0.span.file) {
            let mut file = Vec::with_capacity(group.len());
            // A part of a dotted declaration whose binding was never made,
            // because it is wrong, names nothing.
            for (occurrence, extras) in group {
                let Some(primary) = id(&occurrence.symbol) else {
                    continue;
                };
                file.push(Occurrence {
                    span: occurrence.span,
                    symbol: primary,
                    access: occurrence.access,
                });
                for other in *extras {
                    if let Some(symbol) = id(&other.symbol)
                        && symbol != primary
                    {
                        more.entry(other.span.file).or_default().push(Occurrence {
                            span: other.span,
                            symbol,
                            access: other.access,
                        });
                    }
                }
            }
            if !file.is_empty() {
                occurrences.insert(group[0].0.span.file, file);
            }
        }
        for found in more.values_mut() {
            found.sort_by_key(|occurrence| (SpanKey::of(occurrence.span), occurrence.symbol));
            found.dedup();
        }
        (occurrences, more)
    }

    fn field_groups(&self, all: &[&Facts]) -> (BTreeMap<SymbolId, usize>, Vec<Vec<SymbolId>>) {
        let id = |key: &SymbolKey| self.id(key);
        // Symbol numbers are dense. A missing parent marks a symbol with
        // no links. Avoid the temporary table entirely for unlinked programs.
        if all.iter().all(|facts| facts.links.is_empty()) {
            return Default::default();
        }
        let mut parent = vec![None; self.keys.len()];
        fn root(parent: &mut [Option<SymbolId>], mut at: SymbolId) -> SymbolId {
            while let Some(up) = parent[at.0 as usize] {
                if up == at {
                    break;
                }
                parent[at.0 as usize] = parent[up.0 as usize];
                at = up;
            }
            at
        }
        for (a, b) in all.iter().flat_map(|facts| &facts.links) {
            let (Some(a), Some(b)) = (id(a), id(b)) else {
                continue;
            };
            if a == b {
                continue;
            }
            parent[a.0 as usize].get_or_insert(a);
            parent[b.0 as usize].get_or_insert(b);
            let (a, b) = (root(&mut parent, a), root(&mut parent, b));
            if a != b {
                // The smaller identity is the root, whatever the order.
                let (low, high) = if a < b { (a, b) } else { (b, a) };
                parent[high.0 as usize] = Some(low);
            }
        }
        let mut groups: Vec<Vec<SymbolId>> = Vec::new();
        let mut linked: BTreeMap<SymbolId, usize> = BTreeMap::new();
        // Walking in symbol order visits the smallest member (the root)
        // of each group before the other members need its group number.
        for i in 0..parent.len() {
            if parent[i].is_none() {
                continue;
            }
            let member = SymbolId(u32::try_from(i).expect("valid symbol number"));
            let top = root(&mut parent, member);
            let group = if member == top {
                groups.push(Vec::new());
                groups.len() - 1
            } else {
                linked[&top]
            };
            groups[group].push(member);
            linked.insert(member, group);
        }
        (linked, groups)
    }
}

/// Gather just one kind of fact at a time, borrowing the checker's
/// answers. Relative order matters whenever two facts overlap.
fn collect_column<'a, T>(all: &[&'a Facts], column: impl Fn(&Facts) -> &[T]) -> Vec<&'a T> {
    let mut found = Vec::with_capacity(all.iter().map(|facts| column(facts).len()).sum());
    for facts in all {
        found.extend(column(facts));
    }
    found
}

fn merged_hints(all: &[&Facts]) -> BTreeMap<FileId, Vec<InlayHint>> {
    let mut found = collect_column(all, |facts| &facts.hints);
    last_of_each(&mut found, |hint| hint.at);
    let mut hints: BTreeMap<FileId, Vec<InlayHint>> = BTreeMap::new();
    for hint in found {
        hints.entry(hint.at.file).or_default().push(InlayHint {
            at: hint.at,
            kind: hint.kind,
            ty: hint.ty.clone(),
        });
    }
    hints
}

/// `signature`, a call's of `symbol`, with the defaults, as written, of
/// the parameters that the signature of what `symbol` stands for gives,
/// parameter for parameter, by name.
fn with_defaults(
    signature: &Arc<Signature>,
    analysis: &Analysis,
    symbol: SymbolId,
) -> Arc<Signature> {
    let declared = analysis
        .symbol(analysis.definition(symbol))
        .signature
        .as_ref();
    let Some(declared) =
        declared.filter(|declared| declared.params.len() == signature.params.len())
    else {
        return signature.clone();
    };
    let mut filled = None;
    for (index, (param, written)) in signature.params.iter().zip(&declared.params).enumerate() {
        if param.has_default
            && param.default.is_none()
            && param.name == written.name
            && let Some(default) = &written.default
        {
            let filled = filled.get_or_insert_with(|| Signature::clone(signature));
            filled.params[index].default = Some(default.clone());
        }
    }
    filled.map_or_else(|| signature.clone(), Arc::new)
}

/// Keeps, of `facts`, in the order they were added, each about the place
/// `place` gives, the last about each place, in the order of the places.
fn last_of_each<T>(facts: &mut Vec<T>, place: impl Fn(&T) -> Span) {
    last_by_key(facts, |fact| SpanKey::of(place(fact)));
}

/// Stable ordering with the most recent answer for each key.
pub(crate) fn last_by_key<T, K: Ord>(facts: &mut Vec<T>, key: impl Fn(&T) -> K) {
    // Stable, so that facts about one place stay in the order added.
    facts.sort_by_key(&key);
    // Of two about one place, the later is given, and is dropped: it
    // takes the earlier's place first.
    facts.dedup_by(|later, kept| {
        let same = key(later) == key(kept);
        if same {
            std::mem::swap(later, kept);
        }
        same
    });
}

/// A declaration span covers just the last name in a path. Follow
/// the checker's spelling backwards from it, taking quoted names as
/// whole parts even when they themselves contain dots or colons.
fn written_name<'a>(text: &'a str, span: Span, name: &str) -> Option<&'a str> {
    let mut name = name.split_once('@').map_or(name, |(_, name)| name);
    let end = usize::from(span.range.end());
    let mut prefix = text.get(..usize::from(span.range.start()))?;
    let mut part = text.get(prefix.len()..end)?;
    loop {
        let plain = part.strip_prefix('`').and_then(|p| p.strip_suffix('`'));
        name = name.strip_suffix(plain.unwrap_or(part))?;
        if name.is_empty() {
            return Some(&text[prefix.len()..end]);
        }
        let separator = if name.ends_with('.') { "." } else { "::" };
        name = name.strip_suffix(separator)?;
        let before = prefix.trim_end().strip_suffix(separator)?.trim_end();
        if let Some(quoted) = before.strip_suffix('`') {
            (prefix, part) = before.split_at(quoted.rfind('`')?);
        } else {
            part = name.rsplit(['.', ':']).next()?;
            prefix = before.strip_suffix(part)?;
        }
    }
}

/// The comment lines written directly above the line where `span`
/// starts in `text`, without their `#`s: a symbol's
/// documentation. Only a name that its line starts with, after words such
/// as `fn`, `let mut` or `export type`, has any: a parameter, or a field
/// of an object type written on one line, is not what the comment above
/// its line is about.
/// `This`, declared at its trait's name, is not what the trait's comment
/// is about either.
fn documentation(text: &str, span: Span, name: &str, start: Option<Span>) -> Option<String> {
    let end = usize::from(span.range.end());
    // A comment above `fn dev.peios.build` describes `build`, not the
    // namespace shared by every declaration starting with `dev`.
    if text.get(end..)?.starts_with('.') {
        return None;
    }
    let written = written_name(text, span, name)?;
    // Search back only as far as the first punctuation. A wide object
    // on a line can have thousands of fields, none of which should scan
    // all the fields before it to find the start of the line.
    let prefix = &text[..start.map_or(end - written.len(), |span| usize::from(span.range.start()))];
    let before_words =
        |s: &str| s.rfind(|c: char| c == '\n' || !(c.is_alphabetic() || c.is_whitespace()));
    let mut boundary = before_words(prefix)?;
    if prefix.as_bytes()[boundary] == b'"' {
        // A quoted provider is the one exception to the words-only rule.
        let before = prefix[..boundary]
            .strip_suffix("\"host")
            .or_else(|| prefix[..boundary].strip_suffix("\"builtin"))?;
        boundary = before_words(before)?;
        if before[boundary..].split_whitespace().next_back() != Some("extern") {
            return None;
        }
    }
    if prefix.as_bytes()[boundary] != b'\n' {
        return None;
    }
    let line_start = boundary + 1;
    let mut lines = Vec::new();
    for line in text[..line_start].lines().rev() {
        let line = line.trim();
        match line.strip_prefix('#') {
            Some(comment) if !comment.starts_with('[') => {
                lines.push(comment.strip_prefix(' ').unwrap_or(comment));
            }
            _ => break,
        }
    }
    if lines.is_empty() {
        return None;
    }
    lines.reverse();
    Some(lines.join("\n"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use gcsl2_check::facts::SymbolFact;

    fn named(file: FileId, name: &str) -> SymbolFact {
        let span = SpanKey {
            file,
            start: 0,
            end: 1,
        };
        SymbolFact {
            key: SymbolKey::At {
                span,
                name: name.into(),
            },
            name: name.into(),
            role: Role::TypeParameter,
            declared: vec![span.span()],
            ty: None,
            signature: None,
            type_definition: None,
            definition: None,
            head: None,
            owned: false,
        }
    }

    #[test]
    fn symbol_lookup_distinguishes_names_at_one_span_in_request_order() {
        let mut sources = SourceMap::new();
        let second = sources.add("second", "x");
        let first = sources.add("first", "y");
        let a = named(first, "A");
        let b = named(first, "B");
        let c = named(second, "A");
        let facts = Facts {
            symbols: vec![c.clone(), b.clone(), a.clone(), b.clone()],
            ..Facts::default()
        };
        let places = Places::new(&[first, second]);
        let (index, symbols) = SymbolIndex::resolve(&[&facts], &places, &sources);
        assert_eq!(symbols.len(), 3);
        assert_eq!(index.id(&a.key), Some(SymbolId(0)));
        assert_eq!(index.id(&b.key), Some(SymbolId(1)));
        assert_eq!(index.id(&c.key), Some(SymbolId(2)));
        assert_eq!(index.id(&named(first, "C").key), None);
    }

    #[test]
    fn the_last_primary_replaces_further_occurrences_even_if_it_names_the_same_symbol() {
        use gcsl2_check::facts::OccurrenceFact;
        let mut sources = SourceMap::new();
        let file = sources.add("module", "x");
        let primary = named(file, "a");
        let old = named(file, "b");
        let new = named(file, "c");
        let at = |symbol: &SymbolFact| OccurrenceFact {
            span: symbol.declared[0],
            access: Access::Read,
            symbol: symbol.key.clone(),
        };
        let facts = Facts {
            symbols: vec![primary.clone(), old.clone(), new.clone()],
            occurrences: vec![at(&primary)],
            more: vec![at(&old)],
            ..Facts::default()
        };
        let mut answer = Facts {
            occurrences: vec![at(&primary)],
            ..Facts::default()
        };
        let (index, _) = SymbolIndex::resolve(&[&facts], &Places::new(&[file]), &sources);
        let (_, further) = index.occurrences(&[&facts, &answer]);
        assert!(further.is_empty());
        answer.more = vec![at(&new), at(&new)];
        let (_, further) = index.occurrences(&[&facts, &answer]);
        assert_eq!(further[&file].len(), 1);
        assert_eq!(Some(further[&file][0].symbol), index.id(&new.key));
    }

    #[test]
    fn first_typed_owner_supersedes_provisional_facts_and_keeps_the_import() {
        let mut sources = SourceMap::new();
        let file = sources.add("module", "x");
        let ty = |name: &str| TypeText {
            full: name.into(),
            widened: name.into(),
        };
        let target = named(file, "target");
        let mut provisional = named(file, "x");
        provisional.definition = Some(target.key.clone());
        provisional.ty = Some(ty("Any"));
        provisional.signature = Some(Box::new(Signature {
            type_params: Vec::new(),
            params: Vec::new(),
            result: ty("Any"),
            ordered: false,
            throws: None,
        }));
        let mut winner = named(file, "x");
        winner.owned = true;
        winner.ty = Some(ty("Int"));
        let later = SymbolFact {
            ty: Some(ty("String")),
            ..winner.clone()
        };
        let facts = Facts {
            symbols: vec![target.clone(), provisional, winner.clone(), later],
            ..Facts::default()
        };
        let (index, symbols) = SymbolIndex::resolve(&[&facts], &Places::new(&[file]), &sources);
        let symbol = &symbols[index.get(&winner.key).unwrap()];
        assert_eq!(symbol.ty, Some(ty("Int")));
        assert_eq!(symbol.signature, None);
        assert_eq!(symbol.definition, index.id(&target.key));
        assert_eq!(symbol.declared, winner.declared);
    }
}
