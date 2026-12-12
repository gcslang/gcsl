//! What checking learns about a program, kept for tools.
//!
//! Checking works out what every name refers to and the type of every
//! expression, and then keeps only diagnostics. A computation that checks
//! with a recorder, as one over a [`Declared`](crate::Declared) made with
//! [`Declared::recording`](crate::Declared::recording) does, keeps those
//! facts too, and gives them as [`Facts`]: plain data, which holds no
//! types and no syntax, and which can be sent between threads and merged
//! with the facts of other computations. A checker without a recorder pays
//! one test of an `Option` at each place a fact comes from.
//!
//! # Where facts come from
//!
//! - **Declarations:** each binding made, as it is made, with what kind of
//!   symbol it is. A binding is numbered by the computation that made it,
//!   so a fact names its symbol by where it is declared, a
//!   [`SymbolKey`], which is the same in every computation. Each declared
//!   enum member names its family through [`Facts::enum_families`].
//! - **Uses:** each name read, assigned or called, each field read, each
//!   method and `static fn` found, each type named and each enum member;
//!   `this`, as a parameter of each definition it is read in; each name of
//!   a dotted declaration, where it is declared and where it is read
//!   through its object; and the directory an `import` of one names.
//! - **Fields:** see below.
//! - **Calls:** each call of something found callable, as soon as what it
//!   calls is known, before its arguments are matched, so that a call that
//!   is wrong or not finished is recorded too: where its arguments are
//!   written, its signature, with the call's own types once they are worked
//!   out, and the parameters each argument fills, by the rules calls are
//!   matched by. See [`CallFact`].
//! - **Evaluation:** where checking requires an ordered step and how a
//!   `try` handles its result. See [`EvaluationFact`].
//! - **Types:** each expression's, as checked, which for a name is the
//!   type narrowing gives it there; each binding's and parameter's whose
//!   type was not written; and each definition's and lambda's result whose
//!   type was not written.
//! - **`impl`s:** what each is for and gives, from what the program
//!   declares.
//! - **For completion:** what each scope declares, and what a value read
//!   with a dot, an object block given a known type and a `match` or
//!   `catch` leave to be written; see below.
//!
//! # Scopes
//!
//! Each scope a block, a definition, a lambda, a loop, a `catch` or a type
//! declaration opens is recorded by where its names can be used: inside a
//! block's braces, a definition's or lambda's whole text, a loop's filter
//! and body, a `catch`'s arms, an `impl`'s or a type declaration's text.
//! Scopes inside a file nest, so a tool finds those around a place by
//! where they are, and needs no other link between them. Each name a
//! scope declares is recorded as it is declared, with the symbol it names
//! and where it can be used from: in a block, the end of the statement
//! that declares it, so that a binding is not in scope in its own value
//! and a local below a place is not visible there; elsewhere, and for a
//! definition or a type, which can be used before it is declared,
//! anywhere. A spread declares no name, so a field that only a spread
//! gives has none. Around a file's scopes are its unit's, whose names
//! private to one file are recorded as such, the units above it, a host's
//! prelude, the language's prelude and the built-in types', which the
//! program's declaration records with each unit's files, the units each
//! file imports and where each import path leads: see [`ScopeFact`] and
//! [`UnitFact`]. A scope opened again, as a body checked again is, has the
//! same place, and the last opened is what checking settled on.
//!
//! What a value read with a dot has, what an object block given a type
//! can write, and what a `match` or a `catch` has not handled are recorded
//! as checking finds them. See [`ReceiverFact`],
//! [`ExpectedFact`] and [`CasesFact`].
//!
//! # Fields
//!
//! Object types are structural, so a field is declared in no one place. A
//! checker that records facts makes each object type say where each of its
//! fields was written, its [origins](crate::ObjectTy::origins): an object
//! block's field is its binding; a written object type's field, in a
//! `type` declaration, an annotation, a parameter's or result's type or a
//! bound, is a symbol of its own, declared at its name; each name of a
//! dotted declaration is the symbol the declaration gives it. The origins
//! are carried with the type wherever it goes: through spreads, which give
//! each field the origins of the object it came from; through
//! substitution, so that what a generic function returns keeps the origins
//! of what it was given; through narrowing and widening; and through a
//! definition's answer, which holds its result's type. A union gives the
//! origins of every member, and where a union drops a member another holds,
//! the other takes its origins. They are not part of the type: equality,
//! fitting and showing ignore them, and a checker without a recorder makes
//! none.
//!
//! A field read, `expr.name`, names each origin the type of `expr` has for
//! `name` there: a type parameter's are its bound's, and a named type's
//! its payload's. A key known while checking, `obj["name"]`, reads that
//! field. A name of a destructuring pattern reads its field, and each field
//! a `Type{ … }` block writes is the type's field too: those are further
//! occurrences, at a place another occurrence is at already.
//!
//! - **Links:** where a value is given a type it fits, as an argument, in
//!   a binding or field with a written type, as a declared result, in
//!   `Type{ … }` or as a type parameter's argument, each field of it is
//!   linked to the type's field of the same name, in objects inside them
//!   too: a rename of one is a rename of the other.
//! - **Where trails go cold:** each place a field is reached in a way a
//!   rename could not follow; see [`Cold`].
//!
//! # Which computation a fact is
//!
//! A fact is recorded with the top-level definition being checked when it
//! was found, as a diagnostic is, and a definition's answer keeps only its
//! own: see [`Declared::check_definition`](crate::Declared::check_definition).
//! A computation that checks the program keeps every fact it finds, and
//! the facts of each answer it takes. So the facts of a program are those
//! of its declarations, of each answer the program took, and of the
//! program's own computation, whichever computations those are.
//!
//! # Code checked more than once
//!
//! A loop's body, and a lambda's, can be checked more than once, on trial,
//! until the types of what they change settle. Facts are kept by the
//! place they are about, so a later check replaces an earlier one's. A
//! place checked only on trial, and never again, keeps what the trial
//! found. A lambda checked again at each call, with each call's types, is
//! recorded only as it is checked where it is made.
//!
//! # What a fact costs
//!
//! A computation gives a symbol's type and signature only if it declared
//! or checked the symbol; one that only reads it gives which symbol it
//! is. Types are shown as text when the facts are finished, the types of
//! expressions first, each let go as it is shown, and a type that holds
//! no other type, or whose parts are shared with one shown already, is
//! shown once. On the `scale` example, analysis costs about 1.7 times
//! what checking does in time and 1.5 times in memory; most of the rest is
//! the type of every expression, its occurrences, and merging the facts.
//! Where fields were written adds about 4% to its time and 3% to its
//! memory. What completion needs, the scopes and their names, and the
//! members of each value read with a dot, adds about 10% to its time and
//! 5% to its peak memory; checking without a recorder costs the same as
//! before.

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use gcsl2_diagnostics::{FileId, Span, TextSize};
use gcsl2_syntax::ast::{Arg, ArgList, BlockExpr, CallExpr, Expr};
use gcsl2_syntax::green::GreenRef;

use crate::Checker;
use crate::block::BindingId;
use crate::function::{DefId, Owner};
use crate::named::TypeBinding;
use crate::ty::{AliasPair, DeclId, DefKind, FnTy, Ty};

/// What a symbol is.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Role {
    /// A binding declared with `let`, by a pattern, a `for` or a `catch`.
    Local,
    /// A binding that is a field of its block's object, as `x = 1` is.
    Field,
    /// A parameter of a definition or a lambda.
    Parameter,
    /// A definition, `fn name(…) { … }`, that is not a method.
    Function,
    /// A method of an `impl` or a trait.
    Method,
    /// A `static fn` of an `impl`.
    StaticFunction,
    /// A value declared with `static` in an `impl`.
    StaticValue,
    /// A type declared as an alias or a distinct type.
    Type,
    /// A type parameter, or `This`.
    TypeParameter,
    /// An enum.
    Enum,
    /// A member of an enum.
    EnumMember,
    /// A trait.
    Trait,
    /// A kind, `defkind test(…) { … }`.
    Kind,
    /// A property's declaration, `property timeout(…)`.
    Property,
    /// A binding an `import` made of a directory, as `import lib` makes
    /// `lib`.
    ImportedModule,
    /// A binding an `import` made of a name a directory shares, as
    /// `import join from lib` makes `join`.
    ImportedName,
    /// A built-in type, such as `Int`, which is written nowhere.
    BuiltIn,
    /// A directory of a module, which an `import` of it stands for. It is
    /// declared at the start of its first file: its marker file, if it has
    /// one, as a module's top has.
    Directory,
}

/// How an occurrence of a symbol uses it.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Access {
    /// Where it is declared.
    Declaration,
    /// Its value, or the type it names, is read.
    Read,
    /// It is given a new value, as in `x := 1` or `x += 1`.
    Write,
    /// It is what a call calls.
    Call,
}

/// Which symbol a fact is about: where it is declared, which is the same
/// in every computation that meets it.
#[derive(Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Debug)]
pub enum SymbolKey {
    /// Declared with the name `name` at `span`: a binding's name, a
    /// trait's member's or a field's of a declared object type. Several
    /// type parameters of one `impl` are declared at the `impl`, each by
    /// its own name.
    At {
        /// Where it is declared.
        span: SpanKey,
        /// Its name.
        name: Arc<str>,
    },
    /// A built-in type, by its name.
    BuiltIn(Arc<str>),
    /// The member `name` of the implicit enum declared at `family`, which
    /// is made by making a value of it, not declared.
    ImplicitMember {
        /// Where its enum is declared.
        family: SpanKey,
        /// Its name.
        name: Arc<str>,
    },
}

impl SymbolKey {
    /// A key to put symbols in order by, as their own order does, but
    /// with each file where `place` puts it, rather than by its number:
    /// see [`Modules::place`](crate::Modules::place).
    pub fn ordered_by<P: Ord>(
        &self,
        place: impl Fn(FileId) -> P,
    ) -> (u8, Option<P>, u32, u32, &str) {
        match self {
            Self::At { span, name } => (0, Some(place(span.file)), span.start, span.end, name),
            Self::BuiltIn(name) => (1, None, 0, 0, name),
            Self::ImplicitMember { family, name } => {
                (2, Some(place(family.file)), family.start, family.end, name)
            }
        }
    }
}

/// A [`Span`], ordered by its file and then where it starts and ends, so
/// that facts can be put in an order that does not depend on how they
/// were found.
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Debug)]
pub struct SpanKey {
    /// The file.
    pub file: FileId,
    /// Where it starts, in bytes.
    pub start: u32,
    /// Where it ends, in bytes.
    pub end: u32,
}

impl SpanKey {
    /// The key of `span`.
    pub fn of(span: Span) -> Self {
        Self {
            file: span.file,
            start: span.range.start().into(),
            end: span.range.end().into(),
        }
    }

    /// The span it is the key of.
    pub fn span(self) -> Span {
        Span::new(
            self.file,
            gcsl2_diagnostics::TextRange::new(self.start.into(), self.end.into()),
        )
    }
}

/// A type, shown as text: in full, as a tool shows it on hover, and
/// widened, with its literal types widened to their bases, as signature
/// help shows it: see section 13 of the language's design.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct TypeText {
    /// The type in full.
    pub full: Arc<str>,
    /// The type widened: `1` is `Int`, and `{ kind: "git" }` is `{ kind:
    /// String }`.
    pub widened: Arc<str>,
}

/// The whole signature of a callable.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct Signature {
    /// Its type parameters, each with its bound if it has one, as written
    /// in a signature: `T: { jobs: Int }`.
    pub type_params: Vec<Arc<str>>,
    /// Its parameters, in order.
    pub params: Vec<Param>,
    /// Its result's type.
    pub result: TypeText,
    /// Whether it is ordered: written with `->`, so that its calls happen
    /// in order.
    pub ordered: bool,
    /// What a call of it can throw, if anything, and if that is known: the
    /// members of `Error`, and the callable parameters whose arguments'
    /// errors a call throws too.
    pub throws: Option<Throws>,
}

/// What a call of a callable throws: see [`Signature::throws`].
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct Throws {
    /// The members of `Error` it throws, as a type: `Error` if any.
    pub errors: Arc<str>,
    /// The names of its callable parameters whose arguments' errors a call
    /// throws too, as written, or their positions if they have no names.
    pub params: Vec<Arc<str>>,
}

/// A parameter of a callable.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct Param {
    /// Its name, if it has one: a definition's and a lambda's parameters
    /// have names, and a written callable type's do not.
    pub name: Option<Arc<str>>,
    /// Its type: for a rest parameter, each item's.
    pub ty: TypeText,
    /// Whether it has a default and may be left out.
    pub has_default: bool,
    /// Its default, as written, if it has one and it is known.
    pub default: Option<Arc<str>>,
    /// Whether it is `...rest`, which takes the arguments left.
    pub rest: bool,
    /// Whether it is a callable that can be stored, `escaping`, rather
    /// than only called.
    pub escaping: bool,
}

impl Param {
    /// Whether the parameter at zero-based `index` can be filled by
    /// position before the rest parameter takes the arguments left.
    pub fn allows_position(&self, index: usize) -> bool {
        crate::ty::parameter_allows_position(index, self.has_default, self.rest)
    }
}

/// A place in a file where a symbol is named.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct OccurrenceFact {
    /// Where the name is.
    pub span: Span,
    /// The symbol it names.
    pub symbol: SymbolKey,
    /// How it uses it.
    pub access: Access,
}

/// The parts of a definition's head used by tools, as written. Only
/// definitions with a kind, a property or `repeated` need this record.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct DefinitionHead {
    /// The kind named in the head, including the member for a keyed kind.
    pub kind: Option<Span>,
    /// Each `#[…]` in source order, including its arguments.
    pub properties: Vec<Span>,
    /// Whether a property was declared `repeated`.
    pub repeated: bool,
}

/// The two names in `test@boots`. A kind keyed on an enum has an extra
/// name, the family before `::` in `Toolchain::C@gcc`. The declaration
/// of the definition determines which kind it is, even through imports.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct KindUse {
    /// The name after `@`.
    pub name: Span,
    /// The name immediately before `@`.
    pub kind: Span,
    /// The enum, if the kind is keyed on one.
    pub family: Option<Span>,
}

/// What is known about a symbol.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct SymbolFact {
    /// Which symbol it is.
    pub key: SymbolKey,
    /// Its name.
    pub name: Arc<str>,
    /// What it is.
    pub role: Role,
    /// A definition's kind and any properties, if present.
    pub head: Option<Arc<DefinitionHead>>,
    /// Where it is declared: nowhere for a built-in type, and in several
    /// places for a dotted declaration whose parts are merged, as `dev` is
    /// by `dev.a = 1` and `dev.b = 2`, each part's first name.
    pub declared: Vec<Span>,
    /// Its type: for a binding, its written type, or else the type of the
    /// value it was declared with; for a type, the type it names. `None` if
    /// it is not known.
    pub ty: Option<TypeText>,
    /// For a callable, its signature, boxed, since most symbols have none.
    pub signature: Option<Box<Signature>>,
    /// The declaration of its type, if its type is a declared one, or one
    /// such type or `none`: `Version` for a binding of type `Version?`.
    pub type_definition: Option<SymbolKey>,
    /// What it stands for, if it is another name for something declared
    /// elsewhere: for a name an `import` made, what it imports.
    pub definition: Option<SymbolKey>,
    /// Whether the computation that gave it declared the symbol, or checked
    /// it, as one answering for a definition checks that definition: what
    /// it knows of it, its signature's defaults included, is the most. A
    /// binding's fact from a computation that only read it has no type,
    /// signature or type definition: the one that declared or checked it
    /// gives those.
    pub owned: bool,
}

/// A place where a tool can show a type the code does not write.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct HintFact {
    /// Where the hint belongs: a place of no length, after the name of a
    /// binding or a parameter, or after the parameters of a callable.
    pub at: Span,
    /// What has the type.
    pub kind: HintKind,
    /// The type, inferred.
    pub ty: TypeText,
}

/// What an inlay hint is the type of.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum HintKind {
    /// A binding, declared without a written type.
    Binding,
    /// A parameter, of a lambda or with a default, declared without a
    /// written type.
    Parameter,
    /// The result of a definition or a lambda, whose type is not written.
    Result,
}

/// An `impl` block.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct ImplFact {
    /// Where it is: from `impl` to the type it is for.
    pub span: Span,
    /// The declaration of the type it is for, if that is a declared type.
    pub ty: Option<SymbolKey>,
    /// The trait it implements, if it implements one.
    pub implements: Option<SymbolKey>,
    /// Its methods written in it, each with the trait's member it
    /// implements, if it implements one.
    pub methods: Vec<(SymbolKey, Option<SymbolKey>)>,
}

/// A static evaluation rule, independent of which branch is selected,
/// which items are read or how a host answers a request.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct EvaluationFact {
    /// The expression to which the rule applies.
    pub span: Span,
    /// The keyword or callee to show the rule on.
    pub at: Span,
    /// The body of a try or the receiver of a list operation. For an
    /// immutable local receiver, this points to its initializer.
    pub input: Option<Span>,
    /// What the checker established at this use.
    pub kind: EvaluationKind,
}

/// How an expression requests work. None of these facts asserts that
/// the program reaches this expression.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum EvaluationKind {
    /// Independent branches join before the surrounding main line continues.
    Parallel,
    /// Register work for the exit of this scope.
    Defer,
    /// A call of a function with an ordered signature.
    Ordered,
    /// A call given an ordered callback that it runs in place.
    OrderedCallback,
    /// An ordered step inside a function whose caller supplies the
    /// callback, which might itself be unordered.
    ForwardedCallback,
    /// A standalone check, throw, abort or call returning Never.
    Guard,
    /// A standalone call returning the empty object.
    UnitGuard,
    /// A selector or loop required by a guard in its body.
    ControlGuard,
    /// A list computes each mapped value on demand.
    Map,
    /// Finding each output can require testing multiple inputs.
    Filter,
    /// A filter whose test is known to have a nonempty error type.
    FallibleFilter,
    /// A prefix of a list.
    Take,
    /// The first item of a list, if present.
    First,
    /// The first item passing an optional test.
    FirstMatching,
    /// The number of items in a list.
    Length,
    /// Ordering a list by key before its items can be read.
    Sort,
    /// The checker has seen both the body and the handler of a `try`.
    Try {
        /// Whether this `try` is lowered as an ordered step.
        ordered: bool,
        /// Whether a standalone `try` must run as a guard.
        guard: bool,
        /// Whether the body has any potential errors to catch.
        fallible: bool,
        /// Whether its successful result is a list.
        list: bool,
    },
}

/// A call of something callable, as signature help shows it.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct CallFact {
    /// The whole call.
    pub span: Span,
    /// What it calls, as written: a name, the name of the field read, as
    /// `f` is in `a.f(…)`, or else the whole expression.
    pub callee: Span,
    /// Where its arguments are written: from just after `(` to just before
    /// `)`, or, if it has no `)` yet, to the next token after its last
    /// argument, or the end of the file. `None` if it has no parentheses.
    pub inside: Option<Span>,
    /// The signature of what it calls, as the call sees it before working
    /// out its own type arguments. Calls of one callable share one.
    pub signature: Arc<Signature>,
    /// Suggested strings from the declared parameter types, including
    /// aliases and open unions such as `"release" | String`.
    pub strings: Option<StringArguments>,
    /// The signature with this call's types in place, if it has any: a
    /// generic callable's, with the type arguments the checker worked out
    /// for the call, and a lambda's checked at each call, with the types
    /// of the parameters this call decides. `None` if the checker worked
    /// none out, as for a call it found wrong before it could.
    pub instantiated: Option<Arc<Signature>>,
    /// Each argument written, in order, the block after them last.
    pub arguments: Vec<Argument>,
}

/// A call's string literal suggestions, in declaration order, each with
/// its parameter index and its complete GCSL spelling (including quotes).
/// Calls of one callable share the list.
pub type StringArguments = Arc<[(usize, Arc<str>)]>;

/// An argument written in a call.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Argument {
    /// Where it is: for a named one, from its name to the end of its value.
    pub span: Span,
    /// How it is given.
    pub kind: ArgumentKind,
    /// The parameters it fills, by their places in the signature: one
    /// mostly; one for each item of a spread list of known length, as
    /// `...[1, 2]` is; the rest parameter, for an argument it takes; none
    /// for one no parameter takes, which is wrong.
    pub parameters: Vec<usize>,
}

/// How an argument is given.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum ArgumentKind {
    /// By position.
    Positional,
    /// By name: `name = value`.
    Named,
    /// A list's items, by position: `...list`.
    Spread,
    /// The block after the arguments, which fills the last parameter
    /// without a default that is not `...rest`.
    Block,
}

/// How a field is reached in a way a rename could not follow: see
/// [`ColdFact`].
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Debug)]
pub enum Cold {
    /// Read or written by a key computed while the program runs, as in
    /// `obj[key]` or `obj.$key`, on an object that can have the field.
    ComputedKey,
    /// Written in an object that also has a field whose name is computed,
    /// as `$name = …` is, which can have the same name.
    ComputedName,
    /// In a value that leaves the module: a field of its top directory's
    /// object, which a host reads, or in one.
    LeavesModule,
    /// In a value that comes from outside the module: from a quoted
    /// import, which names another module.
    FromOutside,
    /// In a value given the type `Any`, which forgets its fields.
    Any,
}

/// A place where a field is reached in a way a rename could not follow.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct ColdFact {
    /// The field, by where it was written.
    pub field: SymbolKey,
    /// Where it is reached.
    pub span: Span,
    /// How.
    pub kind: Cold,
}

/// Which scope a [`ScopeFact`] is about.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum ScopeAt {
    /// The built-in types', around everything.
    BuiltIn,
    /// The prelude's, inside the built-in types'.
    Prelude,
    /// A directory's, or a file's that stands alone, by its unit's number:
    /// see [`UnitFact`].
    Unit(u32),
    /// A block's, a body's, or another scope inside a file, by where its
    /// names can be used: inside a block's braces, a definition's or a
    /// lambda's parameters and body, a loop's body, a `catch`'s arms, or
    /// a type declaration.
    Block(Span),
}

/// A name declared in a scope: see [`ScopeFact`].
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct ScopeName {
    /// The name, as code writes it to refer to the symbol.
    pub name: Arc<str>,
    /// The symbol it names.
    pub symbol: SymbolKey,
    /// Where in its file it can be used from: the end of the statement
    /// that declares it, as a binding is not in scope in its own value.
    /// `None` if it can be used anywhere in the scope, as a definition, a
    /// type, a parameter or a unit's import can.
    pub from: Option<TextSize>,
    /// In a unit's scope, the file it is private to, if it is: one
    /// declared with `let`, or by an `import`, at the top level of a file.
    pub private: Option<FileId>,
}

/// The names a scope declares, in the order declared.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct ScopeFact {
    /// Which scope.
    pub at: ScopeAt,
    /// What it declares.
    pub names: Vec<ScopeName>,
    /// For the scope of a definition's parameters, what `this` is in it:
    /// the symbol of the object a function in an object or a method is
    /// called on, or `None` in a definition that has none, as a
    /// `static fn` or a definition elsewhere has not, which hides one
    /// outside it. `None` for any other scope, in which `this` is what it
    /// is around it.
    pub this: Option<Option<SymbolKey>>,
}

/// A unit of the program: a directory of a module, or a file that stands
/// alone, whose files share one scope.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct UnitFact {
    /// Its number, as [`ScopeAt::Unit`] gives it.
    pub id: u32,
    /// Its name, as diagnostics give it: a directory's path from its
    /// module's top, as `libs/helpers`, which is empty for the top.
    pub name: Arc<str>,
    /// Whether it is a directory of a module, rather than a file that
    /// stands alone.
    pub is_directory: bool,
    /// Where each import path written in its files leads, if it leads to
    /// a unit, in order of where it is.
    pub targets: Vec<(Span, u32)>,
    /// Its files.
    pub files: Vec<FileId>,
    /// The directory above it in its module, whose names it sees, if it
    /// has one.
    pub parent: Option<u32>,
    /// For each of its files that imports directories, those directories,
    /// in order of their numbers: an `impl` in one is visible in the file,
    /// and so is a member of an enum it declares.
    pub imports: Vec<(FileId, Vec<u32>)>,
    /// For each of its files that a host gives a prelude of its own, the
    /// unit that is: its public names are around the file's directories,
    /// inside the language's prelude.
    pub preludes: Vec<(FileId, u32)>,
    /// The symbol of the directory, if it is one with a file.
    pub directory: Option<SymbolKey>,
    /// Properties still being typed at the end of a block or file.
    pub unattached: Vec<UnattachedProperty>,
}

/// A `#[…]` with no declaration after it yet. Its signature can come from
/// another computation, so tools match it once all symbols are known.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct UnattachedProperty {
    /// The whole annotation.
    pub span: Span,
    /// Where its name is written and the name it gives.
    pub name: (Span, Arc<str>),
    /// The imported directory, if qualified.
    pub directory: Option<(Span, Arc<str>)>,
    /// The space inside its parentheses, if present.
    pub inside: Option<Span>,
    /// The arguments as written, with the name of each named argument.
    pub arguments: Vec<(Span, ArgumentKind, Option<Arc<str>>)>,
}

impl UnattachedProperty {
    fn collect(file: FileId, parse: &gcsl2_syntax::Parse, out: &mut Vec<Self>) {
        use gcsl2_syntax::SyntaxKind;
        if !parse.has_properties() || parse.diagnostics().is_empty() {
            return;
        }
        // Unlike a checked property, this is a direct child of its file
        // or block. Reuse the parse, never enter a declaration to check it.
        let properties = parse
            .syntax()
            .descendants()
            .filter(|node| matches!(node.kind(), SyntaxKind::Root | SyntaxKind::BlockExpr))
            .flat_map(|node| gcsl2_syntax::ast::properties(&node));
        let span = |node: &gcsl2_syntax::SyntaxNode| Span::new(file, node.text_range());
        out.extend(properties.filter_map(|property| {
            let (name, directory) = match property.property()? {
                Expr::Name(name) => (name, None),
                Expr::Field(field) => {
                    let Expr::Name(dir) = field.object()? else {
                        return None;
                    };
                    (
                        field.field()?,
                        Some((span(dir.syntax()), dir.text()?.into())),
                    )
                }
                _ => return None,
            };
            let list = property.args();
            let arguments = list
                .iter()
                .flat_map(ArgList::args)
                .map(|arg| {
                    let (kind, name) = match &arg {
                        Arg::Positional(_) => (ArgumentKind::Positional, None),
                        Arg::Spread(_) => (ArgumentKind::Spread, None),
                        Arg::Named(arg) => (
                            ArgumentKind::Named,
                            arg.name().and_then(|n| n.text()).map(Into::into),
                        ),
                    };
                    (span(arg.syntax()), kind, name)
                })
                .collect();
            Some(Self {
                span: span(property.syntax()),
                name: (span(name.syntax()), name.text()?.into()),
                directory,
                inside: list.as_ref().map(|args| Checker::inside(file, args)),
                arguments,
            })
        }));
    }
}

/// A member of a value, as `value.name` finds it: see [`ReceiverFact`].
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct MemberFact {
    /// Its name.
    pub name: Arc<str>,
    /// What it is: a field, a method or a `static fn`.
    pub role: Role,
    /// The symbols it is: for a field, each place it could have been
    /// written, the first first; for a method, its definition, or its
    /// trait's member; for a `static fn`, its definition. Empty for a
    /// method the language provides, which is written nowhere.
    pub symbols: Vec<SymbolKey>,
    /// Its type on the value, if it is known here: a field's, and a trait
    /// member's. A method's is its definition's, which the computation
    /// that checks it gives.
    pub ty: Option<TypeText>,
    /// For a callable whose type is known here, its signature.
    pub signature: Option<Box<Signature>>,
    /// Where it comes from.
    pub from: MemberFrom,
    /// For a field that hides a method of the same name after a dot, the
    /// method as it is reached through a type, as in `Object.keys`, or
    /// its name alone when no type names it.
    pub hides: Option<Arc<str>>,
}

/// Where a member comes from: see [`MemberFact`].
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum MemberFrom {
    /// A field of the value's type.
    Field,
    /// A definition held separately from an object's fields.
    Definition,
    /// A method of the `impl` at `span`: the type's own, written in the
    /// directory of the type or of the method's trait, or in the prelude,
    /// unless `extension` is set.
    Method {
        /// The `impl`, from `impl` to its type.
        span: Span,
        /// Whether it is an extension's.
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
}

/// What a value read with a dot has: see [`ReceiverFact`].
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Receiver {
    /// The members of its type there: fields, methods and, for a type,
    /// its `static fn`s.
    Members(Arc<[MemberFact]>),
    /// The same list in order, split into shared runs. Successive
    /// definitions in a wide object often see nearly the same fields.
    Groups(MemberGroups),
    /// It is an imported directory, by its unit's number, whose names it
    /// shares are read through it.
    Unit(u32),
}

/// A value read with a dot, `value.name` or `value?.name`, or with nothing
/// after its dot yet: what could be read from it there.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct ReceiverFact {
    /// Where the value is: the expression before the dot.
    pub span: Span,
    /// Whether the value is a type, as in `Version.parse`.
    pub of_type: bool,
    /// What it has.
    pub receiver: Receiver,
}

/// An object block given where a value of a known type is wanted: as an
/// argument, in `Type{ … }`, as a binding's value with a written type, or
/// as a field's value in such a block.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct ExpectedFact {
    /// The block, braces and all.
    pub block: Span,
    /// The fields of the type it has to fit, in the order the type lists
    /// them, each with its type there.
    pub fields: Arc<[MemberFact]>,
}

/// A case a `match`, or a `catch`, has not handled: see [`CasesFact`].
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct CaseFact {
    /// How an arm writes it: a literal, a type's name, an enum's member,
    /// or an object type, by its fields of literal types if it has any,
    /// which tell it apart, as `{ kind: "git" }`.
    pub written: Arc<str>,
    /// The type it is, in full.
    pub ty: TypeText,
    /// The declaration of the type, if it is a declared one.
    pub symbol: Option<SymbolKey>,
    /// Whether it is an enum, which is open: its members are cases, and
    /// so are those any code that sees it adds, which only `else` covers.
    pub open: bool,
}

/// What a `match`, or a `catch`, has not handled, as its check of
/// completeness finds it, however wrong its arms are.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct CasesFact {
    /// The `match`, or the `try` whose `catch` it is.
    pub at: Span,
    /// The cases left, in order.
    pub cases: Vec<CaseFact>,
    /// Whether an `else` arm takes the rest.
    pub has_else: bool,
}

/// What one computation learned: see the [module](self).
#[derive(Clone, Default, Debug, PartialEq, Eq)]
pub struct Facts {
    /// Each place a symbol is named, in order.
    pub occurrences: Vec<OccurrenceFact>,
    /// Each further symbol named at a place `occurrences` names one at, in
    /// order of their places and then of their symbols: the other places
    /// a field read could have been written, and the field a name of a
    /// destructuring pattern reads.
    pub more: Vec<OccurrenceFact>,
    /// Each pair of fields that are one field as far as a rename is
    /// concerned, because a value with one was given a type with the other,
    /// in order.
    pub links: Vec<(SymbolKey, SymbolKey)>,
    /// Each place a field is reached in a way a rename could not follow,
    /// in order of the fields and then of the places.
    pub cold: Vec<ColdFact>,
    /// What is known about each symbol named, or declared, in order of
    /// their keys.
    pub symbols: Vec<SymbolFact>,
    /// Each declared enum member and the enum it extends, as symbol keys.
    /// Members in other files can extend an imported enum. Two enums with
    /// the same name can have different members. This is recorded by the
    /// computation declaring the member, not by each reference to it.
    pub enum_families: Vec<(SymbolKey, SymbolKey)>,
    /// The type of each expression checked, by its place, in order.
    pub types: Vec<(Span, TypeText)>,
    /// Each type a tool can show where the code does not write it, in
    /// order.
    pub hints: Vec<HintFact>,
    /// The `impl`s the program declares, in the order declared: only what
    /// the program declares has them.
    pub impls: Vec<ImplFact>,
    /// Each call of something callable, in order of where it is.
    pub calls: Vec<CallFact>,
    /// Evaluation rules in source order, by whole expression.
    pub evaluations: Vec<EvaluationFact>,
    /// The names that refer to a kind and one of its definitions.
    pub kinds: Vec<KindUse>,
    /// What each scope declared, in order of the scopes: see the
    /// [module](self).
    pub scopes: Vec<ScopeFact>,
    /// The program's units, in order of their numbers: only what the
    /// program declares has them.
    pub units: Vec<UnitFact>,
    /// Each value read with a dot, in order of where it is.
    pub receivers: Vec<ReceiverFact>,
    /// Each object block given where a value of a known type is wanted,
    /// in order of where it is.
    pub expected: Vec<ExpectedFact>,
    /// What each `match` and `catch` has not handled, in order of where
    /// it is.
    pub cases: Vec<CasesFact>,
}

/// The facts of a whole check of a program, from which a tool's analysis
/// is made: see [`Declared::analyze_units`](crate::Declared::analyze_units).
#[derive(Debug)]
pub struct ProgramFacts {
    /// What declaring the program found.
    pub declared: Arc<Facts>,
    /// Independently retained statement facts, if any, then what each
    /// top-level definition taken from its answer found, in definition order.
    pub answers: Vec<Arc<Facts>>,
    /// What the computation that checked the rest of the program found.
    pub program: Facts,
    /// The program's files in the order they were found, which is the
    /// order to put facts about places in different files in, rather than
    /// that of their numbers: see [`Modules::set_order`](crate::Modules::set_order).
    pub order: Vec<FileId>,
}

/// The top-level definition being checked when a fact was found, if one
/// was.
pub(crate) type Within = Option<DefId>;

/// Which computation is completing its facts. Only the declaration pass
/// adds the program's units, implementations and abstract trait members.
pub(crate) enum Computation<'a> {
    Declarations,
    Definitions(&'a [DefId]),
    Program,
}

/// The defaults written for each definition's parameters, as written, by
/// the binding of the definition's name, with where each was found.
type Defaults = HashMap<BindingId, (Vec<Option<Arc<str>>>, Within)>;

/// What a fact names.
#[derive(Clone, Debug)]
enum Target {
    /// A binding of this computation's.
    Binding(BindingId),
    /// A symbol that is not a binding.
    Key(SymbolKey),
}

/// A call, as recorded: see [`CallFact`].
struct CallRecord {
    callee: Span,
    inside: Option<Span>,
    /// What it calls, as the call sees it.
    function: Arc<FnTy>,
    /// For a lambda checked at each call, which of its parameters each
    /// call decides the type of; empty for anything else.
    undecided: Vec<bool>,
    /// What it calls, with this call's types in place.
    instantiated: Option<Arc<FnTy>>,
    arguments: Vec<Argument>,
}

/// A hasher for what a recorder keys its facts by, places and bindings,
/// which are a few small numbers: much faster than the default, whose
/// resistance to keys chosen to collide no program's places need.
#[derive(Default, Clone, Copy)]
pub(crate) struct FastHasher(u64);

impl std::hash::Hasher for FastHasher {
    fn finish(&self) -> u64 {
        self.0
    }

    fn write(&mut self, bytes: &[u8]) {
        for chunk in bytes.chunks(8) {
            let mut word = [0; 8];
            word[..chunk.len()].copy_from_slice(chunk);
            self.add(u64::from_le_bytes(word));
        }
    }

    fn write_u32(&mut self, n: u32) {
        self.add(u64::from(n));
    }

    fn write_u64(&mut self, n: u64) {
        self.add(n);
    }

    fn write_usize(&mut self, n: usize) {
        self.add(n as u64);
    }
}

impl FastHasher {
    /// Mixes `word` in, as rustc's hasher does.
    fn add(&mut self, word: u64) {
        self.0 = (self.0.rotate_left(5) ^ word).wrapping_mul(0x51_7c_c1_b7_27_22_0a_95);
    }
}

/// A map keyed by place or binding, with [`FastHasher`].
pub(crate) type Fast<K, V> = HashMap<K, V, std::hash::BuildHasherDefault<FastHasher>>;

/// Paths through one dotted binding. A quoted type name can be read as
/// an arbitrarily long path, even when only a short prefix names fields.
#[derive(Default)]
struct DottedPaths {
    names: HashMap<Arc<str>, Target>,
    longest: usize,
}

/// Most types are displayed after declarations settle. A method's
/// receiver is already displayed for its `this` symbol. Save that text
/// instead of keeping every prefix of the same object alive.
enum RecordedType {
    Later(Ty),
    Shown(TypeText),
}

/// What a checker records while it checks: see the [module](self).
#[derive(Default)]
pub(crate) struct Recorder {
    /// Each place a symbol is named, by the place.
    occurrences: Fast<Span, (Target, Access, Within)>,
    /// Each place a field is named, by the place, with where the field
    /// could have been written: see [`Checker::note_field`].
    fields: Fast<Span, (Arc<[SymbolKey]>, Access, Within)>,
    /// The first written span of each field by type declaration. Only
    /// syntax is shared here. Each use can supply different type arguments.
    declared_fields: Fast<Span, HashMap<Arc<str>, Span>>,
    /// Each pair of fields found to be one field.
    links: Vec<(SymbolKey, SymbolKey, Within)>,
    /// Each place a field is reached in a way a rename could not follow.
    cold: Vec<(ColdFact, Within)>,
    /// Each binding made, in order, with what it is, if where it is made
    /// says more than the binding does, and whether a tool may show its
    /// type where it is declared.
    bindings: Vec<(BindingId, Option<Role>, bool, Within)>,
    /// What symbols that are not bindings are, by their keys.
    keyed: HashMap<SymbolKey, (SymbolFact, Within)>,
    /// Places a symbol is declared besides its binding's: the parts of a
    /// dotted declaration.
    places: Vec<(SymbolKey, Span, Within)>,
    /// What each binding an import made stands for.
    definitions: HashMap<BindingId, Target>,
    /// The type of each expression checked, by its place.
    types: Fast<Span, (RecordedType, Within)>,
    /// The object most recently displayed by `note_this`. Its expression
    /// and parentheses can use the same text if the type is unchanged.
    shown_this: Option<(Arc<crate::ty::ObjectTy>, TypeText)>,
    /// Each callable's result whose type is not written, by where a hint
    /// for it belongs.
    results: Fast<Span, (Ty, Within)>,
    /// The defaults written for each definition's parameters, by the
    /// binding of the definition's name.
    defaults: Defaults,
    /// Each call of something callable, by the call's place.
    calls: Fast<Span, (CallRecord, Within)>,
    evaluations: Fast<Span, (EvaluationFact, Within)>,
    kinds: Vec<(KindUse, Within)>,
    /// What each path through a dotted binding names, as `dev.peios` and
    /// `dev.peios.installerd` through `dev`: see [`Checker::note_dotted`].
    dotted: Fast<BindingId, DottedPaths>,
    /// The call whose callee was just checked, which is what it calls is
    /// found next: see [`Checker::calling`].
    calling: Option<gcsl2_syntax::ast::CallExpr>,
    /// What the bindings declared now are, if where they are declared says
    /// more than the binding does: a parameter, which may be inferred.
    pub(crate) declaring: Option<(Role, bool)>,
    /// The facts of the answers taken, by their definitions.
    pub(crate) taken: BTreeMap<usize, Arc<Facts>>,
    /// Each scope inside a file opened, in order: where its names can be
    /// used, whether each can be used only after the statement that
    /// declares it, and the names declared in it, with the bindings they
    /// name and where they can be used from.
    scopes: Vec<(Span, bool, Vec<NamedHere>, Within)>,
    /// The names declared in the scopes around a file's: units', the
    /// prelude's and the built-in types'.
    outer: Vec<(ScopeAt, NamedHere, Option<FileId>, Within)>,
    /// What `this` is in the scope of each definition's parameters, by
    /// its place in `scopes`: see [`ScopeFact::this`].
    this: Vec<(u32, Option<SymbolKey>, Within)>,
    /// The end of the statement of a block being checked, if one is: a
    /// name declared now can be used from there. `None` while a block's
    /// definitions and types are declared, before its statements.
    statement: Option<TextSize>,
    /// Each value read with a dot, by its place: what it has, and whether
    /// it is a type.
    pub(crate) receivers: Fast<Span, (Receiver, bool, Within)>,
    /// The members of values of each type read with a dot in each file,
    /// which the `impl`s visible there decide, worked out once: by the
    /// file, and which type it is and where its parts are, with the type,
    /// which keeps its parts there. See [`crate::complete`].
    pub(crate) members: HashMap<(FileId, u8, usize), MembersOf>,
    /// The last wide `this` receiver. Older definitions need their
    /// member facts, but the checker can release their full object types.
    pub(crate) last_this: Option<(FileId, Arc<crate::ty::ObjectTy>, MemberGroups)>,
    /// What lists of members are shown with.
    pub(crate) texts: Texts,
    /// The fields each object block given where a value of a known type is
    /// wanted can write, by the block's place.
    pub(crate) expected: Fast<Span, (Arc<[MemberFact]>, Within)>,
    /// What each `match` and `catch` has not handled, by the place of the
    /// `match`, or of the `try`.
    pub(crate) cases: Fast<Span, (CasesFact, Within)>,
}

/// The members of values of a type, with the type, which keeps its parts
/// where they are: see [`Recorder::members`].
pub(crate) type MembersOf = (Ty, Arc<[MemberFact]>);

/// The ordered groups of members in [`Receiver::Groups`].
pub type MemberGroups = Arc<[Arc<[MemberFact]>]>;

/// A name declared in a scope, the binding it names, and where it can be
/// used from: see [`ScopeName`].
type NamedHere = (Arc<str>, BindingId, Option<TextSize>);

impl Checker<'_> {
    /// Whether this computation records facts, and is recording now: not
    /// while a lambda checked at each call is checked for a call's types.
    pub(crate) fn recording(&mut self) -> Option<(&mut Recorder, Within)> {
        if self.recorder.is_none() || self.instances_checking > 0 {
            return None;
        }
        let within = self.checking_definition();
        self.recorder
            .as_deref_mut()
            .map(|recorder| (recorder, within))
    }

    /// Notes that binding `id` was just made. A tool may show its type
    /// where it is declared if `hint` is set and it has no written type.
    ///
    /// This and the other notes called where checking does not test for a
    /// recorder itself test for one here, inline, and record out of line,
    /// so that a checker without one pays only the test.
    #[inline]
    pub(crate) fn note_binding(&mut self, id: BindingId, hint: bool) {
        if self.recorder.is_some() {
            self.record_binding(id, hint);
        }
    }

    #[inline(never)]
    fn record_binding(&mut self, id: BindingId, hint: bool) {
        if let Some((recorder, owner)) = self.recording() {
            let (role, hint) = match recorder.declaring {
                Some((role, inferred)) => (Some(role), hint && inferred),
                None => (None, hint),
            };
            recorder.bindings.push((id, role, hint, owner));
        }
    }

    /// Notes that the scope just opened, the current one, is one whose
    /// names can be used inside `inside`: each only after the statement
    /// that declares it if `positional` is set, as in a block, and
    /// anywhere in it otherwise, as a definition's parameters can.
    #[inline]
    pub(crate) fn note_scope(&mut self, inside: Span, positional: bool) {
        if self.recorder.is_some() {
            self.record_scope(inside, positional);
        }
    }

    #[inline(never)]
    fn record_scope(&mut self, inside: Span, positional: bool) {
        if let Some((recorder, owner)) = self.recording() {
            let index = u32::try_from(recorder.scopes.len()).expect("fewer than 2 ** 32 scopes");
            recorder
                .scopes
                .push((inside, positional, Vec::new(), owner));
            self.scopes.current().record = Some(index);
        }
    }

    /// Notes that a statement of a block ending at `end` is being checked,
    /// so that a name it declares can be used from there, or, if `end` is
    /// `None`, that none is, and gives what was noted before, to put back
    /// with [`Checker::note_statement`] again.
    #[inline]
    pub(crate) fn note_statement(&mut self, end: Option<TextSize>) -> Option<TextSize> {
        match self.recorder.as_deref_mut() {
            Some(recorder) => std::mem::replace(&mut recorder.statement, end),
            None => None,
        }
    }

    /// Notes that `name` was made to name binding `id` in the current
    /// scope, privately to the current file if `private` is set and the
    /// scope is a unit's.
    #[inline(never)]
    pub(crate) fn note_name(&mut self, name: &Arc<str>, id: BindingId, private: bool) {
        let index = self.scopes.scopes.len() - 1;
        let at = match index {
            0 => Some(ScopeAt::BuiltIn),
            1 => Some(ScopeAt::Prelude),
            _ => self
                .unit_at(index)
                .map(|unit| ScopeAt::Unit(u32::try_from(unit.index()).expect("few units"))),
        };
        let record = self.scopes.scopes[index].record;
        let file = self.file;
        let Some((recorder, owner)) = self.recording() else {
            return;
        };
        let statement = recorder.statement;
        match (at, record) {
            (Some(at), _) => {
                let from = match at {
                    ScopeAt::Unit(_) => statement,
                    _ => None,
                };
                let private = (private && matches!(at, ScopeAt::Unit(_))).then_some(file);
                recorder
                    .outer
                    .push((at, (name.clone(), id, from), private, owner));
            }
            (None, Some(record)) => {
                let (_, positional, names, _) = &mut recorder.scopes[record as usize];
                let from = statement.filter(|_| *positional);
                names.push((name.clone(), id, from));
            }
            (None, None) => {}
        }
    }

    /// Notes that `span` names binding `id`, as `access`.
    #[inline]
    pub(crate) fn note_occurrence(&mut self, span: Span, id: BindingId, access: Access) {
        if self.recorder.is_some() {
            self.record_occurrence(span, id, access);
        }
    }

    #[inline(never)]
    fn record_occurrence(&mut self, span: Span, id: BindingId, access: Access) {
        if let Some((recorder, owner)) = self.recording() {
            recorder
                .occurrences
                .insert(span, (Target::Binding(id), access, owner));
        }
    }

    /// Notes that the name at `span`, read already, is what a call calls.
    pub(crate) fn note_call(&mut self, span: Span) {
        if let Some((recorder, _)) = self.recording()
            && let Some((_, access, _)) = recorder.occurrences.get_mut(&span)
            && *access == Access::Read
        {
            *access = Access::Call;
        }
    }

    /// Notes that `name` names the method or function of definition `id`.
    #[inline]
    pub(crate) fn note_def_named(&mut self, name: &gcsl2_syntax::ast::NameRef, id: DefId) {
        if self.recorder.is_some() {
            self.record_def_named(name, id);
        }
    }

    #[inline(never)]
    fn record_def_named(&mut self, name: &gcsl2_syntax::ast::NameRef, id: DefId) {
        let span = self.span(name.syntax());
        self.note_def_use(span, id);
    }

    /// Notes that the expression `expr` has the type `typed` gives it.
    #[inline(never)]
    pub(crate) fn note_expr(&mut self, expr: &gcsl2_syntax::ast::Expr, typed: &crate::Typed) {
        let span = self.span(expr.syntax());
        self.note_type(span, &typed.ty);
        if let Expr::Call(call) = expr
            && typed.node.is_some()
        {
            self.note_list_evaluation(span, call);
        }
        let token = match expr {
            Expr::KindedName(name) => name.at_token(),
            Expr::KindedField(field) => field.at_token(),
            _ => return,
        };
        if let Some(at) = token {
            let name = self.callee_span(expr);
            self.note_kind_use(name, at.prev_token());
            // A binding is read at the whole expression for diagnostics.
            // Only the part after `@` names it for navigation.
            if let Some((recorder, _)) = self.recording() {
                if let Some(read) = recorder.occurrences.remove(&span) {
                    recorder.occurrences.insert(name, read);
                }
                if let Some(read) = recorder.fields.remove(&span) {
                    recorder.fields.insert(name, read);
                }
            }
        }
    }

    pub(crate) fn note_kind_use(&mut self, name: Span, kind: Option<gcsl2_syntax::SyntaxToken>) {
        let Some(kind) = kind.filter(|token| token.kind().is_name()) else {
            return;
        };
        let family = kind
            .prev_token()
            .filter(|colon| colon.kind() == gcsl2_syntax::SyntaxKind::ColonColon)
            .and_then(|colon| colon.prev_token())
            .filter(|token| token.kind().is_name())
            .map(|token| Span::new(name.file, token.text_range()));
        let kind = Span::new(name.file, kind.text_range());
        if let Some((recorder, owner)) = self.recording() {
            recorder.kinds.push((KindUse { name, kind, family }, owner));
        }
    }

    /// Notes that `callee` is what a call calls, if it names something.
    #[inline(never)]
    pub(crate) fn note_callee(&mut self, callee: &gcsl2_syntax::ast::Expr) {
        use gcsl2_syntax::ast::Expr;
        let named = match callee {
            Expr::Name(name) => Some(name.syntax().text_range()),
            Expr::Field(field) => field.field().map(|name| name.syntax().text_range()),
            Expr::KindedName(_) | Expr::KindedField(_) => {
                let name = self.callee_span(callee);
                if let Some((recorder, _)) = self.recording()
                    && let Some((_, access, _)) = recorder.fields.get_mut(&name)
                {
                    *access = Access::Call;
                }
                Some(name.range)
            }
            _ => None,
        };
        if let Some(range) = named {
            self.note_call(Span::new(self.file, range));
        }
    }

    /// The bundled list operations have known demand rules. Require
    /// both the resolved definition and a list receiver. A user method
    /// called `filter`, or even the prelude's String.len, has its own
    /// behaviour. An ordered callback takes precedence over these rules.
    #[inline(never)]
    fn note_list_evaluation(&mut self, span: Span, call: &CallExpr) {
        let Some(fact) = self.list_evaluation(span, call) else {
            return;
        };
        if let Some((recorder, owner)) = self.recording() {
            recorder.evaluations.insert(span, (fact, owner));
        }
    }

    fn list_evaluation(&self, span: Span, call: &CallExpr) -> Option<EvaluationFact> {
        use EvaluationKind::*;

        let recorder = self.recorder.as_deref()?;
        let (record, _) = recorder.calls.get(&span)?;
        let at = record.callee;
        let (Target::Binding(id), _, _) = recorder.occurrences.get(&at)? else {
            return None;
        };
        let method = &self.scopes.bindings[id.0];
        let kind = match method.name.as_ref() {
            "map" => Map,
            "filter" => {
                if let [test] = record.arguments.as_slice()
                    && let Some((RecordedType::Later(ty), _)) = recorder.types.get(&test.span)
                    && let Ty::Function(f) = ty.unfold()
                    && f.throws
                        .as_ref()
                        .is_some_and(|throws| throws.errors != Ty::Never)
                {
                    FallibleFilter
                } else {
                    Filter
                }
            }
            "take" => Take,
            "first" if record.arguments.is_empty() => First,
            "first" => FirstMatching,
            "len" => Length,
            "sort" => Sort,
            _ => return None,
        };
        let file = method.name_span.file;
        let bundled = match kind {
            Sort => self.bundled_joined(file),
            _ => self.bundled_prelude(file),
        };
        if !bundled || recorder.evaluations.contains_key(&span) {
            return None;
        }
        let Expr::Field(field) = call.callee()? else {
            return None;
        };
        let receiver = crate::function::unparenthesized(&field.object()?);
        let mut input = self.span(receiver.syntax());
        let (RecordedType::Later(ty), _) = recorder.types.get(&input)? else {
            return None;
        };
        if !matches!(ty.unfold(), Ty::List(_) | Ty::Tuple(_)) {
            return None;
        }
        if let Expr::Name(_) = receiver
            && let Some((Target::Binding(id), _, _)) = recorder.occurrences.get(&input)
        {
            let binding = &self.scopes.bindings[id.0];
            if binding.local
                && binding.mut_range.is_none()
                && binding.current.span.file == span.file
            {
                input = binding.current.span;
            }
        }
        Some(EvaluationFact {
            span,
            at,
            input: Some(input),
            kind,
        })
    }

    /// Only the surrounding statement knows if this is a guard. An
    /// identical call used as a block's result can still be lazy.
    #[inline(never)]
    pub(crate) fn note_guard_evaluation(&mut self, expr: &Expr, never: bool) {
        use EvaluationKind::*;
        let expr = crate::function::unparenthesized(expr);
        let span = self.span(expr.syntax());
        let Some((recorder, owner)) = self.recording() else {
            return;
        };
        if let Some((fact, _)) = recorder.evaluations.get_mut(&span) {
            if let Try { guard, .. } = &mut fact.kind {
                *guard = true;
            }
            return;
        }
        let (at, kind) = match expr {
            Expr::Call(_) => {
                let Some((call, _)) = recorder.calls.get(&span) else {
                    return;
                };
                (call.callee, if never { Guard } else { UnitGuard })
            }
            Expr::If(_)
            | Expr::Match(_)
            | Expr::For(_)
            | Expr::While(_)
            | Expr::Assert(_)
            | Expr::Throw(_)
            | Expr::Abort(_) => {
                let Some(token) = expr.syntax().first_token() else {
                    return;
                };
                let kind = match expr {
                    Expr::Assert(_) | Expr::Throw(_) | Expr::Abort(_) => Guard,
                    _ => ControlGuard,
                };
                (Span::new(span.file, token.text_range()), kind)
            }
            _ => return,
        };
        let fact = EvaluationFact {
            span,
            at,
            input: None,
            kind,
        };
        recorder.evaluations.insert(span, (fact, owner));
    }

    pub(crate) fn note_parallel_evaluation(&mut self, span: Span, at: Span) {
        if let Some((recorder, owner)) = self.recording() {
            let fact = EvaluationFact {
                span,
                at,
                input: None,
                kind: EvaluationKind::Parallel,
            };
            recorder.evaluations.insert(span, (fact, owner));
        }
    }

    pub(crate) fn note_defer_evaluation(&mut self, stmt: &gcsl2_syntax::ast::ExprStmt) {
        if self.recorder.is_none() {
            return;
        }
        let Some(keyword) = stmt.syntax().first_token() else {
            return;
        };
        let span = self.span(stmt.syntax());
        let at = Span::new(span.file, keyword.text_range());
        let input = stmt
            .expr()
            .map(|expr| self.span(crate::function::unparenthesized(&expr).syntax()));
        if let Some((recorder, owner)) = self.recording() {
            let fact = EvaluationFact {
                span,
                at,
                input,
                kind: EvaluationKind::Defer,
            };
            recorder.evaluations.insert(span, (fact, owner));
        }
    }

    /// Record the same ordering decision that lowers this call. The
    /// declared signature alone cannot say how a callback was supplied.
    #[inline(never)]
    pub(crate) fn note_ordered_call(&mut self, span: Span, kind: EvaluationKind) {
        if let Some((recorder, owner)) = self.recording()
            && let Some((call, _)) = recorder.calls.get(&span)
        {
            let fact = EvaluationFact {
                span,
                at: call.callee,
                input: None,
                kind,
            };
            recorder.evaluations.insert(span, (fact, owner));
        }
    }

    /// Use the body's type before it is combined with the fallback.
    #[inline(never)]
    pub(crate) fn note_try_evaluation(
        &mut self,
        expr: &gcsl2_syntax::ast::TryExpr,
        ty: &Ty,
        fallible: bool,
        ordered: bool,
    ) {
        let Some(token) = expr.try_token() else {
            return;
        };
        let span = self.span(expr.syntax());
        let at = Span::new(self.file, token.text_range());
        let input = expr
            .body()
            .map(|body| self.span(crate::function::unparenthesized(&body).syntax()));
        let list = matches!(ty.unfold(), Ty::List(_) | Ty::Tuple(_));
        let kind = EvaluationKind::Try {
            ordered,
            guard: false,
            fallible,
            list,
        };
        if let Some((recorder, owner)) = self.recording() {
            recorder.evaluations.insert(
                span,
                (
                    EvaluationFact {
                        span,
                        at,
                        input,
                        kind,
                    },
                    owner,
                ),
            );
        }
    }

    /// Notes that the callee of `call` was just checked, so that the call
    /// is recorded with what it calls, which is found next: see
    /// [`Checker::calling`].
    #[inline]
    pub(crate) fn note_calling(&mut self, call: &CallExpr) {
        if let Some(recorder) = self.recorder.as_deref_mut() {
            recorder.calling = Some(call.clone());
        }
    }

    /// The call whose callee was just checked, if this computation records
    /// facts: what is found to be called next is what it calls.
    #[inline]
    pub(crate) fn calling(&mut self) -> Option<CallExpr> {
        self.recorder.as_deref_mut()?.calling.take()
    }

    /// Notes that `call`, at `span`, calls `function` with the arguments
    /// matched to their parameters by `matched`. For a lambda
    /// checked at each call, `undecided` says which of its parameters each
    /// call decides the type of; it is empty for anything else.
    #[inline(never)]
    pub(crate) fn note_call_site(
        &mut self,
        call: &CallExpr,
        function: &Arc<FnTy>,
        undecided: Vec<bool>,
        matched: &crate::function::Matched<'_>,
        span: Span,
    ) {
        if self.recording().is_none() {
            return;
        }
        let Some(callee) = call.callee() else {
            return;
        };
        let record = CallRecord {
            callee: self.callee_span(&callee),
            inside: call.args().map(|list| Self::inside(self.file, &list)),
            function: function.clone(),
            undecided,
            instantiated: None,
            arguments: self.call_arguments(function, matched, call.trailing()),
        };
        if let Some((recorder, owner)) = self.recording() {
            // Rechecking on trial can decide on a different order.
            recorder.evaluations.remove(&span);
            recorder.calls.insert(span, (record, owner));
        }
    }

    /// Property arguments are matched exactly like a call's. Record the
    /// match even on an incomplete use, before discarding the trial.
    pub(crate) fn note_property_site(
        &mut self,
        named: &Expr,
        list: &ArgList,
        function: &Arc<FnTy>,
        matched: &crate::function::Matched<'_>,
        span: Span,
    ) {
        if self.recording().is_none() {
            return;
        }
        let record = CallRecord {
            callee: self.callee_span(named),
            inside: Some(Self::inside(self.file, list)),
            function: function.clone(),
            undecided: Vec::new(),
            instantiated: None,
            arguments: self.call_arguments(function, matched, None),
        };
        if let Some((recorder, owner)) = self.recording() {
            recorder.calls.insert(span, (record, owner));
        }
    }

    fn callee_span(&self, callee: &Expr) -> Span {
        let after = |at: Option<gcsl2_syntax::SyntaxToken>| {
            let whole = self.span(callee.syntax());
            at.map_or(whole, |token| {
                Span::new(
                    self.file,
                    gcsl2_diagnostics::TextRange::new(token.text_range().end(), whole.range.end()),
                )
            })
        };
        match callee {
            Expr::KindedName(name) => after(name.at_token()),
            Expr::KindedField(field) => after(field.at_token()),
            Expr::Field(field) => field.field().map_or_else(
                || self.span(field.syntax()),
                |name| self.span(name.syntax()),
            ),
            _ => self.span(callee.syntax()),
        }
    }

    fn call_arguments(
        &mut self,
        function: &FnTy,
        matched: &crate::function::Matched<'_>,
        trailing: Option<BlockExpr>,
    ) -> Vec<Argument> {
        let args = matched.args;
        let (filled, block) = matched.by_argument();
        // A block given for a parameter has to fit its type.
        for (arg, parameters) in args.iter().zip(&filled) {
            let value = match arg {
                Arg::Positional(value) => Some(value.clone()),
                Arg::Named(named) => named.value(),
                Arg::Spread(_) => None,
            };
            if let (Some(value), [index]) = (value, &parameters[..]) {
                self.note_expected(&value, &function.params[*index].ty);
            }
        }
        if let (Some(written), Some(index)) = (&trailing, block) {
            self.note_expected(&Expr::Block(written.clone()), &function.params[index].ty);
        }
        let mut arguments: Vec<Argument> = args
            .iter()
            .zip(filled)
            .map(|(arg, parameters)| Argument {
                span: self.span(arg.syntax()),
                kind: match arg {
                    Arg::Positional(_) => ArgumentKind::Positional,
                    Arg::Named(_) => ArgumentKind::Named,
                    Arg::Spread(_) => ArgumentKind::Spread,
                },
                parameters,
            })
            .collect();
        if let Some(written) = &trailing {
            arguments.push(Argument {
                span: self.span(written.syntax()),
                kind: ArgumentKind::Block,
                parameters: block.into_iter().collect(),
            });
        }
        arguments
    }

    /// Notes that the call at `span`, recorded already, calls `function`
    /// with its types in place.
    #[inline(never)]
    pub(crate) fn note_instantiated(&mut self, span: Span, function: &Arc<FnTy>) {
        if let Some((recorder, _)) = self.recording()
            && let Some((record, _)) = recorder.calls.get_mut(&span)
        {
            record.instantiated = Some(function.clone());
        }
    }

    /// Where the arguments in `list` are written: from just after its
    /// `(` to just before its `)`, or, if it has none, to the next token
    /// after the arguments, or the end of the file.
    fn inside(file: FileId, list: &ArgList) -> Span {
        use gcsl2_syntax::SyntaxKind;
        let node = list.syntax();
        let mut start = node.text_range().start();
        let mut end = None;
        let mut last = None;
        for element in node.children_with_tokens() {
            match element.kind() {
                SyntaxKind::LParen => start = element.text_range().end(),
                SyntaxKind::RParen => {
                    end = Some(element.text_range().start());
                    break;
                }
                kind if !kind.is_trivia() => last = Some(element),
                _ => {}
            }
        }
        let end = end.unwrap_or_else(|| match last {
            // What could not be read as an argument, as a `}` closing the
            // block around, ends them.
            Some(error) if error.kind() == SyntaxKind::Error => error.text_range().start(),
            _ => {
                let mut end = node.text_range().end();
                let mut next = node.last_token().and_then(|token| token.next_token());
                while let Some(token) = next.filter(|token| token.kind().is_trivia()) {
                    end = token.text_range().end();
                    next = token.next_token();
                }
                end
            }
        });
        Span::new(
            file,
            gcsl2_diagnostics::TextRange::new(start, end.max(start)),
        )
    }

    /// Where code can be written inside `node`: from just after its first
    /// `{`, or its start if it has none, to just before its last `}`, or,
    /// if it has none yet, to its end and the space after it, where an
    /// author goes on typing.
    pub(crate) fn inside_braces(&self, node: &gcsl2_syntax::SyntaxNode) -> Span {
        use gcsl2_syntax::SyntaxKind;
        let mut start = node.text_range().start();
        let open = node
            .children_with_tokens()
            .find(|element| element.kind() == SyntaxKind::LBrace);
        if let Some(open) = &open {
            start = open.text_range().end();
        }
        let end = match node.last_token() {
            Some(close)
                if close.kind() == SyntaxKind::RBrace
                    && open.is_some_and(|open| open.text_range() != close.text_range()) =>
            {
                close.text_range().start()
            }
            _ => {
                let mut end = node.text_range().end();
                let mut next = node.last_token().and_then(|token| token.next_token());
                while let Some(token) = next.filter(|token| token.kind().is_trivia()) {
                    end = token.text_range().end();
                    next = token.next_token();
                }
                end
            }
        };
        Span::new(
            self.file,
            gcsl2_diagnostics::TextRange::new(start, end.max(start)),
        )
    }

    /// Notes that `span` names the method or function of definition `id`.
    #[inline]
    pub(crate) fn note_def_use(&mut self, span: Span, id: DefId) {
        if self.recorder.is_some() {
            let binding = self.defs[id.0].binding();
            self.note_occurrence(span, binding, Access::Read);
        }
    }

    /// Notes that `span` names the symbol `fact` is about, which is not a
    /// binding.
    fn note_keyed(&mut self, span: Span, fact: SymbolFact) {
        if let Some((recorder, owner)) = self.recording() {
            recorder
                .occurrences
                .insert(span, (Target::Key(fact.key.clone()), Access::Read, owner));
            recorder.keyed.insert(fact.key.clone(), (fact, owner));
        }
    }

    /// Notes that binding `import`, which an import made, read at `span`,
    /// stands for what was recorded at `span` while it was read, which it
    /// then names there instead.
    #[inline]
    pub(crate) fn note_imported_use(&mut self, span: Span, import: BindingId) {
        if self.recorder.is_some() {
            self.record_imported_use(span, import);
        }
    }

    #[inline(never)]
    fn record_imported_use(&mut self, span: Span, import: BindingId) {
        if let Some((recorder, owner)) = self.recording() {
            if let Some((target, _, _)) = recorder.occurrences.remove(&span) {
                recorder.definitions.insert(import, target);
            }
            recorder
                .occurrences
                .insert(span, (Target::Binding(import), Access::Read, owner));
        }
    }

    /// Notes that the expression at `span` has type `ty`.
    #[inline(never)]
    pub(crate) fn note_type(&mut self, span: Span, ty: &Ty) {
        if let Some((recorder, owner)) = self.recording() {
            let recorded = match (ty, &recorder.shown_this) {
                (Ty::Object(object), Some((known, text))) if Arc::ptr_eq(object, known) => {
                    RecordedType::Shown(text.clone())
                }
                _ => RecordedType::Later(ty.clone()),
            };
            recorder.types.insert(span, (recorded, owner));
        }
    }

    /// Notes that a callable's result, whose type is not written, has type
    /// `ty`, which a tool can show at `at`.
    pub(crate) fn note_result(&mut self, at: Span, ty: &Ty) {
        if let Some((recorder, owner)) = self.recording() {
            recorder.results.insert(at, (ty.clone(), owner));
        }
    }

    /// Notes the defaults written for the parameters of the definition
    /// whose name's binding is `binding`.
    pub(crate) fn note_defaults(&mut self, binding: BindingId, defaults: Vec<Option<Arc<str>>>) {
        if let Some((recorder, within)) = self.recording() {
            recorder.defaults.insert(binding, (defaults, within));
        }
    }

    /// Notes that the first name of a part of a dotted declaration, at
    /// `span`, declares the binding named `head` whose first part's first
    /// name is at `first`.
    #[inline]
    pub(crate) fn note_dotted_part(&mut self, span: Span, head: &Arc<str>, first: Span) {
        if self.recorder.is_some() {
            self.record_dotted_part(span, head, first);
        }
    }

    #[inline(never)]
    fn record_dotted_part(&mut self, span: Span, head: &Arc<str>, first: Span) {
        if let Some((recorder, owner)) = self.recording() {
            let key = SymbolKey::At {
                span: SpanKey::of(first),
                name: head.clone(),
            };
            recorder.places.push((key.clone(), span, owner));
            recorder
                .occurrences
                .insert(span, (Target::Key(key), Access::Declaration, owner));
        }
    }

    /// Notes that `this`, read at `span`, is the object definition `def`
    /// is called on, of type `ty`. Each definition's `this` is a symbol of
    /// its own, a parameter declared at the definition's name.
    pub(crate) fn note_this(&mut self, span: Span, def: DefId, ty: &Ty) {
        let key = self.this_key(def);
        let fact = self.this_fact(def, Some(ty));
        let Some((recorder, owner)) = self.recording() else {
            return;
        };
        if let (Ty::Object(object), Some(text)) = (ty, &fact.ty) {
            recorder.shown_this = Some((object.clone(), text.clone()));
        }
        if let Some((known, _)) = recorder.keyed.get_mut(&key) {
            // A directory's object, recorded without its type until used.
            if known.ty.is_none() {
                known.ty = fact.ty;
                known.type_definition = fact.type_definition;
            }
            recorder
                .occurrences
                .insert(span, (Target::Key(key), Access::Read, owner));
            return;
        }
        self.note_keyed(span, fact);
    }

    /// Notes what `this` is in the scope just opened for the parameters of
    /// definition `def`: the object it is called on, of type `ty`, if it
    /// is called on one. See [`ScopeFact::this`].
    #[inline]
    pub(crate) fn note_this_in_scope(&mut self, def: DefId, ty: Option<&Ty>) {
        if self.recorder.is_some() {
            self.record_this_in_scope(def, ty);
        }
    }

    #[inline(never)]
    fn record_this_in_scope(&mut self, def: DefId, ty: Option<&Ty>) {
        let Some(index) = self.scopes.scopes.last().and_then(|scope| scope.record) else {
            return;
        };
        // A top-level definition's `this` is its directory's object, of the
        // fields made before it, which checking it alone does not know, and
        // checking it in place does: so its type is recorded where `this`
        // is used, which checks the definition in place, and the analysis
        // does not depend on whether the definition was answered.
        let directory = self.defs[def.0].is_top_level() && self.defs[def.0].owner.is_none();
        let fact = ty.map(|ty| self.this_fact(def, (!directory).then_some(ty)));
        if let Some((recorder, owner)) = self.recording() {
            let key = fact.map(|fact| {
                let key = fact.key.clone();
                recorder.keyed.entry(key.clone()).or_insert((fact, owner));
                key
            });
            recorder.this.push((index, key, owner));
        }
    }

    /// The symbol of definition `def`'s `this`: a parameter declared at
    /// the definition's name.
    fn this_key(&self, def: DefId) -> SymbolKey {
        SymbolKey::At {
            span: SpanKey::of(self.this_at(def)),
            name: "this".into(),
        }
    }

    /// Where definition `def`'s `this` is declared: at its name.
    fn this_at(&self, def: DefId) -> Span {
        self.scopes.bindings[self.defs[def.0].binding().0].name_span
    }

    /// What is known of definition `def`'s `this`, including its type when known.
    fn this_fact(&self, def: DefId, ty: Option<&Ty>) -> SymbolFact {
        let key = self.this_key(def);
        let at = self.this_at(def);
        // An `impl`'s `This` is its type.
        let type_definition = ty.and_then(|ty| {
            let mut bound = ty.clone();
            while let Ty::Var(var) = &bound {
                bound = var.bound();
            }
            type_definition(&bound)
        });
        SymbolFact {
            name: "this".into(),
            role: Role::Parameter,
            declared: vec![at],
            ty: ty.map(|ty| Texts::default().text(ty)),
            signature: None,
            type_definition,
            definition: None,
            head: None,
            owned: true,
            key,
        }
    }

    /// Notes the names of `parts`, the parts of dotted binding `id`, named
    /// `head`, of type `ty`, each with where its names after the first
    /// are. Each path through the binding, as `dev.peios` and
    /// `dev.peios.installerd` are through `dev`, is a field of its object,
    /// one symbol wherever it is written, declared where the first part
    /// that writes it does: unless a part declares a definition or a type
    /// by it, which is that binding. Reads through the binding by the
    /// path's names name the same symbols: see
    /// [`Checker::note_dotted_read`].
    pub(crate) fn note_dotted(
        &mut self,
        id: BindingId,
        head: &str,
        parts: &[(&[Arc<str>], &[Span])],
        ty: &Ty,
    ) {
        if self.recording().is_none() {
            return;
        }
        let mut texts = Texts::default();
        let mut found: HashMap<Arc<str>, Target> = HashMap::new();
        let mut noted: Vec<(Span, Target, Option<SymbolFact>)> = Vec::new();
        for (names, spans) in parts {
            // An import's names are one path.
            if names.len() != spans.len() {
                continue;
            }
            let mut full = head.to_owned();
            let mut field_ty = Some(ty.clone());
            for (index, (name, span)) in names.iter().zip(spans.iter()).enumerate() {
                full.push('.');
                full.push_str(name);
                field_ty = field_ty.and_then(|ty| ty.field(name));
                if let Some(target) = found.get(full.as_str()) {
                    noted.push((*span, target.clone(), None));
                    continue;
                }
                let path: Arc<str> = full.as_str().into();
                let declared = (index + 1 == names.len())
                    .then(|| self.dotted_declared(&path, *span))
                    .flatten();
                let (target, fact) = match declared {
                    Some(binding) => (Target::Binding(binding), None),
                    None => {
                        let key = dotted_key(*span, &path);
                        let fact = SymbolFact {
                            key: key.clone(),
                            name: path.clone(),
                            role: Role::Field,
                            declared: vec![*span],
                            type_definition: field_ty.as_ref().and_then(type_definition),
                            ty: field_ty.as_ref().map(|ty| texts.text(ty)),
                            signature: None,
                            definition: None,
                            head: None,
                            owned: true,
                        };
                        (Target::Key(key), Some(fact))
                    }
                };
                found.insert(path, target.clone());
                noted.push((*span, target, fact));
            }
        }
        let Some((recorder, owner)) = self.recording() else {
            return;
        };
        for (span, target, fact) in noted {
            match (&target, fact) {
                (Target::Key(key), Some(fact)) => {
                    recorder.keyed.insert(key.clone(), (fact, owner));
                }
                (Target::Key(key), None) => recorder.places.push((key.clone(), span, owner)),
                (Target::Binding(_), _) => {}
            }
            recorder
                .occurrences
                .insert(span, (target, Access::Declaration, owner));
        }
        if let Some(longest) = found.keys().map(|path| path.len()).max() {
            let paths = recorder.dotted.entry(id).or_default();
            paths.longest = paths.longest.max(longest);
            if paths.names.is_empty() {
                paths.names = found;
            } else {
                paths.names.extend(found);
            }
        }
    }

    /// The binding of the definition or type that the last name of a part
    /// of a dotted declaration, at `span`, declares by the whole dotted
    /// name `path`, if it declares one: a type is in scope by its whole
    /// dotted name, and a definition is found by where its name is.
    pub(crate) fn dotted_declared(&self, path: &str, span: Span) -> Option<BindingId> {
        let at = |binding: &BindingId| self.scopes.bindings[binding.0].name_span == span;
        self.scopes
            .lookup(path)
            .map(|(binding, _)| binding)
            .filter(at)
            .or_else(|| {
                (0..self.defs.len())
                    .map(|def| self.defs[def].binding())
                    .find(at)
            })
    }

    /// Notes that `field`, just read, names what a path through a dotted
    /// binding names, if its object is such a binding or a field of one
    /// read by name: `installerd` in `dev.peios.installerd`.
    #[inline(never)]
    pub(crate) fn note_dotted_read(&mut self, field: &gcsl2_syntax::ast::FieldExpr) {
        let Some((recorder, _)) = self.recording() else {
            return;
        };
        if recorder.dotted.is_empty() {
            return;
        }
        let Some(name) = field.field() else {
            return;
        };
        let span = self.span(name.syntax());
        let Some(path) = self.dotted_path(field) else {
            return;
        };
        if let Some((head, _)) = path.first().and_then(|head| self.scopes.lookup(head)) {
            self.note_dotted_name(span, head, &path.join("."));
        }
    }

    /// Notes that `span` names what `path`, a dotted path whose first name
    /// is a dotted binding in scope, names, if it names anything.
    fn note_dotted_name(&mut self, span: Span, head: BindingId, path: &str) {
        if let Some((recorder, owner)) = self.recording()
            && let Some(paths) = recorder.dotted.get(&head)
            && let Some(target) = paths.names.get(path).cloned()
        {
            recorder
                .occurrences
                .insert(span, (target, Access::Read, owner));
        }
    }

    /// The names `field` reads by, from the first: `dev`, `peios` and
    /// `installerd` in `dev.peios.installerd`. `None` unless each is read
    /// by name, from a name.
    fn dotted_path(&self, field: &gcsl2_syntax::ast::FieldExpr) -> Option<Vec<String>> {
        let mut names = vec![field.field()?.text()?];
        let mut object = field.object()?;
        loop {
            match object {
                Expr::Field(inner)
                    if inner.question_dot().is_none() && inner.computed().is_none() =>
                {
                    names.push(inner.field()?.text()?);
                    object = inner.object()?;
                }
                Expr::Name(name) => {
                    names.push(name.text()?);
                    break;
                }
                _ => return None,
            }
        }
        names.reverse();
        Some(names)
    }

    /// Notes that the names of `prefix`, before `last`, of a type path
    /// that names the type a dotted declaration declares, as `dev` and
    /// `peios` in `dev.peios.Version`, name the dotted binding and its
    /// fields, as far as this computation knows them; and that `last`
    /// names the type's binding, `id`.
    pub(crate) fn note_dotted_type(
        &mut self,
        prefix: &[gcsl2_syntax::ast::NameRef],
        last: Span,
        id: BindingId,
    ) {
        if self.recording().is_none() {
            return;
        }
        self.note_occurrence(last, id, Access::Read);
        let Some((first, rest)) = prefix.split_first() else {
            return;
        };
        let Some(mut path) = first.text() else {
            return;
        };
        let Some((head, _)) = self.scopes.lookup(&path) else {
            return;
        };
        self.note_occurrence(self.span(first.syntax()), head, Access::Read);
        let Some(longest) = self
            .recording()
            .and_then(|(recorder, _)| recorder.dotted.get(&head).map(|paths| paths.longest))
        else {
            return;
        };
        for name in rest {
            if path.len() >= longest {
                break;
            }
            let Some(text) = GreenRef::of(name.syntax()).name() else {
                return;
            };
            path.push('.');
            path.push_str(text);
            self.note_dotted_name(self.span(name.syntax()), head, &path);
        }
    }

    /// Notes that `span` names the member `name` of trait `trait_def`.
    pub(crate) fn note_trait_member(&mut self, span: Span, trait_def: &crate::TypeDef, name: &str) {
        if self.recorder.is_none() {
            return;
        }
        let Some(info) = self.traits.get(trait_def.id()) else {
            return;
        };
        let Some(member) = info.members.iter().find(|member| &*member.name == name) else {
            return;
        };
        if let Some(default) = member.default {
            self.note_def_use(span, default);
            return;
        }
        let fact = self.trait_member_fact(member);
        self.note_keyed(span, fact);
    }

    /// What is known about `member`, a trait's member without a body.
    fn trait_member_fact(&self, member: &crate::traits::TraitMember) -> SymbolFact {
        let mut texts = Texts::default();
        let ty = member.ty.clone().map(Ty::Function);
        SymbolFact {
            key: SymbolKey::At {
                span: SpanKey::of(member.span),
                name: member.name.clone(),
            },
            name: member.name.clone(),
            role: Role::Method,
            declared: vec![member.span],
            signature: member
                .ty
                .as_ref()
                .map(|function| Box::new(texts.signature(function, None))),
            ty: ty.as_ref().map(|ty| texts.text(ty)),
            type_definition: None,
            definition: None,
            head: None,
            owned: true,
        }
    }

    /// In `util.Shape::Circle`, `Shape` refers to the family of the resolved
    /// member, even if there is another `Shape` in the current scope.
    pub(crate) fn note_qualified_family(&mut self, span: Span, member: BindingId) {
        if let Some(TypeBinding::Decl(def)) = &self.scopes.bindings[member.0].ty_binding
            && let Some(family) = def.family()
            && let Some(key) = decl_key(family)
            && let Some((recorder, owner)) = self.recording()
        {
            recorder
                .occurrences
                .insert(span, (Target::Key(key), Access::Read, owner));
        }
    }

    /// Notes that `span` names the member `name` of the implicit enum
    /// `family`, which is not declared.
    pub(crate) fn note_implicit_member(&mut self, span: Span, member: &Arc<crate::TypeDef>) {
        if self.recorder.is_none() {
            return;
        }
        let (Some(family), DeclId::Member(at, name)) = (member.family(), member.id()) else {
            return;
        };
        let _ = family;
        let key = SymbolKey::ImplicitMember {
            family: SpanKey::of(*at),
            name: name.clone(),
        };
        let fact = SymbolFact {
            key,
            name: member.name.clone(),
            role: Role::EnumMember,
            declared: Vec::new(),
            ty: None,
            signature: None,
            type_definition: None,
            definition: None,
            head: None,
            owned: false,
        };
        self.note_keyed(span, fact);
    }

    /// Notes that `span` names the field `name` of a value of type `ty`,
    /// as `access`: it names each place the field could have been
    /// written, as the type's origins say, and, for a value of a declared
    /// type whose declaration writes the field, as `type Rect = { width:
    /// Int }` does, that field.
    #[inline]
    pub(crate) fn note_field(&mut self, span: Span, ty: &Ty, name: &str, access: Access) {
        if self.recorder.is_some() && self.instances_checking == 0 {
            self.record_field(span, ty, name, access);
        }
    }

    #[inline(never)]
    fn record_field(&mut self, span: Span, ty: &Ty, name: &str, access: Access) {
        self.record_declared_field(span, ty, name);
        let origins = ty.field_origins(name);
        self.note_outside(span, &origins);
        self.note_field_origins(span, origins, access);
    }

    /// Notes that `span` names a field that could have been written at
    /// each of `origins`, as `access`.
    pub(crate) fn note_field_origins(
        &mut self,
        span: Span,
        origins: Vec<SymbolKey>,
        access: Access,
    ) {
        if origins.is_empty() {
            return;
        }
        if let Some((recorder, owner)) = self.recording() {
            recorder
                .fields
                .insert(span, (origins.into(), access, owner));
        }
    }

    /// Notes that a value of type `value`, at `span`, was given the type
    /// `expected`, which it fits: each field of the value is linked to the
    /// field of the same name of the type, in objects inside them too, and
    /// a field of a value given `Any` is reached where a rename could not
    /// follow it.
    #[inline]
    pub(crate) fn note_fitted(&mut self, value: &Ty, expected: &Ty, span: Span) {
        if self.recorder.is_some() {
            self.record_fitted(value, expected, span);
        }
    }

    #[inline(never)]
    fn record_fitted(&mut self, value: &Ty, expected: &Ty, span: Span) {
        if self.recording().is_none() {
            return;
        }
        let mut links = Vec::new();
        let mut forgotten = Vec::new();
        fitted(
            value,
            expected,
            &mut links,
            &mut forgotten,
            &mut Unfolded::default(),
        );
        let Some((recorder, owner)) = self.recording() else {
            return;
        };
        for (a, b) in links {
            recorder.links.push((a, b, owner));
        }
        for field in forgotten {
            let kind = Cold::Any;
            recorder.cold.push((ColdFact { field, span, kind }, owner));
        }
    }

    /// Notes that a value of type `ty` is read at `span` by a key of type
    /// `key`, computed: a key that is one string, known while checking, is
    /// the field of that name, and any other reaches each field it can
    /// name where a rename could not follow it.
    #[inline]
    pub(crate) fn note_key_read(&mut self, ty: &Ty, key: &Ty, span: Span) {
        if self.recorder.is_some() {
            self.record_key_read(ty, key, span);
        }
    }

    #[inline(never)]
    fn record_key_read(&mut self, ty: &Ty, key: &Ty, span: Span) {
        let members = key.members();
        let names: Option<Vec<&str>> = members
            .iter()
            .map(|member| match member {
                Ty::Literal(crate::ty::Literal::String(name)) => Some(name.as_ref()),
                _ => None,
            })
            .collect();
        let fields = match names.as_deref() {
            Some([name]) => return self.note_field(span, ty, name, Access::Read),
            Some(names) => computed_key_fields(ty, names.iter().copied()),
            None => {
                let operational = ty.operational();
                let objects = operational.members();
                let names = objects
                    .iter()
                    .filter_map(|member| match member {
                        Ty::Object(object) => Some(object.fields()),
                        _ => None,
                    })
                    .flatten()
                    .map(|(name, _)| name.as_ref());
                computed_key_fields(ty, names)
            }
        };
        self.note_cold_fields(fields, span, Cold::ComputedKey);
    }

    /// Notes that a value of type `ty`, a module's top directory's object,
    /// leaves the module: each of its fields, and each in an object inside
    /// one, is reached where it is written by what the module is given to.
    #[inline]
    pub(crate) fn note_leaving(&mut self, ty: &Ty) {
        if self.recorder.is_some() {
            self.record_leaving(ty);
        }
    }

    #[inline(never)]
    fn record_leaving(&mut self, ty: &Ty) {
        let mut fields = Vec::new();
        every_origin(ty, &mut fields, &mut Unfolded::default());
        if let Some((recorder, owner)) = self.recording() {
            for field in fields {
                let SymbolKey::At { span, .. } = &field else {
                    continue;
                };
                let span = span.span();
                let kind = Cold::LeavesModule;
                recorder.cold.push((ColdFact { field, span, kind }, owner));
            }
        }
    }

    /// Notes that the field read at `span` from code in this computation's
    /// file comes from outside its module, at each of `origins` that is
    /// written in another module, or in no module, as the prelude is.
    fn note_outside(&mut self, span: Span, origins: &[SymbolKey]) {
        let here = self.module_of(span.file);
        let outside: Vec<SymbolKey> = origins
            .iter()
            .filter(|origin| match origin {
                SymbolKey::At { span: at, .. } => {
                    at.file != span.file && self.module_of(at.file) != here
                }
                _ => false,
            })
            .cloned()
            .collect();
        self.note_cold_fields(outside, span, Cold::FromOutside);
    }

    /// The top unit of the module the file `file` is in, if it is in one.
    fn module_of(&self, file: gcsl2_diagnostics::FileId) -> Option<crate::module::UnitId> {
        let mut unit = self.modules.unit_of(file)?;
        while let Some(parent) = self.modules.unit(unit).parent {
            unit = parent;
        }
        Some(unit)
    }

    /// Notes that each of `fields` is reached at `span` in a way, `kind`,
    /// that a rename could not follow.
    pub(crate) fn note_cold_fields(&mut self, fields: Vec<SymbolKey>, span: Span, kind: Cold) {
        if let Some((recorder, owner)) = self.recording() {
            for field in fields {
                recorder.cold.push((ColdFact { field, span, kind }, owner));
            }
        }
    }

    /// Notes that each field the block at `block`, of type `ty`, declares
    /// is also the field of the same name of `target`, the type `Type{ …
    /// }` makes of the block.
    #[inline]
    pub(crate) fn note_constructed(&mut self, block: Span, ty: &Ty, target: &Ty) {
        if self.recorder.is_some() {
            self.record_constructed(block, ty, target);
        }
    }

    #[inline(never)]
    fn record_constructed(&mut self, block: Span, ty: &Ty, target: &Ty) {
        let Ty::Object(object) = ty else {
            return;
        };
        let Some(origins) = object.origins() else {
            return;
        };
        for (name, places) in origins.iter() {
            for place in places.iter() {
                // Only the fields the block writes itself, not those a
                // spread in it gives.
                let SymbolKey::At { span, .. } = place else {
                    continue;
                };
                let span = span.span();
                if span.file != block.file || !block.range.contains_range(span.range) {
                    continue;
                }
                let found = target.field_origins(name);
                self.note_field_origins(span, found, Access::Write);
            }
        }
    }

    /// Notes that the field `name` of a written object type is written at
    /// `span`, with type `ty`, and gives the key of its symbol.
    pub(crate) fn note_written_field(&mut self, span: Span, name: &Arc<str>, ty: &Ty) -> SymbolKey {
        let key = SymbolKey::At {
            span: SpanKey::of(span),
            name: name.clone(),
        };
        if let Some((recorder, owner)) = self.recording()
            && !recorder.keyed.contains_key(&key)
        {
            let mut texts = Texts::default();
            let fact = SymbolFact {
                key: key.clone(),
                name: name.clone(),
                role: Role::Field,
                declared: vec![span],
                type_definition: type_definition(ty),
                signature: match ty {
                    Ty::Function(function) => Some(Box::new(texts.signature(function, None))),
                    _ => None,
                },
                ty: Some(texts.text(ty)),
                definition: None,
                head: None,
                owned: true,
            };
            recorder
                .occurrences
                .insert(span, (Target::Key(key.clone()), Access::Declaration, owner));
            recorder.keyed.insert(key.clone(), (fact, owner));
        }
        key
    }

    #[inline(never)]
    fn record_declared_field(&mut self, span: Span, ty: &Ty, name: &str) {
        let Some(field) = self.declared_field(ty, name) else {
            return;
        };
        let mut texts = Texts::default();
        let field_ty = ty.field(name);
        let name: Arc<str> = name.into();
        let fact = SymbolFact {
            key: SymbolKey::At {
                span: SpanKey::of(field),
                name: name.clone(),
            },
            name,
            role: Role::Field,
            declared: vec![field],
            type_definition: field_ty.as_ref().and_then(type_definition),
            ty: field_ty.as_ref().map(|ty| texts.text(ty)),
            signature: match &field_ty {
                Some(Ty::Function(function)) => Some(Box::new(texts.signature(function, None))),
                _ => None,
            },
            definition: None,
            head: None,
            owned: false,
        };
        self.note_keyed(span, fact);
    }

    /// Where the declaration of `ty`, a declared type, or a distinct type
    /// or alias of one, writes its field `name`, if it does: only a type
    /// whose declaration is an object type written out.
    fn declared_field(&mut self, ty: &Ty, name: &str) -> Option<Span> {
        // A type parameter's value, as `this` in an `impl`, has its bound's
        // fields.
        let mut ty = ty.clone();
        while let Ty::Var(var) = &ty {
            ty = var.bound();
        }
        let Ty::Named(named) = &ty else {
            return None;
        };
        let DeclId::At(at, _) = named.def.id() else {
            return None;
        };
        if let Some(fields) = self.recorder.as_ref()?.declared_fields.get(at) {
            return fields.get(name).copied();
        }
        // Looking up each read separately would walk the entire object
        // declaration once per field. Preserve the first match even for
        // invalid declarations that repeat a name.
        let mut fields = HashMap::new();
        if let Some(written) = self.written_fields(&named.def) {
            fields.reserve(written.len());
            for (field, span) in written {
                fields.entry(field).or_insert(span);
            }
        }
        let span = fields.get(name).copied();
        self.recorder.as_mut()?.declared_fields.insert(*at, fields);
        span
    }

    /// The fields the declaration of `def` writes, with where each name is,
    /// if it is declared as an object type written out, as `type Rect = {
    /// width: Int }` is.
    fn written_fields(&self, def: &crate::TypeDef) -> Option<Vec<(Arc<str>, Span)>> {
        let DeclId::At(at, _) = def.id() else {
            return None;
        };
        let root = self.try_root(at.file)?;
        let decl = root
            .covering_element(at.range)
            .parent()?
            .ancestors()
            .find_map(|node| match gcsl2_syntax::ast::Stmt::cast(node)? {
                gcsl2_syntax::ast::Stmt::TypeDecl(decl) => Some(decl),
                _ => None,
            })?;
        let gcsl2_syntax::ast::TypeExpr::Object(object) = decl.ty()? else {
            return None;
        };
        Some(
            object
                .fields()
                .filter_map(|field| {
                    let name = field.name()?;
                    let span = Span::new(at.file, name.syntax().text_range());
                    Some((name.text()?.into(), span))
                })
                .collect(),
        )
    }

    /// What is known about each field the declaration of the type binding
    /// `id` names writes, if it is a type declared as an object type
    /// written out.
    fn written_field_facts(&self, id: BindingId, texts: &mut Texts) -> Vec<SymbolFact> {
        let Some(TypeBinding::Decl(def)) = &self.scopes.bindings[id.0].ty_binding else {
            return Vec::new();
        };
        if matches!(def.kind, DefKind::Trait | DefKind::Enum { .. }) {
            return Vec::new();
        }
        let Some(fields) = self.written_fields(def) else {
            return Vec::new();
        };
        // A generic type's fields, with its parameters as they are.
        let params = def.params.iter().map(|var| Ty::Var(var.clone())).collect();
        let ty = Ty::Named(Arc::new(crate::NamedTy::new(def.clone(), params)));
        fields
            .into_iter()
            .map(|(name, span)| {
                let field_ty = ty.field(&name);
                SymbolFact {
                    key: SymbolKey::At {
                        span: SpanKey::of(span),
                        name: name.clone(),
                    },
                    name,
                    role: Role::Field,
                    declared: vec![span],
                    type_definition: field_ty.as_ref().and_then(type_definition),
                    signature: match &field_ty {
                        Some(Ty::Function(function)) => {
                            Some(Box::new(texts.signature(function, None)))
                        }
                        _ => None,
                    },
                    ty: field_ty.as_ref().map(|ty| texts.text(ty)),
                    definition: None,
                    head: None,
                    owned: true,
                }
            })
            .collect()
    }

    /// Resolve imports that no read looked up. A program releases unit
    /// scopes before it assembles most facts, so capture these targets
    /// while those scopes are still available.
    pub(crate) fn record_import_targets(&mut self) {
        let Some(mut recorder) = self.recorder.take() else {
            return;
        };
        let definitions = &mut recorder.definitions;
        for (id, _, _, owner) in &recorder.bindings {
            if definitions.contains_key(id) {
                continue;
            }
            match self.imported.get(id).cloned() {
                Some(crate::module::Imported::Name(unit, name)) => {
                    // An unused import or re-export may never record a
                    // read of the field. Use its declaration key, which
                    // resolves only if checking actually binds that field.
                    if let Some(target) = self.unit_name(unit, &name, false) {
                        let target = match target {
                            crate::module::UnitName::Bound(id) => Target::Binding(id),
                            crate::module::UnitName::Pending { name, span } => {
                                Target::Key(SymbolKey::At {
                                    span: SpanKey::of(span),
                                    name,
                                })
                            }
                        };
                        definitions.insert(*id, target);
                    }
                }
                Some(crate::module::Imported::Unit(unit)) => {
                    if let Some(fact) = self.directory_fact(unit) {
                        definitions.insert(*id, Target::Key(fact.key.clone()));
                        recorder
                            .keyed
                            .entry(fact.key.clone())
                            .or_insert((fact, *owner));
                    }
                }
                _ => {}
            }
        }
        self.recorder = Some(recorder);
    }

    /// Finish the facts of a computation. A definition answer keeps only
    /// what was recorded while checking its own group.
    pub(crate) fn finish_facts(&mut self, computation: Computation<'_>) -> Option<Facts> {
        if !matches!(computation, Computation::Program) {
            self.record_import_targets();
        }
        let recorder = *self.recorder.take()?;
        let keep = |owner: &Within| match computation {
            Computation::Declarations | Computation::Program => true,
            Computation::Definitions(only) => owner.is_some_and(|owner| only.contains(&owner)),
        };
        // Reuse the strings already displayed for completions. The
        // declarations have settled since those were recorded, so
        // discard cached type identities before consulting them again.
        let mut texts = recorder.texts;
        texts.shared.clear();
        // The types first, letting each go as it is shown: what they hold,
        // which would otherwise be freed already, is not kept while the
        // rest is made.
        let mut types: Vec<(SpanKey, TypeText)> = recorder
            .types
            .into_iter()
            .filter(|(_, (_, owner))| keep(owner))
            .map(|(span, (ty, _))| {
                let text = match ty {
                    RecordedType::Later(ty) => texts.text(&ty),
                    RecordedType::Shown(text) => text,
                };
                (SpanKey::of(span), text)
            })
            .collect();
        types.sort_unstable_by_key(|(span, _)| *span);
        // What the types shown hold is let go too.
        texts.shared.clear();
        // Calls of one callable share its signature, shown once: what is
        // called is held until all are shown, so no two are at one place.
        let mut signatures: HashMap<*const FnTy, Arc<Signature>> = HashMap::new();
        let mut choices = HashMap::new();
        let mut shown = |function: &Arc<FnTy>, texts: &mut Texts| {
            signatures
                .entry(Arc::as_ptr(function))
                .or_insert_with(|| Arc::new(texts.signature(function, None)))
                .clone()
        };
        let mut records: Vec<(Span, CallRecord)> = recorder
            .calls
            .into_iter()
            .filter(|(_, (_, owner))| keep(owner))
            .map(|(span, (record, _))| (span, record))
            .collect();
        let mut calls: Vec<(SpanKey, CallFact)> = records
            .iter_mut()
            .map(|(span, record)| {
                let signature = if record.undecided.is_empty() {
                    shown(&record.function, &mut texts)
                } else {
                    Arc::new(texts.lambda_signature(&record.function, &record.undecided))
                };
                let call = CallFact {
                    span: *span,
                    callee: record.callee,
                    inside: record.inside,
                    signature,
                    // Use the written parameter, not a type variable
                    // instantiated from the value the user just typed.
                    strings: choices
                        .entry(Arc::as_ptr(&record.function))
                        .or_insert_with(|| texts.string_arguments(&record.function))
                        .clone(),
                    instantiated: record
                        .instantiated
                        .as_ref()
                        .map(|function| shown(function, &mut texts)),
                    arguments: std::mem::take(&mut record.arguments),
                };
                (SpanKey::of(*span), call)
            })
            .collect();
        calls.sort_unstable_by_key(|(span, _)| *span);
        drop(records);
        let mut symbols: BTreeMap<SymbolKey, SymbolFact> = BTreeMap::new();
        let mut enum_families = Vec::new();
        let mut occurrences: BTreeMap<SpanKey, OccurrenceFact> = BTreeMap::new();
        let mut hints: BTreeMap<SpanKey, HintFact> = BTreeMap::new();
        let mut definitions: HashMap<BindingId, Target> = recorder.definitions;
        // A binding made again, as one in a body checked again is, has the
        // same key: the last made is what checking settled on.
        for (id, role, hint, owner) in &recorder.bindings {
            if !keep(owner) {
                continue;
            }
            let fact = self.binding_fact(
                *id,
                *role,
                true,
                &recorder.defaults,
                &mut definitions,
                &mut texts,
            );
            let binding = &self.scopes.bindings[id.0];
            if fact.role == Role::EnumMember
                && let Some(TypeBinding::Decl(member)) = &binding.ty_binding
                && let Some(family) = member.family().and_then(|def| decl_key(def))
            {
                enum_families.push((fact.key.clone(), family));
            }
            if self.declares_name(binding.name_span, &binding.name) {
                occurrences.insert(
                    SpanKey::of(binding.name_span),
                    OccurrenceFact {
                        span: binding.name_span,
                        symbol: fact.key.clone(),
                        access: Access::Declaration,
                    },
                );
            }
            if *hint
                && binding.written.is_none()
                && !binding.name_span.range.is_empty()
                && let Some(ty) = fact.ty.clone()
            {
                let at = Span::new(
                    binding.name_span.file,
                    gcsl2_diagnostics::TextRange::empty(binding.name_span.range.end()),
                );
                let kind = if fact.role == Role::Parameter {
                    HintKind::Parameter
                } else {
                    HintKind::Binding
                };
                hints.insert(SpanKey::of(at), HintFact { at, kind, ty });
            }
            symbols.insert(fact.key.clone(), fact);
            for field in self.written_field_facts(*id, &mut texts) {
                let span = field.declared[0];
                occurrences.insert(
                    SpanKey::of(span),
                    OccurrenceFact {
                        span,
                        symbol: field.key.clone(),
                        access: Access::Declaration,
                    },
                );
                symbols.insert(field.key.clone(), field);
            }
        }
        for (span, (target, access, owner)) in &recorder.occurrences {
            if !keep(owner) {
                continue;
            }
            let key = match target {
                // Most names read are of a symbol known already: what is
                // known of it is worked out once.
                Target::Binding(id) => {
                    let key = self.binding_key(*id);
                    if !symbols.contains_key(&key) {
                        let fact = self.binding_fact(
                            *id,
                            None,
                            false,
                            &recorder.defaults,
                            &mut definitions,
                            &mut texts,
                        );
                        symbols.insert(key.clone(), fact);
                    }
                    key
                }
                Target::Key(key) => key.clone(),
            };
            occurrences.insert(
                SpanKey::of(*span),
                OccurrenceFact {
                    span: *span,
                    symbol: key,
                    access: *access,
                },
            );
        }
        // A field named where it could have been written in several places
        // names the first where nothing else is named, first in the order
        // the program's files were found, and the others besides.
        let mut more: Vec<OccurrenceFact> = Vec::new();
        for (span, (origins, access, owner)) in &recorder.fields {
            if !keep(owner) {
                continue;
            }
            let at = SpanKey::of(*span);
            let primary = match occurrences.get(&at) {
                Some(occurrence) => occurrence.symbol.clone(),
                None => {
                    let first = origins
                        .iter()
                        .min_by(|a, b| {
                            let place = |file| self.modules.place(file);
                            a.ordered_by(place).cmp(&b.ordered_by(place))
                        })
                        .expect("a field noted has an origin")
                        .clone();
                    occurrences.insert(
                        at,
                        OccurrenceFact {
                            span: *span,
                            symbol: first.clone(),
                            access: *access,
                        },
                    );
                    first
                }
            };
            more.extend(
                origins
                    .iter()
                    .filter(|origin| **origin != primary)
                    .map(|origin| OccurrenceFact {
                        span: *span,
                        symbol: origin.clone(),
                        access: *access,
                    }),
            );
        }
        more.sort_by(|a, b| {
            (SpanKey::of(a.span), &a.symbol).cmp(&(SpanKey::of(b.span), &b.symbol))
        });
        let mut links: Vec<(SymbolKey, SymbolKey)> = recorder
            .links
            .iter()
            .filter(|(.., owner)| keep(owner))
            .map(|(a, b, _)| (a.clone(), b.clone()))
            .collect();
        links.sort();
        links.dedup();
        let mut cold: Vec<ColdFact> = recorder
            .cold
            .iter()
            .filter(|(_, owner)| keep(owner))
            .map(|(fact, _)| fact.clone())
            .collect();
        cold.sort_by(|a, b| {
            (&a.field, SpanKey::of(a.span), a.kind).cmp(&(&b.field, SpanKey::of(b.span), b.kind))
        });
        cold.dedup();
        // Each definition this computation checked, which it knows best: one
        // checked again is a binding made again, and the last made wins.
        let mut checked: Vec<(&BindingId, &Within)> = recorder
            .defaults
            .iter()
            .map(|(id, (_, owner))| (id, owner))
            .collect();
        checked.sort_by_key(|(id, _)| id.0);
        for (id, owner) in checked {
            if keep(owner) {
                let fact = self.binding_fact(
                    *id,
                    None,
                    true,
                    &recorder.defaults,
                    &mut definitions,
                    &mut texts,
                );
                symbols.insert(fact.key.clone(), fact);
            }
        }
        for (key, (fact, owner)) in recorder.keyed {
            if keep(&owner) {
                symbols.entry(key).or_insert(fact);
            }
        }
        for (key, span, owner) in &recorder.places {
            if !keep(owner) {
                continue;
            }
            if let Some(fact) = symbols.get_mut(key)
                && !fact.declared.contains(span)
            {
                fact.declared.push(*span);
            }
        }
        for fact in symbols.values_mut() {
            fact.declared.sort_by_key(|span| SpanKey::of(*span));
        }
        // What each scope declared: a scope opened again, as a body checked
        // again is, has the same place, and the last opened is what
        // checking settled on.
        let made: Fast<BindingId, ()> = recorder
            .bindings
            .iter()
            .filter(|(.., owner)| keep(owner))
            .map(|(id, ..)| (*id, ()))
            .collect();
        let mut name_of = |id: BindingId, symbols: &mut BTreeMap<SymbolKey, SymbolFact>| {
            let key = self.binding_key(id);
            // A name declared again, as a definition is where it is
            // written, is of a binding another computation may have made,
            // which knows it best.
            if !made.contains_key(&id) && !symbols.contains_key(&key) {
                let fact = self.binding_fact(
                    id,
                    None,
                    false,
                    &recorder.defaults,
                    &mut definitions,
                    &mut texts,
                );
                symbols.insert(key.clone(), fact);
            }
            key
        };
        // Each name once, by its binding, where it can be used from first,
        // in the order first declared.
        let once = |names: &mut dyn Iterator<Item = (&NamedHere, Option<FileId>)>| {
            let mut seen: Fast<BindingId, usize> = Fast::default();
            let mut kept: Vec<(NamedHere, Option<FileId>)> = Vec::new();
            for ((name, id, from), private) in names {
                match seen.get(id) {
                    Some(&index) => kept[index].0.2 = kept[index].0.2.min(*from),
                    None => {
                        seen.insert(*id, kept.len());
                        kept.push(((name.clone(), *id, *from), private));
                    }
                }
            }
            kept
        };
        let mut last: Fast<Span, usize> = Fast::default();
        for (index, (span, _, _, owner)) in recorder.scopes.iter().enumerate() {
            if keep(owner) {
                last.insert(*span, index);
            }
        }
        let mut last: Vec<usize> = last.into_values().collect();
        last.sort_unstable();
        let mut this: Fast<u32, Option<SymbolKey>> = recorder
            .this
            .into_iter()
            .filter(|(.., owner)| keep(owner))
            .map(|(index, key, _)| (index, key))
            .collect();
        let mut found: Vec<ScopeFact> = Vec::with_capacity(last.len() + 3);
        for index in last {
            let (span, _, names, _) = &recorder.scopes[index];
            let names = once(&mut names.iter().map(|named| (named, None)))
                .into_iter()
                .map(|((name, id, from), private)| ScopeName {
                    name,
                    symbol: name_of(id, &mut symbols),
                    from,
                    private,
                })
                .collect();
            found.push(ScopeFact {
                at: ScopeAt::Block(*span),
                names,
                this: this.remove(&u32::try_from(index).expect("fewer than 2 ** 32 scopes")),
            });
        }
        let mut outer: HashMap<ScopeAt, Vec<(&NamedHere, Option<FileId>)>> = HashMap::new();
        for (at, named, private, owner) in &recorder.outer {
            if keep(owner) {
                outer.entry(*at).or_default().push((named, *private));
            }
        }
        for (at, names) in outer {
            let names = once(&mut names.into_iter())
                .into_iter()
                .map(|((name, id, from), private)| ScopeName {
                    name,
                    symbol: name_of(id, &mut symbols),
                    from,
                    private,
                })
                .collect();
            found.push(ScopeFact {
                at,
                names,
                this: None,
            });
        }
        found.sort_by_key(|scope| scope_order(scope.at));
        let scopes = found;
        let mut receivers: Vec<ReceiverFact> = recorder
            .receivers
            .into_iter()
            .filter(|(_, (.., owner))| keep(owner))
            .map(|(span, (receiver, of_type, _))| ReceiverFact {
                span,
                of_type,
                receiver,
            })
            .collect();
        receivers.sort_unstable_by_key(|receiver| SpanKey::of(receiver.span));
        let mut expected: Vec<ExpectedFact> = recorder
            .expected
            .into_iter()
            .filter(|(_, (_, owner))| keep(owner))
            .map(|(block, (fields, _))| ExpectedFact { block, fields })
            .collect();
        expected.sort_unstable_by_key(|fact| SpanKey::of(fact.block));
        let mut cases: Vec<CasesFact> = recorder
            .cases
            .into_iter()
            .filter(|(_, (_, owner))| keep(owner))
            .map(|(_, (fact, _))| fact)
            .collect();
        cases.sort_unstable_by_key(|fact| SpanKey::of(fact.at));
        for (at, (ty, owner)) in &recorder.results {
            if keep(owner) {
                hints.insert(
                    SpanKey::of(*at),
                    HintFact {
                        at: *at,
                        kind: HintKind::Result,
                        ty: texts.text(ty),
                    },
                );
            }
        }
        // Add declarations while the ordered maps still exist, before
        // turning their values into the two sorted columns.
        let (units, impls) = match computation {
            Computation::Declarations => self.declared_facts(&mut symbols, &mut occurrences),
            _ => Default::default(),
        };
        let mut kinds: Vec<_> = recorder
            .kinds
            .into_iter()
            .filter(|(_, owner)| keep(owner))
            .map(|(usage, _)| usage)
            .collect();
        kinds.sort_unstable_by_key(|usage| SpanKey::of(usage.name));
        kinds.dedup();
        let mut evaluations: Vec<_> = recorder
            .evaluations
            .into_values()
            .filter(|(_, owner)| keep(owner))
            .map(|(fact, _)| fact)
            .collect();
        evaluations.sort_unstable_by_key(|fact| SpanKey::of(fact.span));
        Some(Facts {
            kinds,
            evaluations,
            occurrences: occurrences.into_values().collect(),
            more,
            links,
            cold,
            symbols: symbols.into_values().collect(),
            enum_families,
            types: types
                .into_iter()
                .map(|(span, text)| (span.span(), text))
                .collect(),
            hints: hints.into_values().collect(),
            impls,
            calls: calls.into_iter().map(|(_, call)| call).collect(),
            scopes,
            units,
            receivers,
            expected,
            cases,
        })
    }

    /// What is known about directory `unit`, if it is one with a file: it
    /// is declared at the start of its first file, which is its marker
    /// file if it has one, and is named as diagnostics name it.
    fn directory_fact(&self, unit: crate::module::UnitId) -> Option<SymbolFact> {
        let unit = self.modules.unit(unit);
        let file = unit.files.first().filter(|_| unit.directory)?.file;
        let at = Span::new(file, gcsl2_diagnostics::TextRange::default());
        let name: Arc<str> = unit.name.as_str().into();
        Some(SymbolFact {
            key: SymbolKey::At {
                span: SpanKey::of(at),
                name: name.clone(),
            },
            name,
            role: Role::Directory,
            declared: vec![at],
            ty: None,
            signature: None,
            type_definition: None,
            definition: None,
            head: None,
            owned: true,
        })
    }

    /// The key of binding `id`.
    pub(crate) fn binding_key(&self, id: BindingId) -> SymbolKey {
        let binding = &self.scopes.bindings[id.0];
        if binding.name_span.range.is_empty() {
            SymbolKey::BuiltIn(binding.name.clone())
        } else {
            SymbolKey::At {
                span: SpanKey::of(binding.name_span),
                name: binding.name.clone(),
            }
        }
    }

    /// What is known about binding `id`, which `role` says what it is if
    /// where it was made said more than it does, and which this
    /// computation declared or checked if `owned` is set: only one that
    /// did gives its type, its signature and its type's declaration.
    fn binding_fact(
        &self,
        id: BindingId,
        role: Option<Role>,
        owned: bool,
        defaults: &Defaults,
        definitions: &mut HashMap<BindingId, Target>,
        texts: &mut Texts,
    ) -> SymbolFact {
        let binding = &self.scopes.bindings[id.0];
        let key = self.binding_key(id);
        let role = role.unwrap_or_else(|| self.binding_role(id));
        // Its type, and what follows from it, is for the computation that
        // declared or checked it to give, which knows it best: one that
        // only reads it gives only which symbol it is.
        let ty = match &binding.ty_binding {
            _ if !owned => None,
            Some(TypeBinding::Decl(def)) => Some(Ty::Named(Arc::new(crate::NamedTy::new(
                def.clone(),
                Vec::new(),
            )))),
            Some(TypeBinding::Plain(ty)) => Some(ty.clone()),
            Some(
                TypeBinding::List
                | TypeBinding::Type
                | TypeBinding::Thunk
                | TypeBinding::StaticParameter,
            ) => None,
            None => match &binding.written {
                Some((written, _)) => Some(written.clone()),
                None if binding.declared == Ty::Error => self.failed_signature(binding.def),
                None => Some(binding.declared.clone()),
            },
        };
        // Reading a property gives a Property<P>. Its declaration's
        // parameters still have a signature for uses in `#[…]`.
        let mut signature_of = |function: &FnTy| {
            Box::new(texts.signature(function, defaults.get(&id).map(|(defaults, _)| defaults)))
        };
        let signature = match &ty {
            Some(Ty::Function(function)) if binding.ty_binding.is_none() => {
                Some(signature_of(function))
            }
            _ if owned && role == Role::Property => binding
                .def
                .and_then(|id| self.defs[id.0].checked_type())
                .as_deref()
                .map(signature_of),
            _ => None,
        };
        let definition = match definitions.get(&id) {
            Some(Target::Binding(target)) => Some(self.binding_key(*target)),
            Some(Target::Key(key)) => Some(key.clone()),
            None => None,
        };
        SymbolFact {
            name: binding.name.clone(),
            role,
            declared: if binding.name_span.range.is_empty() {
                Vec::new()
            } else {
                vec![binding.name_span]
            },
            type_definition: match &binding.ty_binding {
                Some(_) => None,
                None => ty.as_ref().and_then(type_definition),
            },
            ty: ty.as_ref().map(|ty| texts.text(ty)),
            signature,
            definition,
            head: binding
                .def
                .filter(|_| owned)
                .and_then(|def| self.definition_head(def)),
            owned,
            key,
        }
    }

    fn definition_head(&self, id: DefId) -> Option<Arc<DefinitionHead>> {
        let def = &self.defs[id.0];
        if !def.is_kinded()
            && !self
                .files
                .get(&def.file())
                .is_some_and(gcsl2_syntax::Parse::has_properties)
        {
            return None;
        }
        let syntax = self.def_syntax(id);
        let place = |node: &gcsl2_syntax::SyntaxNode| Span::new(def.file(), node.text_range());
        let kind = syntax
            .as_kinded()
            .and_then(|d| d.kind())
            .map(|head| place(head.syntax()));
        let properties: Vec<_> = syntax
            .properties()
            .map(|property| place(property.syntax()))
            .collect();
        let repeated = syntax
            .as_property()
            .is_some_and(|decl| decl.repeated_token().is_some());
        (kind.is_some() || !properties.is_empty() || repeated).then(|| {
            Arc::new(DefinitionHead {
                kind,
                properties,
                repeated,
            })
        })
    }

    /// The type of definition `def`, if it is one that is wrong and whose
    /// signature is known. A unit's block makes such a definition a field
    /// of its object that is wrong, and its binding's type an error: but it
    /// has the type its answer would give it, and a tool shows that,
    /// whether the definition was answered or, as one in a cycle is,
    /// checked in place.
    fn failed_signature(&self, def: Option<DefId>) -> Option<Ty> {
        match &self.defs[def?.0].state {
            crate::function::DefState::Failed { ty: Some(ty) } => Some(Ty::Function(ty.clone())),
            _ => None,
        }
    }

    /// What binding `id` is, from what it holds.
    fn binding_role(&self, id: BindingId) -> Role {
        let binding = &self.scopes.bindings[id.0];
        if let Some(imported) = self.imported.get(&id) {
            return match imported {
                crate::module::Imported::Unit(_) => Role::ImportedModule,
                crate::module::Imported::Name(..) | crate::module::Imported::Nothing(_) => {
                    Role::ImportedName
                }
            };
        }
        match &binding.ty_binding {
            Some(TypeBinding::Decl(def)) => {
                return match def.kind {
                    DefKind::Alias | DefKind::Distinct | DefKind::Extern => Role::Type,
                    DefKind::Enum { .. } => Role::Enum,
                    DefKind::Trait => Role::Trait,
                    DefKind::Member { .. } => Role::EnumMember,
                };
            }
            Some(TypeBinding::Plain(Ty::Var(_))) => return Role::TypeParameter,
            Some(_) if binding.name_span.range.is_empty() => return Role::BuiltIn,
            // A runtime type, declared with `extern "builtin" type`.
            Some(TypeBinding::Plain(Ty::Bytes)) => return Role::Type,
            Some(_) => return Role::TypeParameter,
            None => {}
        }
        if let Some(def) = binding.def {
            return match &self.defs[def.0].owner {
                None if self.defs[def.0].form == crate::function::DefForm::Kind => Role::Kind,
                None if self.defs[def.0].form == crate::function::DefForm::Property => {
                    Role::Property
                }
                None => Role::Function,
                Some(Owner::Impl {
                    is_static: true, ..
                }) => Role::StaticFunction,
                Some(_) => Role::Method,
            };
        }
        if binding.local {
            Role::Local
        } else {
            Role::Field
        }
    }

    /// Record trait members without bodies and directory symbols, and
    /// collect the facts for the program's units and `impl`s.
    fn declared_facts(
        &self,
        symbols: &mut BTreeMap<SymbolKey, SymbolFact>,
        occurrences: &mut BTreeMap<SpanKey, OccurrenceFact>,
    ) -> (Vec<UnitFact>, Vec<ImplFact>) {
        for id in &self.trait_order {
            let Some(info) = self.traits.get(id) else {
                continue;
            };
            for member in &info.members {
                if member.default.is_none() {
                    let fact = self.trait_member_fact(member);
                    occurrences.insert(
                        SpanKey::of(member.span),
                        OccurrenceFact {
                            span: member.span,
                            symbol: fact.key.clone(),
                            access: Access::Declaration,
                        },
                    );
                    symbols.entry(fact.key.clone()).or_insert(fact);
                }
            }
        }
        // The units, and what each file of them sees besides its own.
        let number = |unit: crate::module::UnitId| u32::try_from(unit.index()).expect("few units");
        let mut targets: HashMap<FileId, Vec<(Span, u32)>> = HashMap::new();
        for (path, unit) in self.modules.targets() {
            targets
                .entry(path.file)
                .or_default()
                .push((path, number(unit)));
        }
        let mut units = Vec::new();
        for (id, unit) in self.modules.units() {
            let mut imports = Vec::new();
            let mut preludes = Vec::new();
            let mut unattached = Vec::new();
            for file in &unit.files {
                UnattachedProperty::collect(file.file, &file.parse, &mut unattached);
                if let Some(units) = self.file_imports.get(&file.file) {
                    let mut units: Vec<u32> = units.iter().map(|unit| number(*unit)).collect();
                    units.sort_unstable();
                    imports.push((file.file, units));
                }
                if let Some(prelude) = self.file_preludes.get(&file.file) {
                    preludes.push((file.file, number(*prelude)));
                }
            }
            let directory = self.directory_fact(id).map(|fact| {
                let key = fact.key.clone();
                symbols.entry(key.clone()).or_insert(fact);
                key
            });
            let mut paths: Vec<(Span, u32)> = unit
                .files
                .iter()
                .flat_map(|file| targets.remove(&file.file).unwrap_or_default())
                .collect();
            paths.sort_by_key(|(path, _)| SpanKey::of(*path));
            units.push(UnitFact {
                id: number(id),
                name: unit.name.as_str().into(),
                is_directory: unit.directory,
                targets: paths,
                files: unit.files.iter().map(|file| file.file).collect(),
                parent: unit.parent.map(number),
                imports,
                preludes,
                directory,
                unattached,
            });
        }
        // In `import item as value from lib`, only `value` binds a
        // name. The other two spellings read declarations. Resolve them
        // once, using the same path targets as completion, including
        // imports inside bodies that have not been checked yet.
        for (path, target) in self.modules.targets() {
            // A bare `import lib` already declares `lib` at this span.
            // A longer path like `lib/tools` is not itself a local name.
            if occurrences.contains_key(&SpanKey::of(path)) {
                continue;
            }
            let Some(import) = self.import_at(path) else {
                continue;
            };
            let mut read = |span: Span, symbol: SymbolKey| {
                occurrences
                    .entry(SpanKey::of(span))
                    .or_insert(OccurrenceFact {
                        span,
                        symbol,
                        access: Access::Read,
                    });
            };
            if let Some(directory) = &units[target.index()].directory {
                read(path, directory.clone());
            }
            for item in import.items() {
                if item.alias().is_none() || item.kind().is_some() || item.members().is_some() {
                    continue;
                }
                if let Some(source) = item.name()
                    && let Some(name) = source.text()
                    && let Some(symbol) = self.shared_name(target, &name)
                {
                    read(Span::new(path.file, source.syntax().text_range()), symbol);
                }
            }
        }
        let mut impls = Vec::with_capacity(self.impls.len());
        for info in self.impls.iter() {
            let implements = info.trait_def.as_ref().and_then(|def| decl_key(def));
            let members = info
                .trait_def
                .as_ref()
                .and_then(|def| self.traits.get(def.id()));
            let methods = info
                .methods
                .iter()
                .map(|method| {
                    let def = method.source;
                    let key = self.binding_key(self.defs[def.0].binding());
                    let member = members.and_then(|info| {
                        let member = info
                            .members
                            .iter()
                            .find(|member| member.name == method.name)?;
                        Some(SymbolKey::At {
                            span: SpanKey::of(member.span),
                            name: member.name.clone(),
                        })
                    });
                    (key, member)
                })
                .collect();
            impls.push(ImplFact {
                span: info.span,
                ty: type_definition(&info.ty),
                implements,
                methods,
            });
        }
        (units, impls)
    }

    fn import_at(&self, path: Span) -> Option<gcsl2_syntax::ast::Import> {
        let root = self.try_root(path.file)?;
        if !root.text_range().contains_range(path.range) {
            return None;
        }
        root.covering_element(path.range)
            .parent()?
            .ancestors()
            .find_map(gcsl2_syntax::ast::Import::cast)
    }

    /// Stop at the first written name, including a re-export's alias.
    /// Only `export *` forwards the name without declaring it. Its public
    /// entry points to the path, so follow that path, bounding cycles.
    fn shared_name(&self, mut unit: crate::module::UnitId, name: &str) -> Option<SymbolKey> {
        for _ in 0..self.units.len() {
            let (name, &span) = self.units[unit.index()].public.get_key_value(name)?;
            if let Some(next) = self.modules.target(span)
                && self.import_at(span)?.star().is_some()
            {
                unit = next;
                continue;
            }
            return Some(SymbolKey::At {
                span: SpanKey::of(span),
                name: name.clone(),
            });
        }
        None
    }
}

impl Checker<'_> {
    /// Whether `span`, where binding `name` is declared, is its name as
    /// written, or the last name of a dotted one, and so where a tool
    /// shows it declared: a type parameter of an `impl`, and `This`, are
    /// declared at the whole `impl` or at their trait's name.
    fn declares_name(&self, span: Span, name: &str) -> bool {
        if span.range.is_empty() {
            return false;
        }
        let Some(root) = self.try_root(span.file) else {
            return false;
        };
        if span.range.end() > root.text_range().end() {
            return false;
        }
        // Only the element that covers it, not the whole file's text.
        let element = root.covering_element(span.range);
        if element.text_range() != span.range {
            return false;
        }
        let node_text;
        let written = match (element.as_token(), element.as_node()) {
            (Some(token), _) => token.text(),
            (_, Some(node)) => {
                node_text = node.text().to_string();
                &node_text
            }
            _ => return false,
        };
        let written = written.trim_matches('`');
        name == written
            || name
                .strip_suffix(written)
                .is_some_and(|head| head.ends_with(['.', '@']) || head.ends_with("::"))
    }
}

/// `names`, each symbol once, where it can be used from first, in the
/// order each was first named: a symbol named twice in one scope, as a
/// definition is where its block begins and again where it is written, or
/// by two computations, is named once.
pub fn once_each(names: Vec<ScopeName>) -> Vec<ScopeName> {
    let mut seen: HashMap<SymbolKey, usize> = HashMap::with_capacity(names.len());
    let mut kept: Vec<ScopeName> = Vec::with_capacity(names.len());
    for name in names {
        match seen.get(&name.symbol) {
            Some(&index) => {
                let earlier = &mut kept[index];
                earlier.from = earlier.from.min(name.from);
            }
            None => {
                seen.insert(name.symbol.clone(), kept.len());
                kept.push(name);
            }
        }
    }
    kept
}

/// Where a scope `at` is in the order of [`Facts::scopes`].
pub fn scope_order(at: ScopeAt) -> (u8, u32, Option<SpanKey>) {
    match at {
        ScopeAt::BuiltIn => (0, 0, None),
        ScopeAt::Prelude => (1, 0, None),
        ScopeAt::Unit(unit) => (2, unit, None),
        ScopeAt::Block(span) => (3, 0, Some(SpanKey::of(span))),
    }
}

/// The places reached by any of `names`. A union of closed records can
/// list them row by row, without visiting every row for every name. The
/// names come from the operational type or a set of literal keys, but
/// each origin belongs to the original type, even after narrowing.
fn computed_key_fields<'a>(ty: &Ty, names: impl Iterator<Item = &'a str>) -> Vec<SymbolKey> {
    if matches!(ty, Ty::Object(_)) {
        return names.flat_map(|name| ty.field_origins(name)).collect();
    }
    // Ask only once for each name shared across many members. For
    // narrow key sets keep using direct field lookups on wide records.
    let wanted: std::collections::BTreeSet<_> = names.collect();
    let list_row = |row: &Ty| match row {
        Ty::Object(object) => {
            object.spreads().is_empty()
                && object
                    .origins()
                    .is_none_or(|origins| origins.len() <= wanted.len())
        }
        _ => false,
    };
    if let Ty::Union(rows) = ty
        && rows.iter().all(list_row)
    {
        let mut seen = std::collections::HashSet::new();
        let mut fields = Vec::new();
        for row in rows.iter() {
            let Ty::Object(object) = row else {
                unreachable!()
            };
            let Some(origins) = object.origins() else {
                continue;
            };
            for (name, _) in origins.iter() {
                // Like field_origins, use the first listing on duplicates.
                if wanted.contains(name.as_ref())
                    && let Some(places) = object.field_origins(name)
                {
                    fields.extend(places.iter().filter(|place| seen.insert(*place)).cloned());
                }
            }
        }
        return fields;
    }
    wanted
        .into_iter()
        .flat_map(|name| ty.field_origins(name))
        .collect()
}

#[test]
fn computed_key_origins_match_individual_lookups() {
    use crate::ty::ObjectTy;
    let row = |fields: &[(&str, &str)]| {
        let origins = fields
            .iter()
            .map(|&(name, place)| {
                (
                    Arc::from(name),
                    Arc::from([SymbolKey::BuiltIn(place.into())]),
                )
            })
            .collect();
        let fields = fields
            .iter()
            .map(|(name, _)| (Arc::from(*name), Ty::Int))
            .collect();
        Ty::Object(Arc::new(ObjectTy::new(fields).with_origins(Some(origins))))
    };
    let left = row(&[("a", "first"), ("a", "shadowed"), ("b", "shared")]);
    let right = row(&[("b", "shared"), ("c", "last")]);
    let open = Ty::Object(Arc::new(ObjectTy::spreading(
        vec![right.clone()],
        Vec::new(),
    )));
    for other in [right, open] {
        let ty = Ty::Union(Arc::from([left.clone(), other]));
        for names in [&["b", "c"][..], &["a", "b", "b", "c", "missing"]] {
            let mut expected: Vec<_> = names
                .iter()
                .flat_map(|name| ty.field_origins(name))
                .collect();
            expected.sort();
            expected.dedup();
            let mut found = computed_key_fields(&ty, names.iter().copied());
            found.sort();
            assert_eq!(found, expected);
        }
    }
}

/// The declarations a walk of a type has unfolded on its way, on each side,
/// so that a type that refers to itself is unfolded once on each path.
#[derive(Default)]
struct Unfolded {
    value: Vec<DeclId>,
    expected: Vec<DeclId>,
    complete: std::collections::HashSet<Visit>,
    cutoffs: usize,
}

/// Repeated visits to a parameterless declaration contribute the same
/// set of places. The checker owns the declarations for the whole walk.
/// A generic's arguments and an implicit member's fields belong to the
/// use, so a declaration alone cannot stand for them.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Visit {
    Origins(*const crate::TypeDef),
    Fitted(AliasPair),
    Expected(crate::ty::Branch, *const crate::TypeDef),
    ExpectedList(*const Ty, *const crate::TypeDef),
}

impl Visit {
    /// The input value and its declarations own these branches for the
    /// whole walk. Only the expected side can be a temporary lookup
    /// result, so key that side by the declaration alone.
    fn expected(value: &Ty, expected: &Ty) -> Option<Self> {
        let target = expected.fixed_alias()?;
        match value {
            Ty::List(item) => Some(Self::ExpectedList(Arc::as_ptr(item), target)),
            _ => Some(Self::Expected(crate::ty::Branch::of(value)?, target)),
        }
    }
}

impl Unfolded {
    fn visit(&mut self, key: Option<Visit>, descend: impl FnOnce(&mut Self)) {
        let Some(key) = key else { return descend(self) };
        if self.complete.contains(&key) {
            return;
        }
        let before = self.cutoffs;
        descend(self);
        // Hitting a declaration already on this path can hide places
        // that a different path to the same type would reach.
        if self.cutoffs == before {
            self.complete.insert(key);
        }
    }
}

/// Puts in `links` each pair of fields that are one because a value of
/// type `value` was given the type `expected`: each field of the value's
/// objects and the field of the same name of the objects of the type it
/// fits, in objects, lists and tuples inside them too. Puts in
/// `forgotten` each field of a value given `Any`.
fn fitted(
    value: &Ty,
    expected: &Ty,
    links: &mut Vec<(SymbolKey, SymbolKey)>,
    forgotten: &mut Vec<SymbolKey>,
    unfolded: &mut Unfolded,
) {
    // Only a value that can contain fields can contribute a link or
    // forget a field. In particular, passing a string literal must not
    // walk every path through the parameter's union of string aliases.
    if !matches!(
        value,
        Ty::Object(_) | Ty::List(_) | Ty::Tuple(_) | Ty::Named(_) | Ty::Union(_) | Ty::Var(_)
    ) {
        return;
    }
    match (value, expected) {
        (_, Ty::Any) => every_origin(value, forgotten, &mut Unfolded::default()),
        (Ty::Named(named), _) => {
            if unfolded.value.contains(named.def.id()) {
                unfolded.cutoffs += 1;
                return;
            }
            let pair = AliasPair::of(value, expected).map(Visit::Fitted);
            unfolded.visit(pair, |unfolded| {
                unfolded.value.push(named.def.id().clone());
                fitted(named.payload(), expected, links, forgotten, unfolded);
                unfolded.value.pop();
            });
        }
        (_, Ty::Named(named)) => {
            if unfolded.expected.contains(named.def.id()) {
                unfolded.cutoffs += 1;
                return;
            }
            unfolded.visit(Visit::expected(value, expected), |unfolded| {
                unfolded.expected.push(named.def.id().clone());
                fitted(value, named.payload(), links, forgotten, unfolded);
                unfolded.expected.pop();
            });
        }
        (Ty::Var(var), _) => {
            if unfolded.value.contains(var.id()) {
                unfolded.cutoffs += 1;
                return;
            }
            unfolded.value.push(var.id().clone());
            fitted(&var.bound(), expected, links, forgotten, unfolded);
            unfolded.value.pop();
        }
        (Ty::Union(members), _) => {
            for member in members.iter() {
                fitted(member, expected, links, forgotten, unfolded);
            }
        }
        (_, Ty::Union(members)) => {
            // The members the value fits, or, if it fits none alone, each.
            let fitting: Vec<&Ty> = members
                .iter()
                .filter(|member| **member != Ty::Any && value.fits_converting(member))
                .collect();
            let fitting = if fitting.is_empty() {
                members.iter().collect()
            } else {
                fitting
            };
            for member in fitting {
                fitted(value, member, links, forgotten, unfolded);
            }
        }
        (Ty::Object(object), Ty::Object(target)) => {
            for (name, field) in object.fields() {
                let Some(target_field) = target.lookup(name) else {
                    continue;
                };
                let mine = value.field_origins(name);
                let theirs = expected.field_origins(name);
                if let (Some(first), Some(their_first)) = (mine.first(), theirs.first()) {
                    links.extend(mine.iter().map(|key| (key.clone(), their_first.clone())));
                    links.extend(theirs.iter().map(|key| (first.clone(), key.clone())));
                }
                fitted(field, &target_field, links, forgotten, unfolded);
            }
        }
        (Ty::List(item), Ty::List(target)) => fitted(item, target, links, forgotten, unfolded),
        (Ty::Tuple(items), Ty::List(target)) => {
            for item in items.iter() {
                fitted(item, target, links, forgotten, unfolded);
            }
        }
        (Ty::Tuple(items), Ty::Tuple(targets)) => {
            for (item, target) in items.iter().zip(targets.iter()) {
                fitted(item, target, links, forgotten, unfolded);
            }
        }
        _ => {}
    }
}

/// Puts in `found` where each field of a value of type `ty` was written,
/// as far as its type says, in objects, lists and tuples inside it too,
/// unfolding each declaration in `unfolded` once on each path.
fn every_origin(ty: &Ty, found: &mut Vec<SymbolKey>, unfolded: &mut Unfolded) {
    match ty {
        Ty::Named(named) => {
            if unfolded.value.contains(named.def.id()) {
                unfolded.cutoffs += 1;
                return;
            }
            unfolded.visit(ty.fixed_alias().map(Visit::Origins), |unfolded| {
                unfolded.value.push(named.def.id().clone());
                every_origin(named.payload(), found, unfolded);
                unfolded.value.pop();
            });
        }
        Ty::Var(var) => {
            if unfolded.value.contains(var.id()) {
                unfolded.cutoffs += 1;
                return;
            }
            unfolded.value.push(var.id().clone());
            every_origin(&var.bound(), found, unfolded);
            unfolded.value.pop();
        }
        Ty::Union(members) | Ty::Tuple(members) => {
            for member in members.iter() {
                every_origin(member, found, unfolded);
            }
        }
        Ty::List(item) => every_origin(item, found, unfolded),
        Ty::Object(object) => {
            for (name, field) in object.fields() {
                if let Some(places) = object.field_origins(name) {
                    found.extend(places.iter().cloned());
                }
                every_origin(field, found, unfolded);
            }
            for spread in object.spreads() {
                every_origin(spread, found, unfolded);
            }
        }
        _ => {}
    }
}

#[test]
fn shared_expected_aliases_link_each_argument_record_separately() {
    use crate::{NamedTy, ObjectTy, TypeDef};
    let row = |origin: &str| {
        let key = SymbolKey::BuiltIn(origin.into());
        let origins = Arc::from([(Arc::from("n"), Arc::from([key]))]);
        Ty::Object(Arc::new(
            ObjectTy::new(vec![("n".into(), Ty::Int)]).with_origins(Some(origins)),
        ))
    };
    for list in [false, true] {
        let item = |name| {
            if list {
                Ty::List(Arc::new(row(name)))
            } else {
                row(name)
            }
        };
        let mut expected = item("target");
        for file in 0..10 {
            let span = Span::new(FileId::from_index(file), Default::default());
            let id = DeclId::At(span, crate::ty::Role::Type);
            let def = Arc::new(TypeDef::new(id, "Choice".into(), vec![], DefKind::Alias));
            def.set_target(expected);
            let alias = || Ty::Named(Arc::new(NamedTy::new(def.clone(), vec![])));
            expected = Ty::written_union([alias(), alias()]);
        }
        let value = Ty::written_union([item("first"), item("second")]);
        let mut links = Vec::new();
        fitted(
            &value,
            &expected,
            &mut links,
            &mut Vec::new(),
            &mut Unfolded::default(),
        );
        let link = |name: &str| {
            (
                SymbolKey::BuiltIn(name.into()),
                SymbolKey::BuiltIn("target".into()),
            )
        };
        assert_eq!(
            links,
            [link("first"), link("first"), link("second"), link("second")]
        );
    }
}

#[test]
fn shared_aliases_record_a_leaf_once_before_fact_deduplication() {
    use crate::{NamedTy, ObjectTy, TypeDef};
    let leaf = SymbolKey::BuiltIn("key".into());
    let origins = Arc::from([(Arc::from("key"), Arc::from([leaf.clone()]))]);
    let mut ty = Ty::Object(Arc::new(
        ObjectTy::new(vec![("key".into(), Ty::Int)]).with_origins(Some(origins)),
    ));
    for file in 0..12 {
        let span = Span::new(FileId::from_index(file), Default::default());
        let id = DeclId::At(span, crate::ty::Role::Type);
        let def = Arc::new(TypeDef::new(id, "Pair".into(), vec![], DefKind::Alias));
        def.set_target(ty);
        let alias = || Ty::Named(Arc::new(NamedTy::new(def.clone(), vec![])));
        ty = Ty::Object(Arc::new(ObjectTy::new(vec![
            ("left".into(), alias()),
            ("right".into(), alias()),
        ])));
    }
    let mut found = Vec::new();
    every_origin(&ty, &mut found, &mut Unfolded::default());
    assert_eq!(found, [leaf]);
    let mut links = Vec::new();
    fitted(
        &ty,
        &ty,
        &mut links,
        &mut Vec::new(),
        &mut Unfolded::default(),
    );
    // One link from each side's list of origins for this single fit.
    assert_eq!(links.len(), 2);
}

/// The key of the field that the path `path` through a dotted binding
/// names, which the first part that writes it writes at `span`: see
/// [`Checker::note_dotted`].
pub(crate) fn dotted_key(span: Span, path: &Arc<str>) -> SymbolKey {
    SymbolKey::At {
        span: SpanKey::of(span),
        name: path.clone(),
    }
}

/// The key of the declaration of `def`, if it is written.
pub(crate) fn decl_key(def: &crate::TypeDef) -> Option<SymbolKey> {
    match def.id() {
        DeclId::At(span, _) => Some(SymbolKey::At {
            span: SpanKey::of(*span),
            name: def.name.clone(),
        }),
        DeclId::Member(family, name) => Some(SymbolKey::ImplicitMember {
            family: SpanKey::of(*family),
            name: name.clone(),
        }),
    }
}

/// The declaration of `ty`, if it is a declared type, or one such type or
/// `none`.
fn type_definition(ty: &Ty) -> Option<SymbolKey> {
    // A declared type is its own declaration's, whatever it names: its
    // members are not unfolded.
    let members = match ty {
        Ty::Union(members) => &members[..],
        _ => std::slice::from_ref(ty),
    };
    let mut found = None;
    for member in members {
        match member {
            Ty::None => {}
            Ty::Named(named) if found.is_none() => found = decl_key(&named.def),
            _ => return None,
        }
    }
    found
}

/// Types shown as text, each shown once.
#[derive(Default)]
pub(crate) struct Texts {
    shown: std::collections::HashSet<Arc<str>>,
    /// The texts of literal types, by literal.
    literals: HashMap<crate::ty::Literal, TypeText>,
    /// The texts of types whose parts are shared, as a definition's type
    /// is wherever it is read, by which type they are and where its parts
    /// are, each with the type, which keeps its parts there.
    shared: Fast<(u8, usize), (TypeText, Ty)>,
}

/// The texts of the types that hold no other type, by their order in
/// [`Texts::plain`]: worked out once a process, since most expressions'
/// types are these.
static PLAIN: [std::sync::OnceLock<TypeText>; 9] = [const { std::sync::OnceLock::new() }; 9];

impl Texts {
    /// Which type `ty` is, and where its parts are, if its parts are an
    /// `Arc` that is often shared: a type declared, without type
    /// arguments, a callable's, a list's or a union's.
    fn shared_key(ty: &Ty) -> Option<(u8, usize)> {
        Some(match ty {
            Ty::Named(named) if named.args.is_empty() => {
                (0, Arc::as_ptr(&named.def) as *const () as usize)
            }
            Ty::Function(function) => (1, Arc::as_ptr(function) as *const () as usize),
            Ty::List(item) => (2, Arc::as_ptr(item) as *const () as usize),
            Ty::Union(members) => (3, Arc::as_ptr(members) as *const () as usize),
            _ => return None,
        })
    }

    /// Where the text of `ty` is kept in `plain`, if it is kept there.
    fn plain(ty: &Ty) -> Option<usize> {
        Some(match ty {
            Ty::Int => 0,
            Ty::Float => 1,
            Ty::Bool => 2,
            Ty::String => 3,
            Ty::None => 4,
            Ty::Range => 5,
            Ty::Any => 6,
            Ty::Never => 7,
            Ty::Error => 8,
            _ => return None,
        })
    }

    /// `ty`, shown in full and widened, as [`Texts::shown`] shows it:
    /// worked out only once for a type that holds no other type, or whose
    /// parts are shared with one shown already.
    pub(crate) fn text(&mut self, ty: &Ty) -> TypeText {
        if let Some(index) = Self::plain(ty) {
            return PLAIN[index]
                .get_or_init(|| Texts::default().shown(ty))
                .clone();
        }
        if let Ty::Literal(literal) = ty {
            if let Some(text) = self.literals.get(literal) {
                return text.clone();
            }
            let text = self.shown(ty);
            self.literals.insert(literal.clone(), text.clone());
            return text;
        }
        if let Some(key) = Self::shared_key(ty) {
            if let Some((text, _)) = self.shared.get(&key) {
                return text.clone();
            }
            let text = self.shown(ty);
            self.shared.insert(key, (text.clone(), ty.clone()));
            return text;
        }
        self.shown(ty)
    }

    /// `text`, shared with any other the same.
    fn intern(&mut self, text: String) -> Arc<str> {
        if let Some(shared) = self.shown.get(text.as_str()) {
            return shared.clone();
        }
        let shared: Arc<str> = text.into();
        self.shown.insert(shared.clone());
        shared
    }

    /// `ty`, shown in full and widened.
    fn shown(&mut self, ty: &Ty) -> TypeText {
        let full = self.intern(ty.to_string());
        let widened = match ty.widening() {
            None => full.clone(),
            Some(base) if matches!(ty, Ty::Literal(_)) => self.text(&base).full,
            Some(wider) => self.intern(wider.to_string()),
        };
        TypeText { full, widened }
    }

    /// The signature of `function`, a lambda checked at each call, which
    /// decides the types of the parameters `undecided` marks: those, and
    /// its result, which depends on them, are shown as empty texts.
    fn lambda_signature(&mut self, function: &FnTy, undecided: &[bool]) -> Signature {
        let mut signature = self.signature(function, None);
        let unknown = TypeText {
            full: "".into(),
            widened: "".into(),
        };
        for (param, undecided) in signature.params.iter_mut().zip(undecided) {
            if *undecided {
                param.ty = unknown.clone();
            }
        }
        signature.result = unknown;
        signature
    }

    fn string_arguments(&mut self, function: &FnTy) -> Option<StringArguments> {
        let mut choices = Vec::new();
        for (index, param) in function.params.iter().enumerate() {
            let mut seen = std::collections::HashSet::new();
            // Only the first occurrence of each string contributes a
            // choice. A second visit to the same alias cannot add one.
            for member in param.ty.test_members().iter() {
                if let Ty::Literal(crate::ty::Literal::String(text)) = member
                    && seen.insert(text)
                {
                    choices.push((index, self.text(member).full));
                }
            }
        }
        (!choices.is_empty()).then(|| choices.into())
    }

    /// The signature of `function`, whose parameters' defaults, as
    /// written, are `defaults`, if they are known.
    pub(crate) fn signature(
        &mut self,
        function: &FnTy,
        defaults: Option<&Vec<Option<Arc<str>>>>,
    ) -> Signature {
        // Type parameters and the names in a throws clause are shown
        // directly, unlike parameter names also used to match arguments.
        fn shown_name(name: &Arc<str>) -> Arc<str> {
            match gcsl2_syntax::name::display(name) {
                std::borrow::Cow::Borrowed(_) => name.clone(),
                std::borrow::Cow::Owned(quoted) => quoted.into(),
            }
        }

        let params: Vec<Param> = function
            .params
            .iter()
            .enumerate()
            .map(|(index, param)| Param {
                name: param.name.clone(),
                ty: self.text(&param.ty),
                has_default: param.default,
                default: defaults.and_then(|defaults| defaults.get(index).cloned().flatten()),
                rest: param.rest,
                escaping: param.escaping,
            })
            .collect();
        let throws = function
            .throws
            .as_ref()
            .filter(|throws| throws.errors != Ty::Never || !throws.params.is_empty())
            .map(|throws| Throws {
                errors: self.intern(throws.errors.to_string()),
                params: throws
                    .params
                    .iter()
                    .map(|&index| {
                        params
                            .get(index)
                            .and_then(|param| param.name.as_ref())
                            .map(shown_name)
                            .unwrap_or_else(|| index.to_string().into())
                    })
                    .collect(),
            });
        Signature {
            type_params: function
                .type_params
                .iter()
                .map(|var| {
                    let bound = var.bound();
                    if bound == Ty::Any {
                        shown_name(&var.name)
                    } else {
                        self.intern(format!(
                            "{}: {bound}",
                            gcsl2_syntax::name::display(&var.name)
                        ))
                    }
                })
                .collect(),
            params,
            result: self.text(&function.result),
            ordered: function.ordered,
            throws,
        }
    }
}
