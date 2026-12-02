//! What checking learned about a program, for tools: the symbol each name
//! refers to, where each symbol is declared, the types of what the code
//! names and computes, and what each call calls, for signature help. See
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
//! what each top-level definition's answer found, a later fact about a
//! place replacing an earlier one.
//!
//! It holds no types and no syntax: types are shown as text when the facts
//! are finished, and places are a file and a range, as diagnostics' are.
//! So it can be sent and shared between threads, and outlives the request
//! that made it. Merging moves the facts, rather than copying them, and
//! sorts each kind in place, so that few are held twice at once.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;

pub use gcsl2_check::facts::{
    Access, Argument, ArgumentKind, HintKind, Param, Role, Signature, Throws, TypeText,
};
use gcsl2_check::facts::{
    CallFact, Facts, OccurrenceFact, ProgramFacts, SpanKey, SymbolFact, SymbolKey,
};
use gcsl2_diagnostics::{Diagnostic, FileId, SourceMap, Span, TextSize};

/// What checking a program learned: its diagnostics, and the facts tools
/// need about what its code names and computes, made by
/// [`analyze_module`](crate::analyze_module) and
/// [`analyze_file`](crate::analyze_file). It holds no types and no
/// syntax, so it can be shared between threads and outlives the request
/// that made it. Facts come from every computation that checked part of
/// the program: what the program declares, what its own computation
/// found, then what each top-level definition's answer found, a later
/// fact about a place replacing an earlier one.
#[derive(Debug, Default)]
pub struct Analysis {
    /// The problems found, exactly as the matching check gives them.
    pub diagnostics: Vec<Diagnostic>,
    /// Each symbol, by its identity.
    symbols: Vec<Symbol>,
    /// Each file's occurrences, in order of where they start.
    occurrences: BTreeMap<FileId, Vec<Occurrence>>,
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
/// declared, files by their [`FileId`]s, so two analyses give one program
/// the same only if their source maps gave its files the same
/// identifiers, and an edit renumbers them.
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
    /// parts are merged, each part's first name, in order.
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
    /// The declaration of its type, where its type is a declared one, or
    /// one and `none`.
    type_definition: Option<SymbolId>,
    /// What it stands for, if it is another name for a symbol declared
    /// elsewhere: what an `import` imports.
    definition: Option<SymbolId>,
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
        let mut declared = owned(facts.declared);
        let impls = std::mem::take(&mut declared.impls);
        let mut all = Vec::with_capacity(facts.answers.len() + 2);
        all.push(declared);
        all.push(facts.program);
        all.extend(facts.answers.into_iter().map(owned));
        let mut merged = Merged::with_room(&all);
        for facts in all {
            merged.add(facts);
        }
        merged.finish(diagnostics, &impls, sources)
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

    /// Every occurrence of `symbol` in `file`, in order: what highlighting
    /// a symbol shows.
    pub fn occurrences_of(
        &self,
        file: FileId,
        symbol: SymbolId,
    ) -> impl Iterator<Item = &Occurrence> {
        self.occurrences(file)
            .iter()
            .filter(move |occurrence| occurrence.symbol == symbol)
    }

    /// The type of the expression at exactly `span`, or of the binding or
    /// parameter whose name is there: at a name read, the type the code
    /// knows it to have there, which narrowing can make other than its
    /// declared type.
    pub fn type_at(&self, span: Span) -> Option<&TypeText> {
        let types = self.types_in(span.file);
        // A file with no expression's type, as the prelude has none, has
        // none for its declarations either, as it always has: whether it
        // should is for a later change to say.
        if types.is_empty() {
            return None;
        }
        let start = types.partition_point(|(at, _)| at.range.start() < span.range.start());
        types[start..]
            .iter()
            .take_while(|(at, _)| at.range.start() == span.range.start())
            .find(|(at, _)| at.range == span.range)
            .map(|(_, ty)| ty)
            .or_else(|| {
                let occurrence = self
                    .occurrences(span.file)
                    .iter()
                    .find(|occurrence| occurrence.span == span)?;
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
    /// declared one: for go to type definition.
    pub fn type_definition(&self, symbol: SymbolId) -> Option<SymbolId> {
        self.symbol(symbol).type_definition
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
                let (index, block) = call
                    .arguments
                    .iter()
                    .enumerate()
                    .rfind(|(_, argument)| argument.kind == ArgumentKind::Block)?;
                let range = block.span.range;
                (range.start() < offset && offset < range.end()).then_some((
                    call,
                    Some(index),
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
    let positional: Vec<usize> = (0..params.len())
        .filter(|index| !params[*index].has_default && !params[*index].rest)
        .collect();
    // The block after the arguments, if there is one, fills the last.
    let block = positional.last().copied().filter(|_| {
        call.arguments
            .iter()
            .any(|argument| argument.kind == ArgumentKind::Block)
    });
    let fill: Vec<usize> = positional
        .into_iter()
        .filter(|index| Some(*index) != block)
        .collect();
    let mut next = 0;
    for argument in &call.arguments {
        if argument.kind == ArgumentKind::Block || argument.span.range.end() > offset {
            continue;
        }
        if argument.kind == ArgumentKind::Named {
            return None;
        }
        next += argument
            .parameters
            .iter()
            .filter(|index| fill.contains(index))
            .count();
    }
    fill.get(next)
        .copied()
        .or_else(|| params.iter().position(|param| param.rest))
}

// An analysis is plain data, which tools share between threads.
const _: fn() = {
    fn shared<T: Send + Sync>() {}
    fn analysis() {
        shared::<Analysis>();
    }
    analysis
};

/// The facts of `facts`, taken from it if nothing else holds them, as
/// nothing does once the check that made them is dropped.
fn owned(facts: Arc<Facts>) -> Facts {
    Arc::try_unwrap(facts).unwrap_or_else(|shared| (*shared).clone())
}

/// Facts being merged: see [`Analysis::new`].
#[derive(Default)]
struct Merged {
    /// Where in `known` each symbol is, by its key, in their order.
    symbols: BTreeMap<SymbolKey, usize>,
    /// What is known of each symbol, in the order found, and whether a
    /// computation that declared or checked it gave its type, which no
    /// later fact replaces: apart from `symbols`, so that the map moves
    /// only places.
    known: Vec<Option<(SymbolFact, bool)>>,
    /// Each fact about a place, in the order added, which a later one
    /// about the same place replaces: see [`last_of_each`].
    occurrences: Vec<OccurrenceFact>,
    types: Vec<(Span, TypeText)>,
    hints: Vec<gcsl2_check::facts::HintFact>,
    calls: Vec<CallFact>,
}

impl Merged {
    /// Facts being merged, with room for every fact about a place in
    /// `all`, which are merged into lists made once, not grown.
    fn with_room(all: &[Facts]) -> Self {
        let room = |count: fn(&Facts) -> usize| all.iter().map(count).sum();
        Self {
            occurrences: Vec::with_capacity(room(|facts| facts.occurrences.len())),
            types: Vec::with_capacity(room(|facts| facts.types.len())),
            hints: Vec::with_capacity(room(|facts| facts.hints.len())),
            calls: Vec::with_capacity(room(|facts| facts.calls.len())),
            ..Self::default()
        }
    }

    /// Adds `facts`, which replace what is known of each place they are
    /// about, and add to what is known of each symbol.
    fn add(&mut self, facts: Facts) {
        for fact in facts.symbols {
            let found = self.symbols.get(&fact.key).copied();
            match found.and_then(|index| self.known[index].as_mut()) {
                None => {
                    let settled = fact.owned && fact.ty.is_some();
                    self.symbols.insert(fact.key.clone(), self.known.len());
                    self.known.push(Some((fact, settled)));
                }
                Some((known, settled)) => {
                    // What the computation that declared or checked it
                    // knows of it is the most: one that checked a
                    // definition knows its type, and its defaults, where
                    // one that only declared it, or read it, does not.
                    if fact.owned && fact.ty.is_some() && !*settled {
                        *settled = true;
                        let mut declared = std::mem::take(&mut known.declared);
                        let definition = known.definition.take();
                        declared.extend(fact.declared.iter().copied());
                        *known = fact;
                        declared.sort_by_key(|span| SpanKey::of(*span));
                        declared.dedup();
                        known.declared = declared;
                        known.definition = known.definition.take().or(definition);
                        continue;
                    }
                    for span in &fact.declared {
                        if !known.declared.contains(span) {
                            known.declared.push(*span);
                        }
                    }
                    known.declared.sort_by_key(|span| SpanKey::of(*span));
                    if known.ty.is_none() && fact.ty.is_some() {
                        known.ty = fact.ty;
                        known.signature = fact.signature;
                        known.type_definition = fact.type_definition;
                    } else if known.signature.is_none() {
                        known.signature = fact.signature;
                    }
                    if known.definition.is_none() {
                        known.definition = fact.definition;
                    }
                }
            }
        }
        self.occurrences.extend(facts.occurrences);
        self.types.extend(facts.types);
        self.hints.extend(facts.hints);
        self.calls.extend(facts.calls);
    }

    /// The analysis these facts make, with `diagnostics`, and `impls`,
    /// those declaring the program found. Each symbol's documentation is
    /// read from `sources`.
    fn finish(
        self,
        diagnostics: Vec<Diagnostic>,
        impls: &[gcsl2_check::facts::ImplFact],
        sources: &SourceMap,
    ) -> Analysis {
        let mut known = self.known;
        let ids: HashMap<&SymbolKey, SymbolId> = self
            .symbols
            .keys()
            .enumerate()
            .map(|(index, key)| {
                (
                    key,
                    SymbolId(u32::try_from(index).expect("fewer than 2 ** 32 symbols")),
                )
            })
            .collect();
        let id = |key: &SymbolKey| ids.get(key).copied();
        // Each kind of fact about places in turn, the facts merged let go
        // as the analysis's are made, so that few are held twice at once.
        let mut types = self.types;
        last_of_each(&mut types, |(span, _)| *span);
        let mut found = self.occurrences;
        last_of_each(&mut found, |occurrence| occurrence.span);
        let mut occurrences: BTreeMap<FileId, Vec<Occurrence>> = BTreeMap::new();
        for occurrence in found {
            // A part of a dotted declaration whose binding was never made,
            // because it is wrong, names nothing.
            if let Some(symbol) = id(&occurrence.symbol) {
                let span = occurrence.span;
                occurrences.entry(span.file).or_default().push(Occurrence {
                    span,
                    symbol,
                    access: occurrence.access,
                });
            }
        }
        let mut found = self.hints;
        last_of_each(&mut found, |hint| hint.at);
        let mut hints: BTreeMap<FileId, Vec<InlayHint>> = BTreeMap::new();
        for hint in found {
            hints.entry(hint.at.file).or_default().push(InlayHint {
                at: hint.at,
                kind: hint.kind,
                ty: hint.ty,
            });
        }
        let symbols = self
            .symbols
            .values()
            .map(|index| known[*index].take().expect("each symbol once").0)
            .map(|fact| Symbol {
                documentation: fact
                    .declared
                    .first()
                    .and_then(|span| documentation(sources, *span, &fact.name)),
                type_definition: fact.type_definition.as_ref().and_then(id),
                definition: fact.definition.as_ref().and_then(id),
                name: fact.name,
                role: fact.role,
                declared: fact.declared,
                ty: fact.ty,
                signature: fact.signature.map(|signature| *signature),
            })
            .collect();
        drop(known);
        let impls = impls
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
        let mut analysis = Analysis {
            diagnostics,
            symbols,
            occurrences,
            types,
            hints,
            impls,
            calls: BTreeMap::new(),
        };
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
        let mut found = self.calls;
        last_of_each(&mut found, |call| call.span);
        for call in found {
            let symbol = analysis
                .occurrences(call.callee.file)
                .binary_search_by_key(&SpanKey::of(call.callee), |occurrence| {
                    SpanKey::of(occurrence.span)
                })
                .ok()
                .map(|index| analysis.occurrences(call.callee.file)[index].symbol);
            // The defaults a call's type does not hold, from the signature
            // of the symbol it calls.
            let signature = match symbol {
                Some(symbol) => defaulted
                    .entry((Arc::as_ptr(&call.signature), symbol))
                    .or_insert_with(|| with_defaults(&call.signature, &analysis, symbol))
                    .clone(),
                None => call.signature,
            };
            analysis
                .calls
                .entry(call.span.file)
                .or_default()
                .push(Call {
                    span: call.span,
                    callee: call.callee,
                    symbol,
                    inside: call.inside,
                    signature: share(signature),
                    instantiated: call.instantiated.map(&mut share),
                    arguments: call.arguments,
                });
        }
        analysis
    }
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
    // Stable, so that facts about one place stay in the order added.
    facts.sort_by_key(|fact| SpanKey::of(place(fact)));
    // Of two about one place, the later is given, and is dropped: it
    // takes the earlier's place first.
    facts.dedup_by(|later, kept| {
        let same = place(later) == place(kept);
        if same {
            std::mem::swap(later, kept);
        }
        same
    });
}

/// The comment lines written directly above the line where `span`
/// starts, in its file of `sources`, without their `#`s: a symbol's
/// documentation. Only a name that its line starts with, after words such
/// as `fn`, `let mut` or `export type`, has any: a parameter, or a field
/// of an object type written on one line, is not what the comment above
/// its line is about.
/// `This`, declared at its trait's name, is not what the trait's comment
/// is about either.
fn documentation(sources: &SourceMap, span: Span, name: &str) -> Option<String> {
    if span.file.index() as usize >= sources.len() {
        return None;
    }
    let text = sources.file(span.file).text();
    if !text
        .get(usize::from(span.range.start())..usize::from(span.range.end()))
        .is_some_and(|written| name.ends_with(written))
    {
        return None;
    }
    let start = usize::from(span.range.start()).min(text.len());
    let line_start = text[..start].rfind('\n').map_or(0, |at| at + 1);
    if !text[line_start..start]
        .chars()
        .all(|c| c.is_alphabetic() || c.is_whitespace())
    {
        return None;
    }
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
